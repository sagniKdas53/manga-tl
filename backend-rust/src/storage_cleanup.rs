//! Storage clean-up (#464): deletes stored files that nothing in the database names any more.
//!
//! Deleting a chapter or series drops its rows and leaves its files. Rather than teach every
//! delete about every file, one job lists the bucket, asks the database what is still in use, and
//! deletes the rest. [`plan`] makes the decision and touches nothing, so it is tested on its own.
//!
//! A file goes only if all of these hold:
//! - its key has a shape this app writes ([`shape`]); anything else is left alone and reported;
//! - nothing in use names it ([`References`]), checked again right before the delete;
//! - it is older than the grace period, so an upload or render in flight is never touched.
//!
//! The run stops without deleting when the listing or a query fails, when the database names no
//! file at all, or when too large a share of the bucket would go (a wrong or half-restored
//! database looks exactly like a library full of unused files).
//!
//! Images take two runs. A chapter delete leaves its `images` rows (they carry the cost history),
//! and an upload of the same bytes reuses such a row by its hash. So a run first hides the hash of
//! an image no page uses ([`RETIRED_MARK`]), and only the next run deletes its files: an upload
//! that found the row just before it was hidden has long attached its page by then, which puts the
//! hash back.
//!
//! Exports have their own sweep (`export.rs`) and are not touched here.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::minio::{MinioService, StoredObject};

/// Put before the hash of an image no page uses, so an upload no longer finds the row.
pub const RETIRED_MARK: &str = "retired:";

/// Files deleted between two looks at the database.
const BATCH: usize = 100;
/// Example keys kept per group for the log.
const SAMPLES: usize = 3;
/// The first run waits this long after a start, so it stays clear of the startup recovery.
const FIRST_RUN_DELAY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

// ---------------------------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    On,
    DryRun,
    Off,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub mode: Mode,
    pub interval: std::time::Duration,
    pub grace: Duration,
    /// The largest share (0 to 1) of all stored files one run may delete.
    pub max_share: f64,
}

impl Options {
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// An unreadable mode means off: a typo in `dry-run` must not delete anything.
    fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let value = |name: &str| {
            lookup(name)
                .map(|v| v.trim().to_ascii_lowercase())
                .filter(|v| !v.is_empty())
        };
        let hours = |name: &str, default: i64| match value(name).map(|v| v.parse::<i64>()) {
            None => default,
            Some(Ok(hours)) if (1..=24 * 365).contains(&hours) => hours,
            Some(_) => {
                tracing::warn!(
                    "{name} must be a whole number of hours, 1 or more; using {default}"
                );
                default
            }
        };
        let mode = match value("STORAGE_CLEANUP").as_deref() {
            None | Some("on") => Mode::On,
            Some("dry-run") => Mode::DryRun,
            Some("off") => Mode::Off,
            Some(other) => {
                tracing::error!("STORAGE_CLEANUP ({other}) is not on, dry-run or off; using off");
                Mode::Off
            }
        };
        let max_share = match value("STORAGE_CLEANUP_MAX_SHARE").map(|v| v.parse::<f64>()) {
            None => 0.5,
            Some(Ok(share)) if (0.0..=1.0).contains(&share) => share,
            Some(_) => {
                tracing::warn!("STORAGE_CLEANUP_MAX_SHARE must be between 0 and 1; using 0.5");
                0.5
            }
        };
        Self {
            mode,
            interval: std::time::Duration::from_secs(
                hours("STORAGE_CLEANUP_INTERVAL_HOURS", 24) as u64 * 3600,
            ),
            grace: Duration::hours(hours("STORAGE_CLEANUP_GRACE_HOURS", 24)),
            max_share,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The decision (no I/O)
// ---------------------------------------------------------------------------------------------

/// What the database still uses.
#[derive(Debug, Default, Clone)]
pub struct References {
    /// Keys named outright: files of images in use, renders, scene assets, job payloads.
    pub named: HashSet<String>,
    /// Files of images no page uses whose hash is not hidden yet. They go in the next run.
    pub retiring: HashSet<String>,
    /// Images in use: on a page, or a cover.
    pub images: HashSet<Uuid>,
    /// Every page. All of a page's scene assets are kept while it exists: patches are also named
    /// by undo history, element history and queued jobs, and a writer skips an upload when the
    /// file is already there.
    pub pages: HashSet<Uuid>,
    /// Pages with an unfinished job. A render may be about to name a file it found in place.
    pub busy_pages: HashSet<Uuid>,
    /// Unfinished jobs, whose render attempts are still to be read back.
    pub busy_jobs: HashSet<String>,
    /// Digests of the recorded renders, which name their thumbnails.
    pub renders: HashSet<String>,
}

impl References {
    fn names_nothing(&self) -> bool {
        self.named.is_empty() && self.pages.is_empty()
    }
}

/// A key this app writes, with the part that ties it to a row.
#[derive(Debug, PartialEq)]
enum Shape<'a> {
    /// `originals/<uuid>.<ext>`, `thumbnails/<uuid>.<ext>`, `reader/<uuid>.webp`
    ImageFile,
    /// `thumbnails/rendered/<sha256>.webp`
    RenderThumbnail(&'a str),
    /// `scene-assets/<page>/<sha256>.png`
    SceneAsset(Uuid),
    /// `rendered/revisions/<page>/<revision>/<scene sha256>/<sha256>.png`
    Render(Uuid),
    /// `rendered/<image>/jobs/<job>/attempts/<n>/<sha256>.png`: a render as the renderer left it.
    /// The render callback copies it to a `Render`.
    RenderAttempt(&'a str),
    /// `rendered/<page or image>.png`, from before renders had revisions. Nothing reads them now.
    OldRender(Uuid),
    Export,
    Unknown,
}

fn digest<'a>(file: &'a str, extension: &str) -> Option<&'a str> {
    file.strip_suffix(extension)
        .filter(|sha| sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The id of `<uuid>` or `<uuid>.<ext>`.
fn file_id(file: &str) -> Option<Uuid> {
    let stem = file.split_once('.').map_or(file, |(stem, _)| stem);
    (stem.len() == 36)
        .then(|| Uuid::parse_str(stem).ok())
        .flatten()
}

fn shape(key: &str) -> Shape<'_> {
    let parts: Vec<&str> = key.split('/').collect();
    let known = match parts.as_slice() {
        ["originals" | "thumbnails" | "reader", file] => file_id(file).map(|_| Shape::ImageFile),
        ["thumbnails", "rendered", file] => digest(file, ".webp").map(Shape::RenderThumbnail),
        ["scene-assets", page, file] => digest(file, ".png")
            .and_then(|_| Uuid::parse_str(page).ok())
            .map(Shape::SceneAsset),
        ["rendered", "revisions", page, _, _, file] => digest(file, ".png")
            .and_then(|_| Uuid::parse_str(page).ok())
            .map(Shape::Render),
        ["rendered", _, "jobs", job, "attempts", _, file] => {
            digest(file, ".png").map(|_| Shape::RenderAttempt(job))
        }
        ["rendered", file] if file.ends_with(".png") => file_id(file).map(Shape::OldRender),
        ["exports", ..] => Some(Shape::Export),
        _ => None,
    };
    known.unwrap_or(Shape::Unknown)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    InUse,
    /// Unused, but its image row can still be found by an upload. See the module docs.
    NextRun,
    Unused,
    Export,
    Unknown,
}

fn judge(key: &str, refs: &References) -> Verdict {
    let shape = shape(key);
    if shape == Shape::Export {
        return Verdict::Export;
    }
    if refs.named.contains(key) {
        return Verdict::InUse;
    }
    let in_use = match shape {
        Shape::ImageFile if refs.retiring.contains(key) => return Verdict::NextRun,
        Shape::ImageFile => false,
        Shape::RenderThumbnail(sha) => refs.renders.contains(sha),
        Shape::SceneAsset(page) => refs.pages.contains(&page),
        Shape::Render(page) => refs.busy_pages.contains(&page),
        Shape::RenderAttempt(job) => refs.busy_jobs.contains(job),
        Shape::OldRender(id) => refs.pages.contains(&id) || refs.images.contains(&id),
        Shape::Export | Shape::Unknown => return Verdict::Unknown,
    };
    if in_use {
        Verdict::InUse
    } else {
        Verdict::Unused
    }
}

/// The group a key is counted under in the log.
fn group(key: &str) -> String {
    match shape(key) {
        Shape::RenderThumbnail(_) => "thumbnails/rendered/".into(),
        Shape::Render(_) => "rendered/revisions/".into(),
        Shape::RenderAttempt(_) => "rendered/*/jobs/".into(),
        Shape::OldRender(_) => "rendered/*.png".into(),
        _ => match key.split_once('/') {
            Some((first, _)) => format!("{first}/"),
            None => "(top level)".into(),
        },
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    pub files: usize,
    pub bytes: i64,
}

impl Count {
    fn add(&mut self, bytes: i64) {
        self.files += 1;
        self.bytes += bytes;
    }

    fn plus(self, other: Self) -> Self {
        Self {
            files: self.files + other.files,
            bytes: self.bytes + other.bytes,
        }
    }
}

/// What a run found under one group of keys.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Group {
    pub in_use: Count,
    /// Unused, but younger than the grace period.
    pub too_young: Count,
    pub unused: Count,
    /// Unused image files that this run leaves to the next one.
    pub next_run: Count,
    /// Left alone: exports, and keys this app does not write.
    pub left_alone: Count,
    /// Unused or unknown keys, a few of each group.
    pub samples: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub total: Count,
    pub groups: BTreeMap<String, Group>,
    /// The keys to delete now.
    pub delete: Vec<String>,
    /// Why nothing may be deleted, if so.
    pub refused: Option<String>,
}

impl Plan {
    fn sum(&self, pick: impl Fn(&Group) -> Count) -> Count {
        self.groups
            .values()
            .map(pick)
            .fold(Count::default(), Count::plus)
    }

    pub fn unused(&self) -> Count {
        self.sum(|group| group.unused)
    }

    pub fn next_run(&self) -> Count {
        self.sum(|group| group.next_run)
    }

    /// One line per group, then the total.
    pub fn lines(&self) -> Vec<String> {
        let show = |count: Count| format!("{} ({:.1} MB)", count.files, count.bytes as f64 / 1e6);
        let mut lines: Vec<String> = self
            .groups
            .iter()
            .map(|(name, group)| {
                let mut line = format!(
                    "{name} in use {}, unused {}, unused from the next run {}, too young {}, \
                     left alone {}",
                    show(group.in_use),
                    show(group.unused),
                    show(group.next_run),
                    show(group.too_young),
                    show(group.left_alone),
                );
                if !group.samples.is_empty() {
                    line.push_str(&format!("; e.g. {}", group.samples.join(", ")));
                }
                line
            })
            .collect();
        lines.push(format!(
            "all files {}, unused {}, unused from the next run {}",
            show(self.total),
            show(self.unused()),
            show(self.next_run()),
        ));
        lines
    }
}

/// Decides what may go. A file changed at or after `cutoff`, or with no known time, is too young.
pub fn plan(
    objects: &[StoredObject],
    refs: &References,
    cutoff: DateTime<Utc>,
    max_share: f64,
) -> Plan {
    let mut plan = Plan::default();
    for object in objects {
        plan.total.add(object.size);
        let entry = plan.groups.entry(group(&object.key)).or_default();
        let old = object.last_modified.is_some_and(|time| time < cutoff);
        let count = match judge(&object.key, refs) {
            Verdict::InUse => &mut entry.in_use,
            Verdict::Export => &mut entry.left_alone,
            verdict => {
                if entry.samples.len() < SAMPLES && (old || verdict == Verdict::Unknown) {
                    entry.samples.push(object.key.clone());
                }
                match verdict {
                    Verdict::Unknown => &mut entry.left_alone,
                    _ if !old => &mut entry.too_young,
                    Verdict::NextRun => &mut entry.next_run,
                    _ => {
                        plan.delete.push(object.key.clone());
                        &mut entry.unused
                    }
                }
            }
        };
        count.add(object.size);
    }

    // The next run's files count too: they are the same decision, made in two steps.
    let going = plan.unused().files + plan.next_run().files;
    let share = going as f64 / plan.total.files.max(1) as f64;
    if !objects.is_empty() && refs.names_nothing() {
        plan.refused = Some("the database names no stored file, but the bucket has some".into());
    } else if share > max_share {
        plan.refused = Some(format!(
            "{going} of {} files ({:.0}%) are unused, more than STORAGE_CLEANUP_MAX_SHARE ({:.0}%) \
             allows; check that this is the right database, then raise it to let the run go ahead",
            plan.total.files,
            share * 100.0,
            max_share * 100.0,
        ));
    }
    plan
}

// ---------------------------------------------------------------------------------------------
// The database side
// ---------------------------------------------------------------------------------------------

/// Images on a page, or shown as a cover.
const IMAGES_IN_USE: &str = "SELECT image_id FROM pages \
     UNION SELECT cover_image_id FROM chapters WHERE cover_image_id IS NOT NULL \
     UNION SELECT cover_image_id FROM series WHERE cover_image_id IS NOT NULL";

type ImageRow = (Uuid, String, Option<String>, Option<String>, Option<String>);

/// Everything the database names, read in one snapshot so a row that moves is not missed.
pub async fn load_references(pool: &PgPool) -> Result<References, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut refs = References {
        pages: sqlx::query_scalar::<_, Uuid>("SELECT id FROM pages")
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect(),
        images: sqlx::query_scalar::<_, Uuid>(IMAGES_IN_USE)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect(),
        ..References::default()
    };

    let images: Vec<ImageRow> = sqlx::query_as(
        "SELECT id, storage_path, thumbnail_storage_path, reader_storage_path, hash FROM images",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (id, original, thumbnail, reader, hash) in images {
        let files = [Some(original), thumbnail, reader].into_iter().flatten();
        if refs.images.contains(&id) {
            refs.named.extend(files);
        } else if hash.is_some_and(|hash| !hash.starts_with(RETIRED_MARK)) {
            refs.retiring.extend(files);
        }
    }

    let renders: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT rendered_png_storage_path, rendered_png_sha256::text FROM page_render_jobs",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (path, sha) in renders {
        refs.named.extend(path);
        refs.renders.extend(sha);
    }

    refs.named.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT storage_path FROM page_scene_assets WHERE storage_path IS NOT NULL",
        )
        .fetch_all(&mut *tx)
        .await?,
    );

    // Payloads hold keys on their own and inside presigned links. A finished job counts too: QA
    // answers are checked against the render its payload names. Not for a deleted page, though.
    refs.named.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT found[1] FROM jobs j, regexp_matches(j.payload, \
               '((?:originals|thumbnails|reader|scene-assets|rendered)/[A-Za-z0-9._/-]+)', 'g') \
               AS found \
             WHERE j.page_id IN (SELECT id FROM pages) \
                OR (j.page_id IS NULL AND j.image_id IN (SELECT image_id FROM pages))",
        )
        .fetch_all(&mut *tx)
        .await?,
    );

    let busy: Vec<(String, Option<Uuid>)> = sqlx::query_as(
        "SELECT j.id, COALESCE(j.page_id, p.id) FROM jobs j \
         LEFT JOIN pages p ON j.page_id IS NULL AND p.image_id = j.image_id \
         WHERE j.status NOT IN ('COMPLETED', 'NEEDS_REVIEW', 'FAILED')",
    )
    .fetch_all(&mut *tx)
    .await?;
    for (job, page) in busy {
        refs.busy_jobs.insert(job);
        refs.busy_pages.extend(page);
    }
    tx.commit().await?;
    Ok(refs)
}

/// Hides the hash of every image no page uses, so no upload reuses it. Returns how many.
async fn retire_images(pool: &PgPool, cutoff: DateTime<Utc>) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE images i SET hash = $1 || i.hash \
         WHERE i.hash IS NOT NULL AND NOT starts_with(i.hash, $1) AND i.created_at < $2 \
           AND NOT EXISTS (SELECT 1 FROM pages WHERE image_id = i.id) \
           AND NOT EXISTS (SELECT 1 FROM chapters WHERE cover_image_id = i.id) \
           AND NOT EXISTS (SELECT 1 FROM series WHERE cover_image_id = i.id)",
    )
    .bind(RETIRED_MARK)
    .bind(cutoff)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Puts the hash back on an image that got a page just as it was hidden.
async fn restore_images(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE images i SET hash = substr(i.hash, length($1) + 1) \
         WHERE starts_with(i.hash, $1) \
           AND (EXISTS (SELECT 1 FROM pages WHERE image_id = i.id) \
                OR EXISTS (SELECT 1 FROM chapters WHERE cover_image_id = i.id) \
                OR EXISTS (SELECT 1 FROM series WHERE cover_image_id = i.id))",
    )
    .bind(RETIRED_MARK)
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

// ---------------------------------------------------------------------------------------------
// The run
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct Report {
    pub plan: Plan,
    pub deleted: usize,
    pub failed: usize,
    /// Images hidden from uploads; their files go in the next run.
    pub retired: u64,
}

/// What a run would do. Reads only.
pub async fn report(
    pool: &PgPool,
    storage: &MinioService,
    options: &Options,
) -> Result<Plan, String> {
    // The listing comes first: a file stored after it is not considered, and a row written while
    // it ran is still seen.
    let objects = storage.list_objects().await?;
    let refs = load_references(pool).await.map_err(|e| e.to_string())?;
    let cutoff = Utc::now() - options.grace;
    Ok(plan(&objects, &refs, cutoff, options.max_share))
}

/// One clean-up. An error means it stopped there; nothing is deleted before the listing and the
/// first look at the database have both succeeded.
pub async fn run(
    pool: &PgPool,
    storage: &MinioService,
    options: &Options,
) -> Result<Report, String> {
    if options.mode == Mode::On {
        restore_images(pool).await.map_err(|e| e.to_string())?;
    }
    let mut result = Report {
        plan: report(pool, storage, options).await?,
        ..Report::default()
    };
    if options.mode != Mode::On || result.plan.refused.is_some() {
        return Ok(result);
    }

    result.retired = retire_images(pool, Utc::now() - options.grace)
        .await
        .map_err(|e| e.to_string())?;
    for batch in result.plan.delete.chunks(BATCH) {
        let refs = load_references(pool).await.map_err(|e| e.to_string())?;
        if refs.names_nothing() {
            return Err("the database stopped naming any stored file during the run".into());
        }
        for key in batch
            .iter()
            .filter(|key| judge(key, &refs) == Verdict::Unused)
        {
            match storage.delete(key).await {
                Ok(()) => result.deleted += 1,
                Err(err) => {
                    tracing::warn!("Storage clean-up could not delete {key}: {err}");
                    result.failed += 1;
                }
            }
        }
    }
    restore_images(pool).await.map_err(|e| e.to_string())?;
    Ok(result)
}

fn log(options: &Options, result: &Result<Report, String>) {
    let report = match result {
        Ok(report) => report,
        Err(err) => {
            tracing::error!("Storage clean-up stopped: {err}");
            return;
        }
    };
    for line in report.plan.lines() {
        tracing::info!("Storage clean-up: {line}");
    }
    if let Some(reason) = &report.plan.refused {
        tracing::warn!("Storage clean-up deleted nothing: {reason}");
    } else if options.mode == Mode::DryRun {
        tracing::info!("Storage clean-up is a dry run: nothing was deleted");
    } else {
        tracing::info!(
            "Storage clean-up deleted {} files ({} failed); {} unused images go in the next run",
            report.deleted,
            report.failed,
            report.retired,
        );
    }
}

/// The periodic loop; see `jobs::spawn_storage_cleanup`.
pub async fn run_forever(pool: PgPool, storage: Arc<MinioService>, options: Options) {
    if options.mode == Mode::Off {
        tracing::info!("Storage clean-up is off");
        return;
    }
    tokio::time::sleep(FIRST_RUN_DELAY).await;
    loop {
        log(&options, &run(&pool, &storage, &options).await);
        tokio::time::sleep(options.interval).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn now() -> DateTime<Utc> {
        "2027-01-02T12:00:00Z".parse().unwrap()
    }

    fn cutoff() -> DateTime<Utc> {
        now() - Duration::hours(24)
    }

    fn object(key: &str, hours_old: i64) -> StoredObject {
        StoredObject {
            key: key.into(),
            size: 10,
            last_modified: Some(now() - Duration::hours(hours_old)),
        }
    }

    /// A database with one page, so it is not refused as empty.
    fn with_page(page: Uuid) -> References {
        References {
            pages: HashSet::from([page]),
            ..References::default()
        }
    }

    fn deleted(objects: &[StoredObject], refs: &References) -> Vec<String> {
        plan(objects, refs, cutoff(), 1.0).delete
    }

    #[test]
    fn every_kind_of_unused_file_goes() {
        let (gone, kept) = (Uuid::new_v4(), Uuid::new_v4());
        let objects: Vec<StoredObject> = [
            format!("originals/{gone}.jpg"),
            format!("thumbnails/{gone}.webp"),
            format!("reader/{gone}.webp"),
            format!("thumbnails/rendered/{SHA}.webp"),
            format!("scene-assets/{gone}/{SHA}.png"),
            format!("rendered/revisions/{gone}/3/{SHA}/{SHA}.png"),
            format!("rendered/{gone}/jobs/job-1/attempts/1/{SHA}.png"),
            format!("rendered/{gone}.png"),
        ]
        .iter()
        .map(|key| object(key, 48))
        .collect();
        assert_eq!(deleted(&objects, &with_page(kept)).len(), objects.len());
    }

    #[test]
    fn what_the_database_uses_stays() {
        let (page, image) = (Uuid::new_v4(), Uuid::new_v4());
        let original = format!("originals/{image}.jpg");
        let render = format!("rendered/revisions/{page}/3/{SHA}/{SHA}.png");
        let mut refs = with_page(page);
        refs.named = HashSet::from([original.clone(), render.clone()]);
        refs.images.insert(image);
        refs.renders.insert(SHA.into());
        refs.busy_jobs.insert("job-1".into());
        let objects: Vec<StoredObject> = [
            original,
            render,
            format!("thumbnails/rendered/{SHA}.webp"),
            format!("scene-assets/{page}/{SHA}.png"),
            format!("rendered/{image}/jobs/job-1/attempts/1/{SHA}.png"),
            format!("rendered/{image}.png"),
            format!("rendered/{page}.png"),
        ]
        .iter()
        .map(|key| object(key, 48))
        .collect();
        assert_eq!(deleted(&objects, &refs), Vec::<String>::new());
    }

    #[test]
    fn a_render_no_row_names_goes_once_its_page_has_no_job() {
        let page = Uuid::new_v4();
        let objects = [object(
            &format!("rendered/revisions/{page}/3/{SHA}/{SHA}.png"),
            48,
        )];
        let mut refs = with_page(page);
        assert_eq!(deleted(&objects, &refs).len(), 1);
        refs.busy_pages.insert(page);
        assert!(deleted(&objects, &refs).is_empty());
    }

    #[test]
    fn a_young_or_undated_file_stays() {
        let refs = with_page(Uuid::new_v4());
        let key = format!("originals/{}.jpg", Uuid::new_v4());
        let mut undated = object(&key, 48);
        undated.last_modified = None;
        let found = plan(&[object(&key, 23), undated], &refs, cutoff(), 1.0);
        assert!(found.delete.is_empty());
        assert_eq!(found.groups["originals/"].too_young.files, 2);
    }

    #[test]
    fn exports_and_unknown_keys_are_left_alone() {
        let id = Uuid::new_v4();
        let keys = [
            format!("exports/{id}.zip"),
            "backups/library.sql".into(),
            "readme.txt".into(),
            "originals/cover.jpg".into(),
            format!("originals/{id}/nested.jpg"),
            format!("rendered/{id}/notes.txt"),
            format!("scene-assets/{id}/patch.png"),
        ];
        let objects: Vec<StoredObject> = keys.iter().map(|key| object(key, 480)).collect();
        let found = plan(&objects, &with_page(Uuid::new_v4()), cutoff(), 1.0);
        assert!(found.delete.is_empty());
        assert_eq!(found.sum(|group| group.left_alone).files, keys.len());
        assert!(found.groups["exports/"].samples.is_empty());
        assert_eq!(found.groups["backups/"].samples, ["backups/library.sql"]);
    }

    #[test]
    fn an_image_still_found_by_uploads_waits_for_the_next_run() {
        let mut refs = with_page(Uuid::new_v4());
        let key = format!("originals/{}.jpg", Uuid::new_v4());
        refs.retiring.insert(key.clone());
        let found = plan(&[object(&key, 48)], &refs, cutoff(), 1.0);
        assert!(found.delete.is_empty());
        assert_eq!(found.next_run().files, 1);
        // Another image that is in use names the same file.
        refs.named.insert(key.clone());
        let found = plan(&[object(&key, 48)], &refs, cutoff(), 1.0);
        assert_eq!(found.next_run().files, 0);
    }

    #[test]
    fn a_database_that_names_nothing_is_refused() {
        let objects = [object(&format!("originals/{}.jpg", Uuid::new_v4()), 48)];
        let refused =
            |objects: &[StoredObject]| plan(objects, &References::default(), cutoff(), 1.0).refused;
        assert!(refused(&objects).is_some());
        assert!(refused(&[]).is_none());
    }

    #[test]
    fn a_run_that_would_take_too_much_is_refused() {
        let mut refs = with_page(Uuid::new_v4());
        let keys: Vec<String> = (0..4)
            .map(|_| format!("originals/{}.jpg", Uuid::new_v4()))
            .collect();
        let objects: Vec<StoredObject> = keys.iter().map(|key| object(key, 48)).collect();
        refs.named.extend(keys[..2].iter().cloned());
        refs.retiring.insert(keys[2].clone());
        // One file now and one in the next run: half of the four.
        assert!(plan(&objects, &refs, cutoff(), 0.5).refused.is_none());
        assert!(plan(&objects, &refs, cutoff(), 0.4).refused.is_some());
        assert!(plan(&objects, &refs, cutoff(), 1.0).refused.is_none());
    }

    #[test]
    fn settings_have_defaults_and_a_bad_mode_is_off() {
        let read = |pairs: &[(&str, &str)]| {
            Options::from_lookup(|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| value.to_string())
            })
        };
        let defaults = read(&[]);
        assert_eq!(defaults.mode, Mode::On);
        assert_eq!(defaults.grace, Duration::hours(24));
        assert_eq!(defaults.interval.as_secs(), 86_400);
        assert_eq!(defaults.max_share, 0.5);
        assert_eq!(read(&[("STORAGE_CLEANUP", "")]), defaults);
        assert_eq!(read(&[("STORAGE_CLEANUP", "Dry-Run")]).mode, Mode::DryRun);
        assert_eq!(read(&[("STORAGE_CLEANUP", "dryrun")]).mode, Mode::Off);
        assert_eq!(read(&[("STORAGE_CLEANUP_GRACE_HOURS", "0")]), defaults);
        assert_eq!(read(&[("STORAGE_CLEANUP_MAX_SHARE", "2")]), defaults);
        assert_eq!(read(&[("STORAGE_CLEANUP_MAX_SHARE", "1")]).max_share, 1.0);
    }
}
