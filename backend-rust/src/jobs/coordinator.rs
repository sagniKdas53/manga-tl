//! Job pipeline coordination — port of JobCoordinatorService (~2.3k lines Java).
//!
//! Structure mirrors the Java service function-for-function. The transaction-boundary
//! rules from the Java audit are preserved exactly:
//!   * SSE fan-out happens immediately (Java emitted inside the transaction);
//!   * Redis queue pushes happen strictly AFTER the DB write commits (Java's
//!     afterCommit hook) — see [`enqueue_job_directly`], which takes an optional
//!     `&mut PgTransaction`-style executor and returns a "pending push" the caller
//!     performs once its transaction has committed.
//!   * callback application is claimed ONCE per job row (`claim_callback`) — duplicate
//!     worker callbacks after a recovery requeue are dropped, not reapplied.
//!   * trace ids: `pipeline:trace:{imageId}` with a 12h TTL refreshed on every enqueue.

use std::collections::HashMap;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::models::{Chapter, Image, Job, Layer, LayerElement, OcrRegion, Page, Panel, Series};
use crate::resolve::resolve_model;
use crate::settings::load_global_settings;
use crate::state::AppState;

pub const PIPELINE_TRACE_TTL_SECS: u64 = 12 * 3600;
pub const REDO_REASON_TTL_SECS: u64 = 24 * 3600;
pub const JOB_LEASE_SECS: i64 = 120;
pub const JOB_MAX_RUNTIME_SECS: i64 = 3600;
/// Worker queues in drain order (heavy first). Also used by the dispatcher.
// Dispatched in this order: a hand-marked repaint is someone waiting at the editor, so it goes
// ahead of a chapter's pipeline.
pub const HEAVY_QUEUES: [&str; 6] = [
    "queue:manual-cleanup",
    "queue:cleanup",
    "queue:qa-re-ocr",
    "queue:region-redo-ocr",
    "queue:ocr",
    "queue:panel-detection",
];
pub const LIGHT_QUEUES: [&str; 5] = [
    "queue:region-redo-tl",
    "queue:qa",
    "queue:render",
    "queue:translation",
    "queue:layout",
];

/// Callback identity is installed by the internal route for the duration of a callback.
/// It deliberately belongs to the task, not `AppState`: an HTTP request cannot accidentally
/// lend its authority to a concurrently executing callback.
#[derive(Clone, Debug)]
pub struct CallbackIdentity {
    pub job_id: String,
    pub attempt: i32,
    pub input_generation: i32,
    pub lease_token: String,
}

tokio::task_local! {
    pub static CALLBACK_IDENTITY: CallbackIdentity;
}

/// What happened when a callback tried to claim the right to apply its result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// This delivery owns the result; apply it.
    Claimed,
    /// A previous delivery of the SAME attempt already applied it. Nothing to do, and nothing
    /// wrong: acknowledge it.
    AlreadyApplied,
    /// The caller is not the current attempt — superseded by recovery, a redo, or a new page
    /// input generation. Its work is void; tell it so rather than letting it look accepted.
    NotCurrent,
}

impl ClaimOutcome {
    pub fn is_claimed(self) -> bool {
        matches!(self, ClaimOutcome::Claimed)
    }
}

/// Everything a callback needs to resolve its job row (AUDIT-P5): prefer the echoed
/// jobId exactly; fall back to newest job of that type for the image only when absent,
/// never trusting a jobId that points at a row of a different type.
pub async fn resolve_callback_job(
    pool: &PgPool,
    job_id: Option<&str>,
    image_id: Uuid,
    job_type: &str,
) -> Option<Job> {
    if let Some(id) = job_id.map(str::trim).filter(|s| !s.is_empty()) {
        let by_id: Option<Job> = sqlx::query_as("SELECT * FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        match by_id {
            Some(job) if job.job_type == job_type => return Some(job),
            Some(job) => tracing::warn!(
                "{job_type} callback for image {image_id} carried jobId {id}, but that job is of type {} — refusing to claim it",
                job.job_type
            ),
            None => tracing::warn!(
                "{job_type} callback for image {image_id} carried jobId {id}, but no such job row exists"
            ),
        }
    }
    sqlx::query_as(
        "SELECT * FROM jobs WHERE image_id = $1 AND type = $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(image_id)
    .bind(job_type)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

/// True when this layer is a region-redo overlay — a one-element patch stacked on a full pass,
/// not a pass of its own.
///
/// Several places independently pick "the newest layer of this type" and treat what they get as
/// complete: QA's hybrid prepare and its callback, get_image_info's region filter, and export's
/// activeLayer. Every one of them is wrong about an overlay, and each was found separately. The
/// test lives here so the next such reader has something to call instead of inventing a sixth.
pub fn is_redo_overlay(layer: &Layer) -> bool {
    layer
        .metadata_json
        .as_ref()
        .and_then(|m| m.get("overlay"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The newest *complete* layer of a type, ignoring region-redo overlays.
pub fn latest_complete_layer<'a>(layers: &'a [Layer], layer_type: &str) -> Option<&'a Layer> {
    layers
        .iter()
        .filter(|l| l.layer_type.eq_ignore_ascii_case(layer_type) && !is_redo_overlay(l))
        .max_by_key(|l| l.z_order)
}

/// Why a QA callback's verdicts cannot be accepted as a judgement of the page as it is now.
#[derive(Debug, PartialEq, Eq)]
pub enum QaRejection {
    /// The verdicts judge an older scene revision or a different artifact. Nothing is applied: a
    /// newer revision gets its own render and QA, and an old verdict must not edit it.
    Stale(String),
    /// The verdict set does not cover exactly what the page shows: missing, duplicate, foreign or
    /// malformed verdicts, or a displayed region that was never submitted. Nothing is applied and
    /// the page is not reported as passed.
    Incomplete(Vec<String>),
}

/// Regions the worker deliberately left out of vision QA (`qaSkipped`: `[{regionId, reason}]`),
/// because crops were on, the region could not be cropped, and `qaSkipUncroppable` said to leave
/// it out rather than send the whole page. Entries without a region id are dropped here and
/// reported by [`qa_coverage_problems`].
pub fn qa_skipped(accounting: &Value) -> Vec<(String, String)> {
    accounting
        .get("qaSkipped")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.get("regionId").and_then(Value::as_str)?;
            let reason = entry
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("could not be cropped");
            Some((id.to_owned(), reason.chars().take(200).collect()))
        })
        .collect()
}

/// Checks the verdict set against the stated targets and the worker's raw-response integrity
/// report. Pure, so every rejection rule is unit-tested without a database.
/// Why an incomplete QA stopped, from the worker's per-stage records (refusal plan §6):
/// the stage, the last model it actually asked, the reason code, its elapsed time and reported
/// tokens. The vision stage decides QA, so its record is preferred; a list of missing region IDs
/// alone says nothing a person can act on. `None` for a worker that sends no stage records.
pub fn qa_incomplete_cause(accounting: &Value) -> Option<String> {
    let stages = accounting
        .get("qaResponseIntegrity")?
        .get("stages")?
        .as_array()?;
    let incomplete = |name: &str| {
        stages.iter().find(|s| {
            s.get("stage").and_then(Value::as_str) == Some(name)
                && s.get("complete").and_then(Value::as_bool) == Some(false)
        })
    };
    let stage = incomplete("vision").or_else(|| incomplete("text"))?;
    let name = stage.get("stage").and_then(Value::as_str).unwrap_or("QA");
    let Some(last) = stage
        .get("attempts")
        .and_then(Value::as_array)
        .and_then(|a| a.last())
    else {
        return Some(format!("{name} QA had no model to ask"));
    };
    let text = |key: &str| last.get(key).and_then(Value::as_str).unwrap_or("-");
    let number = |key: &str| last.get(key).and_then(Value::as_u64).unwrap_or(0);
    let reason = reason_words(text("reason"));
    let exhausted = stage
        .get("remaining")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);
    // The last rung alone hid the real failure on 2026-12-15: the error named a free fallback
    // that timed out, while the series model before it had its every answer cut off.
    let earlier = stage
        .get("attempts")
        .and_then(Value::as_array)
        .map(|attempts| {
            attempts[..attempts.len().saturating_sub(1)]
                .iter()
                .map(|a| {
                    format!(
                        "{}: {} after {:.1} s",
                        a.get("model").and_then(Value::as_str).unwrap_or("-"),
                        reason_words(a.get("reason").and_then(Value::as_str).unwrap_or("-")),
                        a.get("elapsedMs").and_then(Value::as_u64).unwrap_or(0) as f64 / 1000.0,
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(format!(
        "{name} QA stopped at {model}: {reason} after {secs:.1} s ({prompt} in / {completion} out \
         tokens){tail}{before}",
        model = text("model"),
        secs = number("elapsedMs") as f64 / 1000.0,
        prompt = number("promptTokens"),
        completion = number("completionTokens"),
        tail = if exhausted { ", chain exhausted" } else { "" },
        before = if earlier.is_empty() {
            String::new()
        } else {
            format!("; tried before it: {}", earlier.join("; "))
        },
    ))
}

/// A worker reason code (`services/qa_coverage.py`) in words a person can act on.
fn reason_words(code: &str) -> String {
    match code {
        "no_compatible_endpoint" => {
            "no compatible endpoint (pick a model that supports this request)".to_string()
        }
        "deadline" => "no answer before the deadline".to_string(),
        "late_backlog" => {
            "skipped while too many calls past their deadline were still running".to_string()
        }
        "refused" => "the model declined".to_string(),
        "truncated" => "the reply was cut off".to_string(),
        "rate_limited" => "rate limited".to_string(),
        "missing_verdict" => "the reply left regions without a verdict".to_string(),
        other => other.to_string(),
    }
}

pub fn qa_coverage_problems(
    results: &[Value],
    accounting: &Value,
    displayed_region_ids: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(targets) = accounting.get("qaTargetIds").and_then(Value::as_array) else {
        return vec!["QA callback does not state which regions it judged".into()];
    };
    let targets: std::collections::BTreeSet<String> = targets
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    match accounting.get("qaResponseIntegrity") {
        Some(integrity) if integrity.get("complete").and_then(Value::as_bool) == Some(true) => {}
        Some(integrity) => problems.extend(
            integrity
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|e| format!("model response: {e}")),
        ),
        None => problems.push("QA callback carries no response-integrity report".into()),
    }
    // A skipped region was accounted for, not forgotten: it is flagged for review instead of
    // judged. It may not also be a target -- then it would be judged and skipped at once.
    let skipped_entries = accounting
        .get("qaSkipped")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let skipped: std::collections::BTreeSet<String> = qa_skipped(accounting)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    if skipped.len() != skipped_entries {
        problems.push("malformed or duplicate skipped region".into());
    }
    for id in &skipped {
        if Uuid::parse_str(id).is_err() {
            problems.push(format!("malformed skipped region {id}"));
        }
        if targets.contains(id) {
            problems.push(format!("region {id} is both judged and skipped"));
        }
    }
    for missing in displayed_region_ids.difference(&targets) {
        if !skipped.contains(missing) {
            problems.push(format!(
                "displayed region {missing} was not submitted to QA"
            ));
        }
    }
    let mut judged = std::collections::BTreeSet::new();
    for result in results {
        let Some(id) = result.get("regionId").and_then(Value::as_str) else {
            problems.push("verdict without regionId".into());
            continue;
        };
        if Uuid::parse_str(id).is_err() || !targets.contains(id) {
            problems.push(format!("verdict for foreign region {id}"));
            continue;
        }
        if !judged.insert(id.to_owned()) {
            problems.push(format!("duplicate verdict for {id}"));
        }
        let valid = match result.get("qaStatus").and_then(Value::as_str) {
            Some("passed") | Some("failed") | Some("reject_sfx") => true,
            Some("direct_fix") => result.get("directFix").is_some_and(Value::is_object),
            _ => false,
        };
        if !valid {
            problems.push(format!("malformed verdict for {id}"));
        }
    }
    for missing in targets.difference(&judged) {
        problems.push(format!("missing verdict for {missing}"));
    }
    problems.sort();
    problems.dedup();
    problems
}

/// Regions the current scene draws translated text for. Each one must carry a QA verdict.
async fn displayed_translation_regions(
    state: &AppState,
    page_id: Uuid,
) -> Result<std::collections::BTreeSet<String>, String> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT e.region_id::text FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE l.page_id = $1 AND l.type ILIKE 'translation' AND e.region_id IS NOT NULL \
           AND COALESCE(l.visible, TRUE) AND e.visible IS TRUE \
           AND btrim(COALESCE(e.text, '')) <> ''",
    )
    .bind(page_id)
    .fetch_all(&state.pool)
    .await
    .map_err(|err| err.to_string())?;
    Ok(ids.into_iter().collect())
}

/// Whether the verdicts judge the page's current scene. Non-hybrid QA must judge exactly the
/// artifact its render bound to the job; hybrid QA renders its own prepared scene, which must be
/// stored under this QA attempt's key.
async fn qa_judged_current_scene(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    page: &Page,
    accounting: &Value,
) -> Result<(), String> {
    let judged = accounting
        .get("judgedArtifact")
        .ok_or("QA callback does not identify the artifact it judged")?;
    let revision = judged
        .get("pageRevision")
        .and_then(Value::as_i64)
        .ok_or("judged artifact has no page revision")?;
    let digest = judged
        .get("logicalSceneSha256")
        .and_then(Value::as_str)
        .ok_or("judged artifact has no scene digest")?;
    if revision != i64::from(page.scene_revision) {
        return Err(format!(
            "verdicts judge revision {revision}; the page is at revision {}",
            page.scene_revision
        ));
    }
    let current: Option<String> = sqlx::query_scalar(
        "SELECT logical_scene_sha256 FROM page_scene_snapshots WHERE page_id = $1 AND revision = $2",
    )
    .bind(page.id)
    .bind(page.scene_revision)
    .fetch_optional(&state.pool)
    .await
    .map_err(|err| err.to_string())?;
    if current.as_deref() != Some(digest) {
        return Err("judged scene digest is not the current snapshot".into());
    }
    let identity = CALLBACK_IDENTITY
        .try_with(Clone::clone)
        .map_err(|_| "QA callback has no attempt identity")?;
    let bound: Option<Value> = match job_id {
        Some(id) => {
            sqlx::query_scalar::<_, Option<String>>("SELECT payload FROM jobs WHERE id = $1")
                .bind(id)
                .fetch_optional(&state.pool)
                .await
                .map_err(|err| err.to_string())?
                .flatten()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .and_then(|payload| payload.get("renderArtifact").cloned())
        }
        None => None,
    };
    let artifact = judged.get("artifact");
    let own_prefix = format!(
        "rendered/{image_id}/jobs/{}/attempts/{}/",
        identity.job_id, identity.attempt
    );
    let is_bound = bound.is_some() && artifact == bound.as_ref();
    let is_own_render = artifact
        .and_then(|a| a.get("storagePath"))
        .and_then(Value::as_str)
        .is_some_and(|path| path.starts_with(&own_prefix));
    if is_bound || is_own_render {
        Ok(())
    } else {
        Err("judged artifact is neither the bound render nor this QA attempt's own render".into())
    }
}

/// Validates a QA callback before any verdict is applied.
pub async fn check_qa_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    page: &Page,
    results: &[Value],
    accounting: &Value,
) -> Result<Option<QaRejection>, String> {
    if let Err(reason) = qa_judged_current_scene(state, job_id, image_id, page, accounting).await {
        return Ok(Some(QaRejection::Stale(reason)));
    }
    let displayed = displayed_translation_regions(state, page.id).await?;
    let mut problems = qa_coverage_problems(results, accounting, &displayed);
    // A skipped region must be one of this page's own: a worker bug must not be able to flag
    // regions elsewhere for review.
    let skipped = qa_skipped(accounting);
    if !skipped.is_empty() {
        let on_page: std::collections::BTreeSet<String> =
            sqlx::query_scalar::<_, String>("SELECT id::text FROM ocr_regions WHERE page_id = $1")
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .map_err(|err| err.to_string())?
                .into_iter()
                .collect();
        for (id, _) in &skipped {
            if !on_page.contains(id) {
                problems.push(format!("skipped region {id} is not on this page"));
            }
        }
        problems.sort();
        problems.dedup();
    }
    Ok((!problems.is_empty()).then_some(QaRejection::Incomplete(problems)))
}

/// Claims the right to apply a result callback (AUDIT-P4). False ⇒ already applied:
/// log and drop the duplicate.
pub async fn claim_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    job_type: &str,
) -> bool {
    let Ok(identity) = CALLBACK_IDENTITY.try_with(Clone::clone) else {
        tracing::warn!("Rejecting {job_type} callback without request identity");
        return false;
    };
    if job_id != Some(identity.job_id.as_str()) {
        tracing::warn!(
            "Rejecting {job_type} callback whose payload job id disagrees with its headers"
        );
        return false;
    }
    let result = sqlx::query(
        "UPDATE jobs SET callback_applied_at = now(), status = 'COMPLETED', updated_at = now() \
         WHERE id = $1 AND image_id = $2 AND type = $3 AND status = 'PROCESSING' \
           AND attempt = $4 AND input_generation = $5 AND lease_token = $6 \
           AND callback_applied_at IS NULL \
           AND (jobs.page_id IS NULL \
                OR jobs.input_generation \
                   = (SELECT p.input_generation FROM pages p WHERE p.id = jobs.page_id)) \
           AND (started_at IS NULL OR started_at > now() - make_interval(secs => $7))",
    )
    .bind(&identity.job_id)
    .bind(image_id)
    .bind(job_type)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .bind(JOB_MAX_RUNTIME_SECS as f64)
    .execute(&state.pool)
    .await;
    match result {
        Ok(res) if res.rows_affected() > 0 => true,
        Ok(_) => {
            tracing::warn!(
                "Ignoring duplicate or stale {job_type} callback for image {image_id} — job {} was not claimable",
                identity.job_id
            );
            false
        }
        Err(err) => {
            tracing::error!("claimCallback failed for job {}: {err}", identity.job_id);
            false
        }
    }
}

/// Transaction-scoped `claim_callback`, for callers whose writes must land or fail *with* the
/// claim.
///
/// The pool-based version marks the delivery applied in its own statement, so a caller that claims
/// and then fails leaves the job flagged and the worker's retry discarded as a duplicate — the
/// result lost. Claiming inside the caller's transaction makes a rollback release the claim too.
///
/// The two refusals are NOT the same thing and callers that can say so should say so:
/// [`ClaimOutcome::AlreadyApplied`] is a worker re-sending a delivery whose result did land, and
/// is a success from its point of view; [`ClaimOutcome::NotCurrent`] is an attempt that has been
/// superseded — recovered, redone, or fenced out by a new page generation — and whose work must
/// stop rather than be retried against the same stale identity.
pub async fn claim_callback_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    job_id: Option<&str>,
    image_id: Uuid,
    job_type: &str,
) -> Result<ClaimOutcome, sqlx::Error> {
    let Ok(identity) = CALLBACK_IDENTITY.try_with(Clone::clone) else {
        return Ok(ClaimOutcome::NotCurrent);
    };
    if job_id != Some(identity.job_id.as_str()) {
        return Ok(ClaimOutcome::NotCurrent);
    }
    let job: Option<Job> = match job_id.filter(|s| !s.is_empty()) {
        Some(id) => {
            sqlx::query_as("SELECT * FROM jobs WHERE id = $1 FOR UPDATE")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?
        }
        // Deliberately no fallback to "newest job for this image and type". Region redos run
        // several at a time on one image, one per bubble, so that lookup claims another region's
        // job and drops this region's result as a duplicate.
        None => None,
    };
    let Some(job) = job else {
        return Ok(ClaimOutcome::NotCurrent);
    };
    if !job.job_type.eq_ignore_ascii_case(job_type) {
        return Ok(ClaimOutcome::NotCurrent);
    }
    if job.image_id != Some(image_id) {
        tracing::warn!(
            "Ignoring job {} while claiming {job_type} callback for image {image_id}: job belongs to image {:?}",
            job.id,
            job.image_id
        );
        return Ok(ClaimOutcome::NotCurrent);
    }
    let res = sqlx::query(
        "UPDATE jobs SET callback_applied_at = now(), status='COMPLETED', updated_at=now() \
         WHERE id = $1 AND status='PROCESSING' AND attempt=$2 AND input_generation=$3 \
           AND lease_token=$4 AND callback_applied_at IS NULL \
           AND (jobs.page_id IS NULL \
                OR jobs.input_generation \
                   = (SELECT p.input_generation FROM pages p WHERE p.id = jobs.page_id)) \
           AND (started_at IS NULL OR started_at > now() - make_interval(secs => $5))",
    )
    .bind(&job.id)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .bind(JOB_MAX_RUNTIME_SECS as f64)
    .execute(&mut **tx)
    .await?;
    if res.rows_affected() == 0 {
        // The row exists and belongs to this image, so the only ways to land here are: the result
        // was already applied, or this delivery is not speaking for the current attempt. One more
        // read separates them, and the caller answers the worker differently for each.
        let outcome = if job.callback_applied_at.is_some() {
            tracing::warn!(
                "Ignoring duplicate {job_type} callback for image {image_id} — job {} already applied its result",
                job.id
            );
            ClaimOutcome::AlreadyApplied
        } else {
            tracing::warn!(
                "Refusing superseded {job_type} callback for image {image_id} — job {} is {} at attempt {:?}/generation {}, not the attempt that called",
                job.id,
                job.status,
                job.attempt,
                job.input_generation
            );
            ClaimOutcome::NotCurrent
        };
        return Ok(outcome);
    }
    Ok(ClaimOutcome::Claimed)
}

/// Marks a job whose result was claimed but whose application then failed.
///
/// `claim_callback` (the pool variant, used by panel/OCR/translation/QA/QA-re-OCR) marks the row
/// COMPLETED in a statement of its own, so a handler that errors *after* the claim — a rolled-back
/// result transaction, a missing row — would otherwise leave a job that reads as a finished stage
/// with nothing applied and no retry. The reliability gate wants an explicit failure state, so say
/// so on the row. The worker's own retry PATCH is what re-arms it (FAILED -> PENDING, one attempt
/// further on), which the transition table in `routes::internal` permits for exactly this case.
pub async fn mark_claimed_callback_failed(state: &AppState, job_id: &str, error: &str) {
    let updated: Result<Option<Job>, sqlx::Error> = sqlx::query_as(
        "UPDATE jobs SET status = 'FAILED', error = $2, updated_at = now() \
         WHERE id = $1 AND status <> 'FAILED' RETURNING *",
    )
    .bind(job_id)
    .bind(error)
    .fetch_optional(&state.pool)
    .await;
    match updated {
        Ok(Some(job)) => {
            if let Some(image_id) = job.image_id {
                state
                    .sse
                    .emit_event_for_image(
                        image_id,
                        "job_update",
                        &serde_json::to_string(&job).unwrap_or_default(),
                    )
                    .await;
            }
        }
        Ok(None) => {}
        Err(err) => tracing::error!("Could not mark claimed job {job_id} FAILED: {err}"),
    }
}

/// Resolves the page a callback reports on: exact pageId first, then first page for
/// the image.
pub async fn resolve_page_for_callback(
    pool: &PgPool,
    image_id: Uuid,
    page_id: Option<Uuid>,
) -> Option<Page> {
    if let Some(page_id) = page_id {
        return sqlx::query_as("SELECT * FROM pages WHERE id = $1")
            .bind(page_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
    }
    // Same trap as clone.rs: pages has no created_at, so this ordering errored and
    // .ok().flatten() reported "no such page" for every page_id-less callback.
    sqlx::query_as("SELECT * FROM pages WHERE image_id = $1 ORDER BY page_number ASC LIMIT 1")
        .bind(image_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

/// Marks the job a callback belongs to FAILED and pushes the update down the stream.
pub async fn fail_job(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    job_type: &str,
    error: &str,
) {
    let Some(mut job) = resolve_callback_job(&state.pool, job_id, image_id, job_type).await else {
        tracing::warn!("No {job_type} job row found for image {image_id} — cannot mark it FAILED");
        return;
    };
    let _ = sqlx::query(
        "UPDATE jobs SET status = 'FAILED', error = $2, updated_at = now() WHERE id = $1",
    )
    .bind(&job.id)
    .bind(error)
    .execute(&state.pool)
    .await;
    job.status = "FAILED".into();
    job.error = Some(error.to_string());
    state
        .sse
        .emit_event_for_image(
            image_id,
            "job_update",
            &serde_json::to_string(&job).unwrap_or_default(),
        )
        .await;
}

fn extract_uuid(map: &Value, key: &str) -> Option<Uuid> {
    map.get(key)?.as_str().and_then(|s| Uuid::parse_str(s).ok())
}

// ---------------------------------------------------------------------------
// Enqueue path
// ---------------------------------------------------------------------------

/// Port of startPipeline: mint/refresh the trace id, reuse existing panels (detection
/// is geometric and shared across pages), enter at OCR when they exist.
pub async fn start_pipeline(
    state: &AppState,
    image_id: Uuid,
    page_id: Option<Uuid>,
    chapter_id: Option<Uuid>,
) {
    if let Some(redis) = &state.redis {
        let trace_id = Uuid::new_v4().to_string();
        let _ = redis
            .set_ex(
                &format!("pipeline:trace:{image_id}"),
                &trace_id,
                PIPELINE_TRACE_TTL_SECS,
            )
            .await;
        tracing::info!("Pipeline trace for image {image_id} is {trace_id}");
    }

    let panels_exist: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM panels WHERE image_id = $1)")
            .bind(image_id)
            .fetch_one(&state.pool)
            .await
            .unwrap_or(false);

    if panels_exist {
        tracing::info!(
            "Panels already exist for image {image_id} — reusing them and starting pipeline at OCR"
        );
        enqueue_job_directly(
            state,
            "ocr",
            image_id,
            page_id,
            chapter_id,
            "normal",
            |_| {},
        )
        .await;
        return;
    }
    enqueue_job_directly(
        state,
        "panel-detection",
        image_id,
        page_id,
        chapter_id,
        "normal",
        |_| {},
    )
    .await;
}

/// The AUTHORITY for payload construction (task keys ocr/tl/qaLLM/qaVLM live here).
///
/// Returns whether the DB insert happened; the Redis push is performed here AFTER our
/// own single-statement insert has committed (each handler-level transaction wraps the
/// CALLER's writes; the job row itself commits atomically inside this function).
#[allow(clippy::too_many_arguments)]
/// The immutable-render ledger row an enqueue must write between the `jobs` insert and the
/// Redis push. `page_render_jobs.job_id` references `jobs.id` (not deferrable), so the row cannot
/// exist before the job; and the worker may call back within seconds of the push, so it cannot
/// be written after it either. E04's transport wrote it first and would have failed the foreign
/// key on every queued render — found on the first live run of tracker R1.
pub struct RenderLedger {
    pub page_id: Uuid,
    pub page_revision: i32,
    pub logical_scene_sha256: String,
}

pub async fn enqueue_job_directly(
    state: &AppState,
    job_type: &str,
    image_id: Uuid,
    page_id: Option<Uuid>,
    chapter_id: Option<Uuid>,
    priority: &str,
    customize: impl FnOnce(&mut serde_json::Map<String, Value>),
) {
    enqueue_job_with_ledger(
        state, job_type, image_id, page_id, chapter_id, priority, customize, None,
    )
    .await;
}

/// Persist a successor while applying a callback result. The caller publishes it only after its
/// transaction commits; the pending-job reconciler is the durable fallback if that process dies.
/// It intentionally derives the immutable routing/config fields from the accepted parent payload.
pub async fn persist_next_job_tx(
    tx: &mut Transaction<'_, Postgres>,
    parent: &Job,
    job_type: &str,
    image_id: Uuid,
    page: &Page,
    customize: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Result<(String, String), sqlx::Error> {
    let job_id = Uuid::new_v4().to_string();
    let lease_token = Uuid::new_v4().to_string();
    let mut payload = parent
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default();
    payload.insert("jobId".into(), json!(job_id));
    payload.insert("type".into(), json!(job_type));
    payload.insert("imageId".into(), json!(image_id.to_string()));
    payload.insert("pageId".into(), json!(page.id.to_string()));
    payload.insert("attempt".into(), json!(1));
    payload.insert("inputGeneration".into(), json!(page.input_generation));
    payload.insert("leaseToken".into(), json!(lease_token));
    customize(&mut payload);
    let payload = Value::Object(payload).to_string();
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, trace_id, payload, input_generation, lease_token, created_at, updated_at) \
         VALUES ($1,$2,'PENDING',$3,$4,1,3,$5,$6,$7,$8,now(),now())",
    )
    .bind(&job_id)
    .bind(job_type)
    .bind(image_id)
    .bind(page.id)
    .bind(&parent.trace_id)
    .bind(&payload)
    .bind(page.input_generation)
    .bind(&lease_token)
    .execute(&mut **tx)
    .await?;
    Ok((job_id, payload))
}

/// `enqueue_job_directly` plus an immutable-render ledger row for the same job id. Returns
/// whether the job (and its ledger row) were persisted.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_job_with_ledger(
    state: &AppState,
    job_type: &str,
    image_id: Uuid,
    page_id: Option<Uuid>,
    chapter_id: Option<Uuid>,
    priority: &str,
    customize: impl FnOnce(&mut serde_json::Map<String, Value>),
    ledger: Option<RenderLedger>,
) -> bool {
    enqueue_job_returning_id(
        state, job_type, image_id, page_id, chapter_id, priority, customize, ledger,
    )
    .await
    .is_some()
}

/// [`enqueue_job_with_ledger`], answering with the persisted job's ID once its row (and ledger
/// row) committed, or None when nothing was persisted. A caller that hands the ID out -- the
/// region redo receipt -- therefore never names a job that does not exist.
#[allow(clippy::too_many_arguments)]
pub async fn enqueue_job_returning_id(
    state: &AppState,
    job_type: &str,
    image_id: Uuid,
    page_id: Option<Uuid>,
    chapter_id: Option<Uuid>,
    priority: &str,
    customize: impl FnOnce(&mut serde_json::Map<String, Value>),
    ledger: Option<RenderLedger>,
) -> Option<String> {
    // Trace id: read or create, refreshing the TTL on every hand-off (AUDIT-P8).
    let trace_id = match &state.redis {
        Some(redis) => match redis.get(&format!("pipeline:trace:{image_id}")).await {
            Ok(Some(existing)) => {
                let _ = redis
                    .expire(
                        &format!("pipeline:trace:{image_id}"),
                        PIPELINE_TRACE_TTL_SECS,
                    )
                    .await;
                existing
            }
            _ => {
                let fresh = Uuid::new_v4().to_string();
                let _ = redis
                    .set_ex(
                        &format!("pipeline:trace:{image_id}"),
                        &fresh,
                        PIPELINE_TRACE_TTL_SECS,
                    )
                    .await;
                fresh
            }
        },
        None => Uuid::new_v4().to_string(),
    };

    let job_row_id = Uuid::new_v4().to_string();
    let lease_token = Uuid::new_v4().to_string();
    let mut job = serde_json::Map::new();
    job.insert("jobId".into(), json!(job_row_id));
    job.insert("traceId".into(), json!(trace_id));
    job.insert("type".into(), json!(job_type));
    job.insert("imageId".into(), json!(image_id.to_string()));
    job.insert("priority".into(), json!(priority));
    job.insert("attempt".into(), json!(1));
    job.insert("leaseToken".into(), json!(lease_token));
    job.insert("maxAttempts".into(), json!(3));
    job.insert("createdAt".into(), json!(chrono::Utc::now().to_rfc3339()));

    // Resolve the page: explicit id > chapter+image > first page for the image.
    let mut page_opt: Option<Page> = None;
    if let Some(pid) = page_id {
        page_opt = sqlx::query_as("SELECT * FROM pages WHERE id = $1")
            .bind(pid)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
    }
    if page_opt.is_none()
        && let Some(cid) = chapter_id
    {
        page_opt =
            sqlx::query_as("SELECT * FROM pages WHERE chapter_id = $1 AND image_id = $2 LIMIT 1")
                .bind(cid)
                .bind(image_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
    }
    if page_opt.is_none() {
        page_opt = sqlx::query_as(
            "SELECT * FROM pages WHERE image_id = $1 ORDER BY page_number ASC LIMIT 1",
        )
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    }

    if let Some(page) = &page_opt {
        job.insert("pageId".into(), json!(page.id.to_string()));
        job.insert("chapterId".into(), json!(page.chapter_id.to_string()));

        let chapter: Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
            .bind(page.chapter_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
        if let Some(chapter) = &chapter {
            let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
                .bind(chapter.series_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
            if let Some(series) = &series {
                job.insert(
                    "readingDirection".into(),
                    json!(series.reading_direction.trim().to_lowercase()),
                );
                if let Some(lang) = &series.source_language {
                    job.insert("sourceLanguage".into(), json!(lang.trim().to_lowercase()));
                }
                if let Some(lang) = &series.target_language {
                    job.insert("targetLanguage".into(), json!(lang.trim().to_lowercase()));
                }
                job.insert("pageNumber".into(), json!(page.page_number));
                job.insert("chapterNumber".into(), json!(chapter.chapter_number));
                if let Some(title) = &chapter.title {
                    job.insert("chapterTitle".into(), json!(title));
                }
                job.insert("seriesTitle".into(), json!(series.title));

                let defaults = crate::settings::PipelineDefaults::from_env();
                let settings = load_global_settings(&state.pool, &defaults, &state.providers).await;

                let ch_ocr_provider = chapter.ocr_provider.as_deref();
                let s_ocr_provider = series.ocr_provider.as_deref();
                let resolved_ocr_provider =
                    resolve_model(ch_ocr_provider, s_ocr_provider, &settings.ocr_provider);
                job.insert("ocrProvider".into(), json!(resolved_ocr_provider));

                let global_ocr_model = if resolved_ocr_provider == "local" {
                    settings.local_ocr_model.clone()
                } else {
                    settings.ocr_model.clone()
                };
                job.insert(
                    "ocrModel".into(),
                    json!(crate::resolve::resolve_model_with_check(
                        state,
                        chapter.ocr_model.as_deref(),
                        series.ocr_model.as_deref(),
                        &global_ocr_model,
                        &resolved_ocr_provider,
                        "ocr",
                    )),
                );

                let resolved_tl_provider = resolve_model(
                    chapter.tl_provider.as_deref(),
                    series.tl_provider.as_deref(),
                    &settings.tl_provider,
                );
                job.insert("tlProvider".into(), json!(resolved_tl_provider));
                job.insert(
                    "tlModel".into(),
                    json!(crate::resolve::resolve_model_with_check(
                        state,
                        chapter.tl_model.as_deref(),
                        series.tl_model.as_deref(),
                        &settings.tl_model,
                        &resolved_tl_provider,
                        "tl",
                    )),
                );

                let resolved_qa_provider = resolve_model(
                    chapter.qa_provider.as_deref(),
                    series.qa_provider.as_deref(),
                    &settings.qa_provider,
                );
                job.insert("qaProvider".into(), json!(resolved_qa_provider));

                let resolved_qa_llm = crate::resolve::resolve_model_with_check(
                    state,
                    chapter.qa_llm_model.as_deref(),
                    series.qa_llm_model.as_deref(),
                    &settings.qa_llm_model,
                    &resolved_qa_provider,
                    "qaLLM",
                );
                job.insert("qaLlmModel".into(), json!(resolved_qa_llm.clone()));

                job.insert(
                    "routingStrategy".into(),
                    json!(resolve_model(
                        chapter.routing_strategy.as_deref(),
                        series.routing_strategy.as_deref(),
                        &settings.routing_strategy,
                    )),
                );

                let resolved_qa_vlm = crate::resolve::resolve_model_with_check(
                    state,
                    chapter.qa_vlm_model.as_deref(),
                    series.qa_vlm_model.as_deref(),
                    &settings.qa_vlm_model,
                    &resolved_qa_provider,
                    "qaVLM",
                );
                job.insert("qaVlmModel".into(), json!(resolved_qa_vlm.clone()));
                // Global only, read at queue time: a job keeps the value it was queued with, so
                // flipping a switch never changes a job already in flight.
                job.insert("refusalFields".into(), json!(settings.refusal_fields));
                job.insert("qaVisionCrops".into(), json!(settings.qa_vision_crops));
                job.insert(
                    "qaSkipUncroppable".into(),
                    json!(settings.qa_skip_uncroppable),
                );

                let mut resolved_qa_mode = resolve_model(
                    chapter.qa_mode.as_deref(),
                    series.qa_mode.as_deref(),
                    &settings.qa_mode,
                );
                let vlm_usable =
                    has_usable_model(state, &resolved_qa_provider, &resolved_qa_vlm, "qaVLM");
                let llm_usable =
                    has_usable_model(state, &resolved_qa_provider, &resolved_qa_llm, "qaLLM");

                // Mode "auto" prefers VLM, falling back to LLM when unsupported; explicit
                // modes also gracefully fall back to the other when unavailable.
                if resolved_qa_mode.eq_ignore_ascii_case("auto") {
                    if vlm_usable {
                        resolved_qa_mode = "vlm".into();
                    } else if llm_usable {
                        resolved_qa_mode = "llm".into();
                    }
                } else if resolved_qa_mode.eq_ignore_ascii_case("vlm") && !vlm_usable && llm_usable
                {
                    tracing::warn!(
                        "VLM mode explicitly requested but not available for provider '{resolved_qa_provider}'. Falling back to LLM."
                    );
                    resolved_qa_mode = "llm".into();
                } else if resolved_qa_mode.eq_ignore_ascii_case("llm") && !llm_usable && vlm_usable
                {
                    tracing::warn!(
                        "LLM mode explicitly requested but not available for provider '{resolved_qa_provider}'. Falling back to VLM."
                    );
                    resolved_qa_mode = "vlm".into();
                }
                job.insert("qaMode".into(), json!(resolved_qa_mode));

                let resolved_fallback = chapter
                    .use_fallback_models
                    .or(series.use_fallback_models)
                    .unwrap_or(settings.use_fallback_models);
                job.insert("useFallbackModels".into(), json!(resolved_fallback));

                // Refusal plan §4: the ordered alternate lists of the job's *resolved* providers,
                // snapshotted at queue time like every switch above, so a Settings edit affects
                // the next job and never one in flight. Always written (an empty array included):
                // the worker reads its environment only for a job queued without the key.
                // Chapter, then series, then System Settings for the resolved provider (§4).
                let tl_refusal_list = crate::settings::resolve_tl_refusal_list(
                    &state.pool,
                    &settings,
                    &resolved_tl_provider,
                    chapter
                        .tl_refusal_fallback_models
                        .as_ref()
                        .map(|l| l.0.as_slice()),
                    series
                        .tl_refusal_fallback_models
                        .as_ref()
                        .map(|l| l.0.as_slice()),
                )
                .await;
                job.insert("tlRefusalFallbackModels".into(), json!(tl_refusal_list));
                // Model sync (#441): each stage's ordered fallback list, resolved like the refusal
                // list (chapter, series, Settings for the resolved provider, env seed) and ending
                // on the Settings model. Always written: the worker reads its env only for a job
                // queued without the key. The local OCR provider has no list (det+rec pairs).
                let chapter_lists = chapter.fallback_models.as_ref().map(|l| &l.0);
                let series_lists = series.fallback_models.as_ref().map(|l| &l.0);
                for (stage, provider) in [
                    (
                        crate::settings::FallbackStage::Ocr,
                        resolved_ocr_provider.as_str(),
                    ),
                    (
                        crate::settings::FallbackStage::Tl,
                        resolved_tl_provider.as_str(),
                    ),
                    (
                        crate::settings::FallbackStage::QaLlm,
                        resolved_qa_provider.as_str(),
                    ),
                    (
                        crate::settings::FallbackStage::QaVlm,
                        resolved_qa_provider.as_str(),
                    ),
                ] {
                    let primary = job
                        .get(match stage {
                            crate::settings::FallbackStage::Ocr => "ocrModel",
                            crate::settings::FallbackStage::Tl => "tlModel",
                            crate::settings::FallbackStage::QaLlm => "qaLlmModel",
                            crate::settings::FallbackStage::QaVlm => "qaVlmModel",
                        })
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let list = if provider.eq_ignore_ascii_case("local") {
                        Vec::new()
                    } else {
                        crate::settings::job_fallback_list(
                            &state.pool,
                            &settings,
                            stage,
                            provider,
                            &primary,
                            chapter_lists,
                            series_lists,
                        )
                        .await
                    };
                    job.insert(stage.job_key().into(), json!(list));
                }

                // Refusal plan §6: the stage efforts, snapshotted like the lists. "" keeps the
                // model's default; the worker gates any other value by the model's capability.
                job.insert(
                    "tlReasoningEffort".into(),
                    json!(settings.tl_reasoning_effort),
                );
                job.insert(
                    "qaReasoningEffort".into(),
                    json!(settings.qa_reasoning_effort),
                );

                job.insert(
                    "cleanupMode".into(),
                    json!(crate::settings::cleanup_mode(&resolve_model(
                        chapter.cleanup_mode.as_deref(),
                        series.cleanup_mode.as_deref(),
                        &settings.cleanup_mode,
                    ))),
                );

                // Chapter, then series, then System Settings; the OCR handler groups fragments
                // with it and the rest of the pipeline ignores it.
                job.insert(
                    "ocrMergeThreshold".into(),
                    json!(crate::settings::ocr_merge_threshold(
                        chapter
                            .ocr_merge_threshold
                            .or(series.ocr_merge_threshold)
                            .unwrap_or(settings.ocr_merge_threshold),
                    )),
                );

                // E2 (#180): chapter, then series, then System Settings; the OCR handler sets each
                // region's angle when this is true.
                job.insert(
                    "ocrTextAngle".into(),
                    json!(
                        chapter
                            .ocr_text_angle
                            .or(series.ocr_text_angle)
                            .unwrap_or(settings.ocr_text_angle)
                    ),
                );

                // Chapter, then series, then System Settings; the cleanup handler grows the erase
                // mask over the outline or glow round lettering when this is true.
                job.insert(
                    "cleanupHaloGrow".into(),
                    json!(
                        chapter
                            .cleanup_halo_grow
                            .or(series.cleanup_halo_grow)
                            .unwrap_or(settings.cleanup_halo_grow)
                    ),
                );
            }
        }
    }

    // A page's source/geometry generation fences OCR, layout, cleanup and translation
    // attempts. Image-only legacy jobs deliberately use generation zero.
    let input_generation = page_opt.as_ref().map(|p| p.input_generation).unwrap_or(0);
    job.insert("inputGeneration".into(), json!(input_generation));

    // AUDIT-R1/F16: the rectangle text is fitted into. The padding reaches the renderer through
    // each scene object's `style.padding` (the builder resolves it per box); the safety percent
    // has no field in the frozen scene contract, so render jobs carry it and the worker hands it
    // to the renderer with each text object. The percentage/max are sent for the record.
    let geometry = crate::settings::text_box_geometry(&state.pool).await;
    job.insert(
        "textBoxPaddingPercent".into(),
        json!(geometry.padding_percent),
    );
    job.insert("textBoxPaddingMinPx".into(), json!(geometry.padding_min_px));
    job.insert("textBoxPaddingMaxPx".into(), json!(geometry.padding_max_px));
    job.insert(
        "textBoxSafetyPercent".into(),
        json!(geometry.safety_percent),
    );

    customize(&mut job);
    // Immutable render scheduling reserves its database job ID before constructing this
    // generic payload. Other callers retain the freshly generated ID above.
    let job_row_id = job
        .get("jobId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(job_row_id);
    let payload = Value::Object(job).to_string();

    // One transaction for the job and its render ledger: a ledger INSERT that failed after the job
    // row committed left a PENDING job the render callback rejects (no ledger) and the debounce
    // re-enqueues beside.
    let inserted: Result<(), sqlx::Error> = async {
        let mut tx = state.pool.begin().await?;
        sqlx::query(
            "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, trace_id, payload, input_generation, lease_token, created_at, updated_at) \
             VALUES ($1, $2, 'PENDING', $3, $4, 1, 3, $5, $6, $7, $8, now(), now())",
        )
        .bind(&job_row_id)
        .bind(job_type)
        .bind(image_id)
        // AUDIT-B17: the column has always existed and `Job` has always deserialised it, but the
        // INSERT omitted it, so every row read back had `pageId: null`. Consumers had to fall back
        // to imageId, and the obvious query (`WHERE page_id = …`) silently matched nothing — which
        // is what the first cut of the W13 ordering gate walked into.
        .bind(page_opt.as_ref().map(|p| p.id))
        .bind(&trace_id)
        .bind(&payload)
        .bind(input_generation)
        .bind(&lease_token)
        .execute(&mut *tx)
        .await?;
        if let Some(ledger) = &ledger {
            sqlx::query(
                "INSERT INTO page_render_jobs \
                 (job_id, page_id, page_revision, logical_scene_sha256, status) \
                 VALUES ($1, $2, $3, $4, 'queued')",
            )
            .bind(&job_row_id)
            .bind(ledger.page_id)
            .bind(ledger.page_revision)
            .bind(&ledger.logical_scene_sha256)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await
    }
    .await;

    match inserted {
        Ok(()) => {
            // SSE first (Java emitted inside the tx), Redis push after the commit.
            let db_job = JobRowSnapshot {
                id: job_row_id.clone(),
                job_type: job_type.to_string(),
                image_id: Some(image_id),
                trace_id: Some(trace_id),
                payload: Some(payload.clone()),
                status: "PENDING".into(),
                attempt: Some(1),
                max_attempts: Some(3),
                error: None,
                started_at: None,
                created_at: None,
                updated_at: None,
                callback_applied_at: None,
                page_id: page_opt.map(|p| p.id),
                input_generation,
                lease_token: Some(lease_token),
                lease_expires_at: None,
                heartbeat_at: None,
                progress_at: None,
            };
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(&db_job).unwrap_or_default(),
                )
                .await;
            push_persisted_job_if_queue_running(state, &job_row_id, job_type, &payload).await;
            Some(job_row_id)
        }
        Err(err) => {
            tracing::error!("Failed to enqueue {job_type} job for image {image_id}: {err}");
            None
        }
    }
}

/// Minimal Job-shaped view for SSE serialization right after insert (the full struct
/// round-trip is unnecessary; fields mirror models::Job's camelCase output).
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct JobRowSnapshot {
    id: String,
    #[serde(rename = "type")]
    job_type: String,
    image_id: Option<Uuid>,
    page_id: Option<Uuid>,
    attempt: Option<i32>,
    callback_applied_at: Option<chrono::DateTime<chrono::Utc>>,
    created_at: Option<chrono::DateTime<chrono::Utc>>,
    error: Option<String>,
    max_attempts: Option<i32>,
    payload: Option<String>,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    status: String,
    trace_id: Option<String>,
    updated_at: Option<chrono::DateTime<chrono::Utc>>,
    input_generation: i32,
    lease_token: Option<String>,
    lease_expires_at: Option<chrono::DateTime<chrono::Utc>>,
    heartbeat_at: Option<chrono::DateTime<chrono::Utc>>,
    progress_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// afterCommit parity: push to the stage queue unless the global pause gate is closed.
pub async fn push_persisted_job_if_queue_running(
    state: &AppState,
    job_id: &str,
    job_type: &str,
    payload: &str,
) {
    let Some(redis) = &state.redis else { return };
    match redis.queue_paused().await {
        Ok(false) => push_job_to_redis(state, job_type, payload).await,
        Ok(true) => {
            tracing::info!("Queue is paused. Job {job_id} saved to DB but not pushed to Redis.")
        }
        Err(err) => tracing::error!("Failed to check queue pause gate for job {job_id}: {err}"),
    }
}

/// RPUSH the payload onto `queue:{type}`.
pub async fn push_job_to_redis(state: &AppState, job_type: &str, payload: &str) {
    if let Some(redis) = &state.redis {
        let queue_name = format!("queue:{job_type}");
        if let Err(err) = redis.push_to_queue(&queue_name, payload).await {
            tracing::error!("Failed to push job onto {queue_name}: {err}");
        }
    }
}

/// Deletes the unfinished jobs of pages that no longer exist, left by deletes from before
/// [`drop_unfinished_page_jobs`]. Their worker aborts on the missing image and cannot fail a job
/// that never started, so re-pushing them would only repeat that on every resume.
pub async fn drop_jobs_of_deleted_pages(pool: &PgPool) {
    match sqlx::query(
        "DELETE FROM jobs j WHERE j.status NOT IN ('COMPLETED', 'NEEDS_REVIEW') AND j.page_id IS NOT NULL \
         AND NOT EXISTS (SELECT 1 FROM pages p WHERE p.id = j.page_id)",
    )
    .execute(pool)
    .await
    {
        Ok(done) if done.rows_affected() > 0 => tracing::info!(
            "Dropped {} unfinished jobs whose page was deleted",
            done.rows_affected()
        ),
        Ok(_) => {}
        Err(err) => tracing::warn!("Could not drop jobs of deleted pages: {err}"),
    }
}

/// Re-pushes every PENDING job after wiping the queues (startup / resume).
pub async fn requeue_pending_jobs(state: &AppState) {
    let Some(redis) = &state.redis else { return };
    for key in HEAVY_QUEUES.into_iter().chain(LIGHT_QUEUES) {
        let _ = redis.delete(key).await;
    }

    drop_jobs_of_deleted_pages(&state.pool).await;

    // A deferred job waits for its time; `release_due_deferrals` pushes it then.
    let pending: Vec<Job> = sqlx::query_as(
        "SELECT * FROM jobs WHERE status = 'PENDING' AND not_before IS NULL ORDER BY created_at ASC",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    tracing::info!(
        "Re-queuing {} PENDING jobs onto Redis queues",
        pending.len()
    );
    for job in &pending {
        if let Some(payload) = &job.payload {
            push_job_to_redis(state, &job.job_type, payload).await;
        }
    }
}

/// Pushes deferred jobs whose `not_before` has passed (refusal plan §5).
///
/// The deferral wrote no queue entry, so this is the one place a deferred job is dispatched: once,
/// by clearing `not_before` in the same statement that selects it. A paused or cancelled job is no
/// longer PENDING and is not released; one resumed while still parked waits here for its time.
pub async fn release_due_deferrals(state: &AppState) -> usize {
    let due: Vec<Job> = match sqlx::query_as(
        "UPDATE jobs SET not_before = NULL, updated_at = now() \
         WHERE status = 'PENDING' AND not_before IS NOT NULL AND not_before <= now() \
         RETURNING *",
    )
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!("Could not release deferred jobs: {err}");
            return 0;
        }
    };
    for job in &due {
        if let Some(payload) = &job.payload {
            push_job_to_redis(state, &job.job_type, payload).await;
        }
        if let Some(image_id) = job.image_id {
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(job).unwrap_or_default(),
                )
                .await;
        }
    }
    if !due.is_empty() {
        tracing::info!("Released {} deferred job(s)", due.len());
    }
    due.len()
}

/// Whether a page has regions a person still has to look at: the same rule as the Queue's
/// review rows (`routes::jobs::review_pages`), for one page.
pub async fn page_has_open_review(pool: &PgPool, page_id: Uuid) -> bool {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM ocr_regions r WHERE r.page_id = $1 \
           AND COALESCE(r.qa_status, '') NOT IN ('rejected', 'reject_sfx') \
           AND (r.qa_status IN ('failed', 'manual_review', 'cleanup_review') \
                OR r.translation_failed IS TRUE))",
    )
    .bind(page_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

/// Refusal plan §7: a run that finished with explained manual work ends as NEEDS_REVIEW, a
/// terminal *outcome* and not a runnable state. Only a row the callback already completed is
/// changed, so a FAILED job (or one superseded since) stays as it is. Returns whether it changed.
pub async fn mark_needs_review(state: &AppState, identity: &CallbackIdentity) -> bool {
    // Fenced by the attempt that applied its callback: a late callback from a superseded attempt
    // must not relabel the outcome of the attempt that replaced it.
    let row: Option<Job> = sqlx::query_as(
        "UPDATE jobs SET status = 'NEEDS_REVIEW', updated_at = now() \
         WHERE id = $1 AND status = 'COMPLETED' AND callback_applied_at IS NOT NULL \
           AND attempt = $2 AND input_generation = $3 AND lease_token = $4 RETURNING *",
    )
    .bind(&identity.job_id)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    let Some(job) = row else { return false };
    if let Some(image_id) = job.image_id {
        state
            .sse
            .emit_event_for_image(
                image_id,
                "job_update",
                &serde_json::to_string(&job).unwrap_or_default(),
            )
            .await;
    }
    true
}

/// The pages a delete is about to remove, for [`drop_unfinished_page_jobs`].
pub enum DeletedPages {
    Page(Uuid),
    Chapter(Uuid),
    Series(Uuid),
}

/// Deletes the unfinished jobs of pages that are about to be deleted, inside the caller's
/// transaction. `jobs.page_id` has no foreign key, so a delete used to leave them behind: a page
/// uploaded by accident and deleted at once kept its panel-detection job PENDING, the worker found
/// no image and aborted, and the job was sent again on every queue resume. With the row gone the
/// dispatcher drops its queued payload, and a worker still running one is refused (409) on its
/// next status report and stops. Finished jobs stay as history.
pub async fn drop_unfinished_page_jobs(
    conn: &mut sqlx::PgConnection,
    pages: DeletedPages,
) -> Result<u64, sqlx::Error> {
    let (sql, id) = match pages {
        DeletedPages::Page(id) => (
            "DELETE FROM jobs WHERE page_id = $1 AND status NOT IN ('COMPLETED', 'NEEDS_REVIEW')",
            id,
        ),
        DeletedPages::Chapter(id) => (
            "DELETE FROM jobs WHERE status NOT IN ('COMPLETED', 'NEEDS_REVIEW') \
             AND page_id IN (SELECT id FROM pages WHERE chapter_id = $1)",
            id,
        ),
        DeletedPages::Series(id) => (
            "DELETE FROM jobs WHERE status NOT IN ('COMPLETED', 'NEEDS_REVIEW') \
             AND page_id IN (SELECT p.id FROM pages p JOIN chapters c ON c.id = p.chapter_id \
             WHERE c.series_id = $1)",
            id,
        ),
    };
    let result = sqlx::query(sql).bind(id).execute(conn).await?;
    Ok(result.rows_affected())
}

/// Rewrites the `attempt` field of a stored payload; returns the original on failure.
pub fn update_payload_attempt(payload: &str, attempt: i32) -> String {
    match serde_json::from_str::<Value>(payload) {
        Ok(mut value) => {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("attempt".into(), json!(attempt));
            }
            value.to_string()
        }
        Err(err) => {
            tracing::error!("Failed to update payload attempt: {err}");
            payload.to_string()
        }
    }
}

/// Re-arm a durable job with a fresh authority token. Redis may still contain the previous
/// payload; dispatcher/start CAS rejects it before a worker can begin that stale attempt.
pub fn update_payload_attempt_and_lease(payload: &str, attempt: i32, lease_token: &str) -> String {
    match serde_json::from_str::<Value>(payload) {
        Ok(Value::Object(mut obj)) => {
            obj.insert("attempt".into(), json!(attempt));
            obj.insert("leaseToken".into(), json!(lease_token));
            Value::Object(obj).to_string()
        }
        _ => update_payload_attempt(payload, attempt),
    }
}

/// A job's global-only switches (the reasoning efforts, vision crops, refusal fields) as Settings
/// has them now. Queued jobs keep the values they were queued with, so a Settings edit never
/// changes a job in flight; a person's Retry is a new run, and runs with today's values. Without
/// this, a QA that failed at "high" effort failed again on Retry after Settings went back to the
/// model default (2026-12-15). Only keys the payload already carries are touched, and models,
/// providers and fallback lists (resolved per chapter and series) stay as they were.
pub fn refresh_global_switches(
    payload: &str,
    settings: &crate::settings::GlobalSettings,
) -> String {
    let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(payload) else {
        return payload.to_owned();
    };
    let current = [
        ("tlReasoningEffort", json!(settings.tl_reasoning_effort)),
        ("qaReasoningEffort", json!(settings.qa_reasoning_effort)),
        ("qaVisionCrops", json!(settings.qa_vision_crops)),
        ("qaSkipUncroppable", json!(settings.qa_skip_uncroppable)),
        ("refusalFields", json!(settings.refusal_fields)),
    ];
    for (key, value) in current {
        if let Some(slot) = obj.get_mut(key) {
            *slot = value;
        }
    }
    Value::Object(obj).to_string()
}

fn has_usable_model(state: &AppState, provider: &str, model: &str, task: &str) -> bool {
    let trimmed = model.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("N/A")
        || trimmed == "inherit"
        || trimmed == "default"
        || trimmed.contains("[ORPHANED]")
    {
        return false;
    }
    // An empty cache is permissive (pre-publish deployments still work).
    state
        .providers
        .is_valid_provider_model(provider, trimmed, task)
}

// ---------------------------------------------------------------------------
// Redo triggers
// ---------------------------------------------------------------------------

/// POST /api/ocr-regions/{id}/redo backend: enqueue region-redo-{ocr|tl} with high priority.
/// How a region translation redo should be asked, beyond "do it again".
///
/// Carried as payload keys on the existing `region-redo-tl` job rather than as a new job type: a
/// new type would have to be added to roughly nine registries across both repos, and
/// `region_callback` infers the job kind from the payload anyway. These cost none of that.
///
/// Both default to false, which is the behaviour every existing caller had.
#[derive(Clone, Copy, Debug, Default)]
pub struct RedoOptions {
    /// Send the instruction and the region's own source text, and nothing else -- no page
    /// manifest, no series metadata, no sibling lines. The cheapest test of whether the breadth
    /// of the prompt is what a model is objecting to.
    pub bare_context: bool,
    /// Start one rung down the ladder, on the same provider. For a region the pinned model has
    /// already refused, asking it again is the one thing guaranteed not to help.
    pub start_at_fallback: bool,
}

/// Enqueues the redo and answers with the persisted job's ID (the redo receipt), or an error when
/// no job row was written.
pub async fn trigger_redo(
    state: &AppState,
    region_id: Uuid,
    redo_type: &str,
    options: RedoOptions,
) -> Result<String, String> {
    let region: OcrRegion = sqlx::query_as("SELECT * FROM ocr_regions WHERE id = $1")
        .bind(region_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Region not found: {region_id}"))?;

    let page: Option<Page> = sqlx::query_as("SELECT * FROM pages WHERE id = $1")
        .bind(region.page_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    let image_id = page.as_ref().map(|p| p.image_id);
    let page_id = page.as_ref().map(|p| p.id);
    // Region without a page cannot be attributed; Java NPE'd into a 500 here.
    let Some(image_id) = image_id else {
        return Err(format!("Region {region_id} has no page — cannot redo"));
    };

    let job_type = if redo_type.eq_ignore_ascii_case("ocr") {
        "region-redo-ocr"
    } else {
        "region-redo-tl"
    };

    let region_str = region_id.to_string();
    let redo = redo_type.to_string();
    enqueue_job_returning_id(
        state,
        job_type,
        image_id,
        page_id,
        None,
        "high",
        move |job| {
            job.insert("regionId".into(), json!(region_str));
            job.insert("redoType".into(), json!(redo));
            // Always written, so the worker reads an explicit value rather than inferring a
            // default from a missing key.
            job.insert("bareContext".into(), json!(options.bare_context));
            job.insert("startAtFallback".into(), json!(options.start_at_fallback));
        },
        None,
    )
    .await
    .ok_or_else(|| format!("Could not enqueue {job_type} for region {region_id}"))
}

/// Which redo kinds replace a page's *source* geometry rather than only its scene.
///
/// A whole-page OCR redo purges and re-derives every `ocr_regions` row, which is exactly the
/// geometry cleanup and translation were computed from. Nothing else here does: a translation
/// redo reuses the boxes, panel detection writes `panels` rather than regions, and a region redo
/// rewrites one region's *text* (see `region_callback`, which never touches a bbox). Advancing
/// the generation for a region redo would also be actively wrong — several run concurrently on
/// one image by design, so each would fence out the others' in-flight jobs.
fn supersedes_page_inputs(job_type: &str) -> bool {
    job_type == "ocr"
}

fn reason_key_for(job_type: &str, image_id: Uuid) -> Option<(String, &'static str)> {
    match job_type {
        "ocr" => Some((format!("image:ocr:reason:{image_id}"), "manual-re-ocr")),
        "translation" => Some((
            format!("image:translation:reason:{image_id}"),
            "manual-re-translate",
        )),
        _ => None,
    }
}

async fn clear_trace_and_set_reason(state: &AppState, image_id: Uuid, job_type: &str) {
    if let Some(redis) = &state.redis {
        if let Some((key, reason)) = reason_key_for(job_type, image_id) {
            let _ = redis.set_ex(&key, reason, REDO_REASON_TTL_SECS).await;
        }
        let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
    }
}

/// Page-scoped redo: same as image redo but keeps the page context pinned.
pub async fn trigger_page_redo(
    state: &AppState,
    page_id: Uuid,
    job_type: &str,
    chapter_id: Option<Uuid>,
) -> Result<(), String> {
    let page: Page = sqlx::query_as("SELECT * FROM pages WHERE id = $1")
        .bind(page_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Page not found: {page_id}"))?;

    clear_trace_and_set_reason(state, page.image_id, job_type).await;
    // An OCR redo replaces the page's source geometry; a translation/render redo does not.
    // Bumping before the enqueue is what puts the new generation into the job's own payload.
    if supersedes_page_inputs(job_type) {
        let _ = crate::page_freshness::advance_page_input_generation_pool(&state.pool, page.id)
            .await
            .inspect_err(|err| {
                tracing::error!("Could not advance input generation for page {page_id}: {err}")
            });
    }

    let effective_chapter = chapter_id.or(Some(page.chapter_id));
    enqueue_job_directly(
        state,
        job_type,
        page.image_id,
        Some(page_id),
        effective_chapter,
        "normal",
        |_| {},
    )
    .await;
    Ok(())
}

/// Image-scoped redo (no page pinning).
pub async fn trigger_image_redo(
    state: &AppState,
    image_id: Uuid,
    job_type: &str,
    chapter_id: Option<Uuid>,
) {
    clear_trace_and_set_reason(state, image_id, job_type).await;
    if supersedes_page_inputs(job_type)
        && let Err(err) = sqlx::query(
            "UPDATE pages SET input_generation = input_generation + 1 WHERE image_id = $1",
        )
        .bind(image_id)
        .execute(&state.pool)
        .await
    {
        tracing::error!("Could not advance input generation for image {image_id}: {err}");
    }
    enqueue_job_directly(
        state,
        job_type,
        image_id,
        None,
        chapter_id,
        "normal",
        |_| {},
    )
    .await;
}

// ---------------------------------------------------------------------------
// Callback handlers
// ---------------------------------------------------------------------------

pub async fn handle_panel_callback(state: &AppState, dto: &Value) -> Result<(), String> {
    let image_id = extract_uuid(dto, "imageId").ok_or("imageId missing")?;
    tracing::info!(
        "Received panel callback for image: {} with {} panels",
        image_id,
        dto.get("panels")
            .and_then(|p| p.as_array())
            .map(Vec::len)
            .unwrap_or(0)
    );

    let job_id = dto.get("jobId").and_then(|v| v.as_str());
    if !claim_callback(state, job_id, image_id, "panel-detection").await {
        return Ok(());
    }

    sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = $1")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {image_id}"))?;

    let page = resolve_page_for_callback(&state.pool, image_id, extract_uuid(dto, "pageId")).await;

    let existing_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM panels WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0);

    if existing_count == 0 {
        if let Some(panels) = dto.get("panels").and_then(|p| p.as_array()) {
            for p in panels {
                sqlx::query(
                    "INSERT INTO panels (id, bbox_x, bbox_y, bbox_w, bbox_h, grid_row, grid_col, reading_order, image_id) \
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                )
                .bind(Uuid::new_v4())
                .bind(p.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
                .bind(p.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
                .bind(p.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
                .bind(p.get("height").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
                .bind(p.get("gridRow").and_then(|v| v.as_i64()).map(|v| v as i32))
                .bind(p.get("gridCol").and_then(|v| v.as_i64()).map(|v| v as i32))
                .bind(p.get("readingOrder").and_then(|v| v.as_i64()).unwrap_or(0) as i32)
                .bind(image_id)
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
            }
        }
    } else {
        tracing::info!(
            "Image {image_id} already has {existing_count} panels — reusing them instead of re-detecting"
        );
    }

    enqueue_job_directly(
        state,
        "ocr",
        image_id,
        page.map(|p| p.id),
        None,
        "normal",
        |_| {},
    )
    .await;
    Ok(())
}

/// Deletes every OCR region on the page, and what only makes sense with it, but keeps every layer.
///
/// Layers are the user's history: a layer that drew the superseded regions is hidden, and its
/// elements keep their text, geometry and edit history with the region link cut. They are then
/// region-less, like manual text, so turning an old layer back on shows exactly what it said. See
/// the note at the call site in `handle_ocr_callback`.
async fn purge_page_regions(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE layers SET visible = FALSE WHERE page_id = $1 AND id IN ( \
             SELECT le.layer_id FROM layer_elements le \
             JOIN ocr_regions r ON r.id = le.region_id WHERE r.page_id = $1)",
    )
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE layer_elements SET region_id = NULL \
         WHERE region_id IN (SELECT id FROM ocr_regions WHERE page_id = $1)",
    )
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM conversation_regions WHERE region_id IN (SELECT id FROM ocr_regions WHERE page_id = $1)",
    )
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM translation_regions WHERE region_id IN (SELECT id FROM ocr_regions WHERE page_id = $1)",
    )
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("DELETE FROM ocr_regions WHERE page_id = $1")
        .bind(page_id)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "DELETE FROM conversations WHERE page_id = $1 \
         AND NOT EXISTS (SELECT 1 FROM conversation_regions cr WHERE cr.conversation_id = conversations.id)",
    )
    .bind(page_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn handle_ocr_callback(state: &AppState, dto: &Value) -> Result<(), String> {
    let image_id = extract_uuid(dto, "imageId").ok_or("imageId missing")?;
    tracing::info!(
        "Received OCR callback for image: {} with {} regions",
        image_id,
        dto.get("regions")
            .and_then(|r| r.as_array())
            .map(Vec::len)
            .unwrap_or(0)
    );

    let job_id = dto.get("jobId").and_then(|v| v.as_str());
    if !claim_callback(state, job_id, image_id, "ocr").await {
        return Ok(());
    }

    sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = $1")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {image_id}"))?;

    let regions_empty = dto
        .get("regions")
        .and_then(|r| r.as_array())
        .map(Vec::is_empty)
        .unwrap_or(true);
    if regions_empty {
        tracing::info!("OCR found 0 regions for image {image_id} — skipping downstream pipeline");
        if let Some(mut job) = resolve_callback_job(&state.pool, job_id, image_id, "ocr").await {
            sqlx::query("UPDATE jobs SET status='COMPLETED', updated_at=now() WHERE id=$1")
                .bind(&job.id)
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
            job.status = "COMPLETED".into();
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(&job).unwrap_or_default(),
                )
                .await;
        }
        return Ok(());
    }

    let page = resolve_page_for_callback(&state.pool, image_id, extract_uuid(dto, "pageId")).await;
    // AUDIT-P9: page deleted mid-pipeline ⇒ fail the job with a reason instead of
    // letting NOT NULL constraints roll the whole result back.
    let Some(page) = page else {
        tracing::warn!(
            "OCR callback for image {image_id} has no page (deleted mid-pipeline?) — failing the job"
        );
        fail_job(
            state,
            job_id,
            image_id,
            "ocr",
            "Page no longer exists — it was deleted while OCR was running",
        )
        .await;
        return Ok(());
    };

    // Hide old OCR layers, compute next z-order.
    let layers: Vec<Layer> = sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
        .bind(page.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?;
    let mut max_z = 0;
    for layer in &layers {
        if layer.z_order > max_z {
            max_z = layer.z_order;
        }
        if layer.layer_type.eq_ignore_ascii_case("ocr") {
            // Keep existing layers for multi-pass history, but hide old OCR ones.
            sqlx::query("UPDATE layers SET visible = FALSE WHERE id = $1")
                .bind(layer.id)
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    let next_z = max_z + 1;

    let panels: Vec<Panel> = sqlx::query_as("SELECT * FROM panels WHERE image_id = $1")
        .bind(image_id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?;

    let regions = dto
        .get("regions")
        .and_then(|r| r.as_array())
        .cloned()
        .unwrap_or_default();
    let mut saved_region_ids: Vec<Uuid> = Vec::with_capacity(regions.len());

    // One transaction around the whole result application (Java @Transactional).
    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;

    // A fresh OCR pass replaces the page's regions. The Java port kept every pass's rows and only
    // hid the old OCR *layer*, but `ocr_regions` has no pass column: every consumer selects
    // `WHERE page_id = $1`, so each rerun doubled what translation was charged for and what the
    // scene drew. sample61 in the 2026-09-17 evidence had 214 rows for 63 distinct boxes and cost
    // US$0.25 for one page. Conversation links and translation rows that hang off the superseded
    // regions go with them. The layers that drew those regions do not: they are hidden
    // and kept as history with their text, because a redo never deletes a user's layers. Tracker R1.
    purge_page_regions(&mut tx, page.id)
        .await
        .map_err(|e| format!("could not replace regions for page {}: {e}", page.id))?;
    // These rows ARE the source geometry every later stage is fenced against. Advancing the
    // generation in the same transaction is what makes an in-flight cleanup or translation from
    // the previous pass unable to claim its callback afterwards.
    crate::page_freshness::advance_page_input_generation(&mut tx, page.id)
        .await
        .map_err(|e| {
            format!(
                "could not advance input generation for page {}: {e}",
                page.id
            )
        })?;
    for r in &regions {
        let rx = r.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let ry = r.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let rw = r.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let rh = r.get("height").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let matching = find_matching_panel(rx, ry, rw, rh, &panels);
        let confidence = r.get("confidence").and_then(|v| v.as_f64());
        let region_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO ocr_regions (id, text, detected_language, confidence, ocr_score, rotation, \
             bbox_x, bbox_y, bbox_w, bbox_h, panel_reading_order, bubble_reading_order, background_color, \
             bubble_x, bubble_y, bubble_w, bubble_h, bubble_id, detection_confidence, mask_polygon, ownership_provenance, \
             safe_text_x, safe_text_y, safe_text_w, safe_text_h, page_id, panel_id, \
             cleanup_mask_asset_id, cleanup_mask_sha256, cleanup_mask_byte_length, \
             cleanup_patch_asset_id, cleanup_patch_sha256, cleanup_patch_byte_length, \
             cleanup_bounds, cleanup_generator_sha256, cleanup_diagnostics, \
             text_area_x, text_area_y, text_area_w, text_area_h) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,\
             $28,$29,$30,$31,$32,$33,$34,$35,$36,$37,$38,$39,$40)",
        )
        .bind(region_id)
        .bind(r.get("text").and_then(|v| v.as_str()))
        .bind(r.get("detectedLanguage").and_then(|v| v.as_str()).unwrap_or(""))
        .bind(confidence)
        .bind(confidence) // ocr_score mirrors confidence
        .bind(r.get("rotation").and_then(|v| v.as_f64()).or(Some(0.0)))
        .bind(rx)
        .bind(ry)
        .bind(rw)
        .bind(rh)
        .bind(matching.map(|p| p.reading_order))
        .bind(r.get("bubbleReadingOrder").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("backgroundColor").and_then(|v| v.as_str()))
        .bind(r.get("bubbleX").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("bubbleY").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("bubbleWidth").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("bubbleHeight").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("bubbleId").and_then(|v| v.as_str()))
        .bind(r.get("detectionConfidence").and_then(|v| v.as_f64()))
        .bind(mask_polygon_value(r.get("maskPolygon")))
        .bind(r.get("ownershipProvenance").cloned())
        .bind(r.get("safeTextX").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("safeTextY").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("safeTextW").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(r.get("safeTextH").and_then(|v| v.as_i64()).map(|v| v as i32))
        .bind(page.id)
        .bind(matching.map(|p| p.id))
        .bind(r.get("cleanupMaskAssetId").and_then(|v| v.as_str()))
        .bind(r.get("cleanupMaskSha256").and_then(|v| v.as_str()))
        .bind(r.get("cleanupMaskByteLength").and_then(|v| v.as_i64()))
        .bind(r.get("cleanupPatchAssetId").and_then(|v| v.as_str()))
        .bind(r.get("cleanupPatchSha256").and_then(|v| v.as_str()))
        .bind(r.get("cleanupPatchByteLength").and_then(|v| v.as_i64()))
        .bind(r.get("cleanupBounds").cloned())
        .bind(r.get("cleanupGeneratorSha256").and_then(|v| v.as_str()))
        .bind(r.get("cleanupDiagnostics").cloned())
        // E2: the box along a turned region's text (absent for a level region).
        .bind(r.get("textAreaX").and_then(|v| v.as_f64()))
        .bind(r.get("textAreaY").and_then(|v| v.as_f64()))
        .bind(r.get("textAreaW").and_then(|v| v.as_f64()))
        .bind(r.get("textAreaH").and_then(|v| v.as_f64()))
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        saved_region_ids.push(region_id);
    }

    // Default OCR overlay layer + one element per saved region.
    let mut metadata = serde_json::Map::new();
    metadata.insert("provider".into(), json!("OCR Worker"));
    metadata.insert(
        "model".into(),
        json!(
            dto.get("modelIdentifier")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        ),
    );
    metadata.insert("time".into(), json!(chrono::Utc::now().to_rfc3339()));
    metadata.insert(
        "confidence".into(),
        json!(
            dto.get("confidence")
                .and_then(|v| v.as_f64())
                .unwrap_or(1.0)
        ),
    );

    let mut ocr_reason: Option<String> = None;
    if let Some(redis) = &state.redis {
        ocr_reason = redis
            .get(&format!("image:ocr:reason:{image_id}"))
            .await
            .ok()
            .flatten();
        if ocr_reason.is_some() {
            let _ = redis.delete(&format!("image:ocr:reason:{image_id}")).await;
        }
    }
    metadata.insert(
        "layer_name".into(),
        json!(match &ocr_reason {
            Some(reason) => format!("OCR ({reason})"),
            None => "OCR".to_string(),
        }),
    );

    if let Some(cost) = dto.get("cost").filter(|c| !c.is_null()) {
        metadata.insert("cost".into(), cost.clone());
        save_job_costs(
            state,
            image_id,
            dto.get("jobId").and_then(Value::as_str),
            cost,
        )
        .await;
    }

    metadata.insert("layer_order".into(), json!(next_z));
    metadata.insert(
        "last_modified".into(),
        json!(chrono::Utc::now().to_rfc3339()),
    );

    // Created hidden (user, 2026-09-28): a visible OCR layer paints the recognised Japanese over the
    // cleaned page in the editor. The editor's region tools follow the newest OCR layer whatever
    // its visibility, so the eye only decides whether its text is painted.
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'ocr',FALSE,$2,$3,$4,now())",
    )
    .bind(layer_id)
    .bind(next_z)
    .bind(Value::Object(metadata.clone()))
    .bind(page.id)
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    for region_id in &saved_region_ids {
        let region: Option<OcrRegion> = sqlx::query_as("SELECT * FROM ocr_regions WHERE id = $1")
            .bind(region_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        let Some(region) = region else { continue };
        let (x, y, w, h, rotation) = source_text_box(&region);
        sqlx::query(
            "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, rotation, visible, word_wrap, layer_id, region_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,TRUE,TRUE,$8,$9)",
        )
        .bind(Uuid::new_v4())
        .bind(&region.text)
        .bind(x)
        .bind(y)
        .bind(w)
        .bind(h)
        .bind(rotation)
        .bind(layer_id)
        .bind(region.id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    enqueue_job_directly(
        state,
        "layout",
        image_id,
        Some(page.id),
        None,
        "normal",
        |_| {},
    )
    .await;
    Ok(())
}

/// The worker sends maskPolygon as a JSON string; store it as jsonb structure
/// either way (shared normalization lives in models).
fn mask_polygon_value(raw: Option<&Value>) -> Option<Value> {
    crate::models::normalize_mask_polygon(raw?.clone())
}

pub fn find_matching_panel(rx: i32, ry: i32, rw: i32, rh: i32, panels: &[Panel]) -> Option<&Panel> {
    let mut best: Option<(&Panel, f64)> = None;
    for p in panels {
        let overlap_x = (rx + rw)
            .min(p.bbox_x + p.bbox_w)
            .saturating_sub(rx.max(p.bbox_x))
            .max(0);
        let overlap_y = (ry + rh)
            .min(p.bbox_y + p.bbox_h)
            .saturating_sub(ry.max(p.bbox_y))
            .max(0);
        let area = (overlap_x * overlap_y) as f64;
        if area > best.map(|(_, a)| a).unwrap_or(0.0) {
            best = Some((p, area));
        }
    }
    best.map(|(p, _)| p)
}

/// Layout callback: region types, conversations, reader-mode short-circuit.
/// One immutable `cleanupRegions` entry: the geometry the worker must process, the policy that
/// applies to it, and a digest binding both to the page generation they came from.
///
/// SFX are never typeset, so their source lettering must stay on the page — the cleanup stage is
/// told to leave them alone rather than being left to infer it.
pub fn cleanup_region_entry(input_generation: i32, region: &OcrRegion) -> Value {
    let action = if region
        .region_type
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("sfx"))
    {
        "exclude"
    } else {
        "replace"
    };
    cleanup_region_entry_with(input_generation, region, action)
}

/// [`cleanup_region_entry`] with the policy action given rather than derived from the region type.
pub fn cleanup_region_entry_with(input_generation: i32, region: &OcrRegion, action: &str) -> Value {
    let digest_input = format!(
        "{input_generation}:{}:{}:{}:{}:{}:{action}",
        region.id, region.bbox_x, region.bbox_y, region.bbox_w, region.bbox_h
    );
    let mut entry = json!({
        "regionId": region.id,
        "x": region.bbox_x,
        "y": region.bbox_y,
        "width": region.bbox_w,
        "height": region.bbox_h,
        "policyAction": action,
        "ocrText": region.text,
        "inputDigest": hex::encode(Sha256::digest(digest_input.as_bytes())),
    });
    // OCR asks for a redraw on a balloon whose lettering touches the border: a flat fill would
    // leave a gap in it. Every other region's entry stays as it was.
    let asks_for_redraw = region
        .ownership_provenance
        .as_ref()
        .and_then(|provenance| provenance.get("cleanupMode"))
        .and_then(Value::as_str)
        == Some("aot");
    if asks_for_redraw {
        entry["cleanupMode"] = json!("aot");
    }
    entry
}

/// Queue one cleanup job for `regions` of a page. `replace` forces the `replace` action, which an
/// SFX region otherwise does not get; `follow_up` says what the callback does once the patches land
/// (`apply_cleanup_callback`).
pub async fn queue_region_cleanup_job(
    state: &AppState,
    page_id: Uuid,
    regions: &[OcrRegion],
    replace: bool,
    follow_up: Value,
) -> Result<(), String> {
    let (image_id, storage_path, hash, input_generation): (Uuid, String, Option<String>, i32) =
        sqlx::query_as(
            "SELECT i.id, i.storage_path, i.hash, p.input_generation FROM pages p \
             JOIN images i ON i.id = p.image_id WHERE p.id = $1",
        )
        .bind(page_id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| e.to_string())?;
    // A queued job's link: it may wait behind a chapter backlog for longer than ten minutes.
    let image_url = state
        .storage
        .presigned_job_url(&storage_path)
        .await
        .map_err(|err| format!("could not presign source for cleanup: {err}"))?;
    let entries: Vec<Value> = regions
        .iter()
        .map(|region| {
            if replace {
                cleanup_region_entry_with(input_generation, region, "replace")
            } else {
                cleanup_region_entry(input_generation, region)
            }
        })
        .collect();
    let digest = hex::encode(Sha256::digest(
        serde_json::to_string(&entries)
            .unwrap_or_default()
            .as_bytes(),
    ));
    enqueue_job_directly(
        state,
        "cleanup",
        image_id,
        Some(page_id),
        None,
        "high",
        move |job| {
            job.insert("imageUrl".into(), json!(image_url));
            job.insert("sourceSha256".into(), json!(hash.unwrap_or_default()));
            job.insert("cleanupRegions".into(), Value::Array(entries));
            job.insert("cleanupInputDigest".into(), json!(digest));
            job.insert("followUp".into(), follow_up);
        },
    )
    .await;
    Ok(())
}

/// The `followUp.type` of a cleanup queued by [`queue_late_patches`].
pub const LATE_PATCH_FOLLOW_UP: &str = "late-patch";

/// Give a patch to every region QA kept on the page that has none.
///
/// Sound effects are left out of the pipeline's cleanup (they are meant to stay as drawn), and a
/// region can reach QA without a patch in other ways. When QA nevertheless keeps one -- its English
/// is shown -- the page drew that English on a flat plate, the white box. This queues one cleanup
/// for those regions, with the `replace` action. When it lands, the page re-renders as a final pass,
/// which never queues QA, so the two cannot loop. Each region gets this once: a region already
/// named by an earlier late-patch job is not tried again, whatever that job's outcome. A region in
/// `cleanup_review` (cleanup found no lettering) is shown over its source by design and is skipped.
pub async fn queue_late_patches(state: &AppState, page_id: Option<Uuid>) {
    let Some(page_id) = page_id else { return };
    let regions: Vec<OcrRegion> = match sqlx::query_as(
        "SELECT r.* FROM ocr_regions r WHERE r.page_id = $1 \
           AND r.cleanup_patch_asset_id IS NULL \
           AND COALESCE(r.qa_status, '') NOT IN ('rejected', 'reject_sfx', 'cleanup_review') \
           AND NOT COALESCE(r.translation_failed, FALSE) \
           AND EXISTS (SELECT 1 FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
                       WHERE e.region_id = r.id AND l.visible AND e.visible \
                         AND LOWER(l.type) IN ('translation', 'sfx') \
                         AND COALESCE(TRIM(e.text), '') <> '') \
           AND NOT EXISTS (SELECT 1 FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
                           WHERE e.region_id = r.id AND LOWER(l.type) = 'inpainting' \
                             AND e.cleanup_ref IS NOT NULL) \
           AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.page_id = r.page_id AND j.type = 'cleanup' \
                           AND (j.payload::jsonb) -> 'followUp' ->> 'type' = $2 \
                           AND (j.payload::jsonb) -> 'followUp' -> 'regionIds' ? r.id::text) \
         ORDER BY r.bbox_y, r.bbox_x",
    )
    .bind(page_id)
    .bind(LATE_PATCH_FOLLOW_UP)
    .fetch_all(&state.pool)
    .await
    {
        Ok(regions) => regions,
        Err(err) => {
            tracing::error!("Could not look for kept regions without a patch on {page_id}: {err}");
            return;
        }
    };
    if regions.is_empty() {
        return;
    }
    let ids: Vec<String> = regions.iter().map(|region| region.id.to_string()).collect();
    tracing::info!(
        "QA kept {} region(s) on page {page_id} with no cleanup patch; queuing one cleanup for them",
        ids.len()
    );
    if let Err(err) = queue_region_cleanup_job(
        state,
        page_id,
        &regions,
        true,
        json!({ "type": LATE_PATCH_FOLLOW_UP, "regionIds": ids }),
    )
    .await
    {
        tracing::error!("Could not queue cleanup for kept regions on {page_id}: {err}");
    }
}

/// Whether this page's series translates into its own source language, in which case the pipeline
/// stops after layout. Resolved from the page's chapter/series, exactly as the post-commit block
/// used to, but early enough that nothing downstream gets persisted for a page that is done.
async fn reader_mode_for_page(state: &AppState, page_id: Option<Uuid>, image_id: Uuid) -> bool {
    let Some(page) = resolve_page_for_callback(&state.pool, image_id, page_id).await else {
        return false;
    };
    let Some(chapter): Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
        .bind(page.chapter_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
    else {
        return false;
    };
    let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
        .bind(chapter.series_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    series.is_some_and(|s| {
        s.source_language
            .as_deref()
            .zip(s.target_language.as_deref())
            .is_some_and(|(src, tgt)| src.trim().eq_ignore_ascii_case(tgt.trim()))
    })
}

pub async fn handle_layout_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
    payload: &Value,
) -> Result<(), String> {
    let image = sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = $1")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {image_id}"))?;

    // Reader mode is decided BEFORE the transaction because it decides whether a cleanup job is
    // persisted at all. Deciding it after the commit (as this function used to) left a committed
    // PENDING cleanup row on a page the pipeline had just stopped, which `requeue_orphaned_
    // pending_jobs` then pushed onto the queue two minutes later — a full CTD pass nobody asked
    // for, on a page that needs no translation.
    let reader_mode = reader_mode_for_page(state, callback_page_id, image_id).await;

    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
    let parent: Job = sqlx::query_as("SELECT * FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(job_id.ok_or("layout callback missing jobId")?)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    if !claim_callback_tx(&mut tx, job_id, image_id, "layout")
        .await
        .map_err(|e| e.to_string())?
        .is_claimed()
    {
        tx.rollback().await.map_err(|e| e.to_string())?;
        return Ok(());
    }

    if let Some(region_types) = payload.get("regionTypes").and_then(|v| v.as_array()) {
        for rt in region_types {
            let Some(region_id) = rt
                .get("regionId")
                .and_then(|v| v.as_str())
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let region_type = rt
                .get("regionType")
                .and_then(|v| v.as_str())
                .unwrap_or("speech");
            let _ = sqlx::query("UPDATE ocr_regions SET region_type = $2 WHERE id = $1")
                .bind(region_id)
                .bind(region_type)
                .execute(&mut *tx)
                .await;
        }
    }

    let callback_page = resolve_page_for_callback(&state.pool, image_id, callback_page_id).await;

    if let Some(conversations) = payload.get("conversations").and_then(|v| v.as_array()) {
        for conv_data in conversations {
            let scene_type = conv_data
                .get("sceneType")
                .and_then(|v| v.as_str())
                .unwrap_or("dialogue")
                .to_string();
            let conv_id = Uuid::new_v4();
            let Some(page) = &callback_page else { continue };
            if sqlx::query("INSERT INTO conversations (id, scene_type, page_id) VALUES ($1,$2,$3)")
                .bind(conv_id)
                .bind(&scene_type)
                .bind(page.id)
                .execute(&mut *tx)
                .await
                .is_err()
            {
                continue;
            }
            if let Some(region_ids) = conv_data.get("regionIds").and_then(|v| v.as_array()) {
                let mut position = 1;
                for rid in region_ids {
                    if let Some(region_id) = rid.as_str().and_then(|s| Uuid::parse_str(s).ok()) {
                        let pos = position;
                        position += 1;
                        let _ = sqlx::query(
                            "INSERT INTO conversation_regions (conversation_id, region_id, position) VALUES ($1,$2,$3)",
                        )
                        .bind(conv_id)
                        .bind(region_id)
                        .bind(pos)
                        .execute(&mut *tx)
                        .await;
                    }
                }
            }
        }
    }
    // Cleanup is persisted in the SAME commit as the classifications it is computed from. The
    // region list it carries is immutable for the life of the attempt: a later OCR pass or
    // geometry redo advances `pages.input_generation`, and the fence in `claim_callback_tx` then
    // refuses this attempt's callback rather than letting it write patches for boxes that no
    // longer exist.
    let cleanup_dispatch = match (&callback_page, reader_mode) {
        (Some(page), false) => {
            let regions: Vec<OcrRegion> =
                sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1 ORDER BY id")
                    .bind(page.id)
                    .fetch_all(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
            let source_sha = image.hash.clone().unwrap_or_default();
            let image_url = state
                .storage
                .presigned_job_url(&image.storage_path)
                .await
                .map_err(|err| format!("could not presign source for cleanup: {err}"))?;
            let cleanup_regions = regions
                .iter()
                .map(|region| cleanup_region_entry(page.input_generation, region))
                .collect::<Vec<_>>();
            let cleanup_input_digest = hex::encode(Sha256::digest(
                serde_json::to_string(&cleanup_regions)
                    .unwrap_or_default()
                    .as_bytes(),
            ));
            Some(
                persist_next_job_tx(&mut tx, &parent, "cleanup", image_id, page, move |job| {
                    job.insert("imageUrl".into(), json!(image_url));
                    job.insert("sourceSha256".into(), json!(source_sha));
                    job.insert("cleanupRegions".into(), Value::Array(cleanup_regions));
                    job.insert("cleanupInputDigest".into(), json!(cleanup_input_digest));
                })
                .await
                .map_err(|e| e.to_string())?,
            )
        }
        _ => None,
    };
    tx.commit().await.map_err(|e| e.to_string())?;

    // Reader mode: source==target ends the pipeline here; complete the layout job.
    if reader_mode {
        tracing::info!(
            "Reader mode detected for image {image_id}. Skipping cleanup, translation, render and QA."
        );
        if let Some(mut layout_job) =
            resolve_callback_job(&state.pool, job_id, image_id, "layout").await
        {
            sqlx::query("UPDATE jobs SET status='COMPLETED', updated_at=now() WHERE id=$1")
                .bind(&layout_job.id)
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
            layout_job.status = "COMPLETED".into();
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(&layout_job).unwrap_or_default(),
                )
                .await;
        }
        return Ok(());
    }

    if let Some((cleanup_id, cleanup_payload)) = cleanup_dispatch {
        push_persisted_job_if_queue_running(state, &cleanup_id, "cleanup", &cleanup_payload).await;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Cost recording
// ---------------------------------------------------------------------------

/// One `job_costs` row from one worker cost entry.
///
/// `call_id` is the worker's immutable ID for the outbound call (refusal plan §6). With it, the
/// row is unique per issued job (`origin_job_id`, which keeps the job's ID after the job row is
/// cleared) and call, so an on-time breakdown and a late-usage report of the same call record it
/// once. Without it (older workers, local calls) nothing is deduplicated: two calls that merely
/// lack provider generation IDs are never merged.
const INSERT_JOB_COST: &str = "INSERT INTO job_costs (id, image_id, job_id, provider, model, prompt_tokens, \
     completion_tokens, estimated_cost, generation_id, upstream_provider, cached_tokens, cost_source, \
     stage, duration_ms, created_at, call_id, origin_job_id, late) \
     VALUES ($1,$2,(SELECT id FROM jobs WHERE id = $3),$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,now(),$15,$3,$16) \
     ON CONFLICT (origin_job_id, call_id) WHERE call_id IS NOT NULL DO NOTHING";

/// Binds [`INSERT_JOB_COST`] for one cost entry.
///
/// The job ID is resolved through a subquery rather than bound directly: the row carries a
/// foreign key to jobs(id), and a callback can land after its job was cleared. Binding a stale id
/// would fail the whole insert and lose the cost outright; the subquery yields NULL instead, which
/// is exactly what the ON DELETE SET NULL rule would have left behind anyway.
fn job_cost_insert<'q>(
    image_id: Uuid,
    job_id: Option<&'q str>,
    entry: &'q serde_json::Map<String, Value>,
    late: bool,
) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
    let number = |key: &str| entry.get(key).and_then(|v| v.as_i64());
    let float = |key: &str| entry.get(key).and_then(|v| v.as_f64());
    let text = |key: &str| entry.get(key).and_then(|v| v.as_str());
    // The worker sends "" rather than omitting these, and an empty string is not a value —
    // storing it would make `WHERE generation_id IS NULL` miss the rows that have no id.
    let text_opt = |key: &str| text(key).map(str::trim).filter(|s| !s.is_empty());
    sqlx::query(INSERT_JOB_COST)
        .bind(Uuid::new_v4())
        .bind(image_id)
        .bind(job_id.filter(|s| !s.is_empty()))
        .bind(text("provider").map(str::to_owned))
        .bind(text("model").map(str::to_owned))
        .bind(number("prompt_tokens").map(|v| v as i32))
        .bind(number("completion_tokens").map(|v| v as i32))
        .bind(float("estimated_cost"))
        .bind(text_opt("generation_id").map(str::to_owned))
        .bind(text_opt("upstream_provider").map(str::to_owned))
        .bind(number("cached_tokens").map(|v| v as i32))
        .bind(text_opt("cost_source").map(str::to_owned))
        .bind(text_opt("stage").map(str::to_owned))
        .bind(number("duration_ms").map(|v| v as i32))
        .bind(
            text_opt("call_id")
                .filter(|id| id.len() <= MAX_CALL_ID_LEN)
                .map(str::to_owned),
        )
        .bind(late)
}

/// Longest call ID kept; a longer one is stored without its ID (and so is not deduplicated).
pub const MAX_CALL_ID_LEN: usize = 128;

/// The entries of a worker cost blob ({breakdown:[...]} or a bare {estimated_cost}).
fn cost_entries(cost_map: &Value) -> Vec<&serde_json::Map<String, Value>> {
    let Some(obj) = cost_map.as_object() else {
        return Vec::new();
    };
    let entries: Vec<&Value> = match obj.get("breakdown").and_then(|b| b.as_array()) {
        Some(list) => list.iter().collect(),
        None if obj.contains_key("estimated_cost") => vec![cost_map],
        None => Vec::new(),
    };
    entries.into_iter().filter_map(Value::as_object).collect()
}

/// Persists cost entries from a worker cost blob ({breakdown:[...]} or {estimated_cost}).
pub async fn save_job_costs(
    state: &AppState,
    image_id: Uuid,
    job_id: Option<&str>,
    cost_map: &Value,
) {
    for entry in cost_entries(cost_map) {
        if let Err(err) = job_cost_insert(image_id, job_id, entry, false)
            .execute(&state.pool)
            .await
        {
            tracing::error!("Error saving job costs for image {image_id}: {err}");
        }
    }
}

/// Persists worker cost entries on a callback's transaction so the callback result, claim, and
/// spend either commit together or all remain retryable.
pub async fn save_job_costs_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    image_id: Uuid,
    job_id: Option<&str>,
    cost_map: &Value,
) -> Result<(), sqlx::Error> {
    for entry in cost_entries(cost_map) {
        job_cost_insert(image_id, job_id, entry, false)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Refusal plan §6: records the usage of one call that finished after its deadline, as reported
/// by `POST /api/internal/jobs/{id}/late-usage`. Cost only: no job, verdict or layer state is
/// touched. Returns whether a row was written (false: this call was already recorded).
pub async fn save_late_usage(
    state: &AppState,
    image_id: Uuid,
    job_id: &str,
    entry: &serde_json::Map<String, Value>,
) -> Result<bool, sqlx::Error> {
    let done = job_cost_insert(image_id, Some(job_id), entry, true)
        .execute(&state.pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

// ---------------------------------------------------------------------------
// Text-box geometry (Java's TextBox/textBoxFor/freeTextBox)
// ---------------------------------------------------------------------------

const TEXT_BOX_PADDING: i32 = 20;
const MIN_TEXT_BOX: i32 = 24;
const FREE_TEXT_PADDING: i32 = 20;
const FREE_TEXT_COLUMN_ASPECT: f64 = 1.5;
const FREE_TEXT_MAX_WIDEN: f64 = 2.5;
/// Narrowest a free-floating box may be, as a fraction of page width. Below this a column cannot
/// hold an English word at a readable size, so widening earns the artwork it costs; above it,
/// widening only buys line length the column's own height already pays for.
const FREE_TEXT_MIN_WIDTH_FRACTION: f64 = 0.07;
/// F5: the share of the smaller box two text boxes may have in common before a wider box counts as
/// running into its neighbour.
const NEIGHBOUR_OVERLAP_LIMIT: f64 = 0.1;
/// F5: `layout.ts` keeps an outline up to 2 px narrower than the box's inner edge, on each side. A
/// grown box must keep it for certain, so it isn't given credit for the padding.
const OUTLINE_SLACK_PX: f64 = 2.0;
/// F5: today's box is counted as having its outline with the padding too, 4 px at most by default
/// (`textBoxPaddingMaxPx`). Saying yes wrongly only gives up a small widening; saying no wrongly
/// loses the outline and about 15 % of the size.
const INSET_OUTLINE_SLACK_PX: f64 = 6.0;
/// F5: how much more area makes up for the text setting about 15 % smaller without its outline.
const OUTLINE_WORTH_LEAVING: f64 = 1.4;

/// Where translated text is laid out, in original image pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextBox {
    pub x: f64,
    pub y: f64,
    pub w: i32,
    pub h: i32,
}

/// True when bubble* describes a container LARGER than the bbox (a real detected
/// bubble rather than the bbox echo the worker fills in for free-floating text).
pub fn has_detected_bubble(region: &OcrRegion) -> bool {
    match (region.bubble_w, region.bubble_h) {
        (Some(bw), Some(bh)) => {
            !(Some(bw) == region.bbox_w.into_option() && Some(bh) == region.bbox_h.into_option())
        }
        _ => false,
    }
}

/// How much of another region's balloon a glued balloon covers.
const GLUED_BALLOON_COVER: f64 = 0.8;
/// How close in size two regions' texts are when each fills a balloon of its own (smaller / larger).
const GLUED_BALLOON_TEXT_RATIO: f64 = 0.25;

type Rect = (f64, f64, f64, f64);

fn bubble_rect(region: &OcrRegion) -> Option<Rect> {
    Some((
        region.bubble_x? as f64,
        region.bubble_y? as f64,
        region.bubble_w? as f64,
        region.bubble_h? as f64,
    ))
}

fn text_rect(region: &OcrRegion) -> Rect {
    (
        region.bbox_x as f64,
        region.bbox_y as f64,
        region.bbox_w as f64,
        region.bbox_h as f64,
    )
}

fn overlap_area(a: Rect, b: Rect) -> f64 {
    let w = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
    let h = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
    w.max(0.0) * h.max(0.0)
}

/// True when the balloon detector gave `region` one box over two balloons: its box holds another
/// region's own, smaller balloon, and the two texts sit apart and are of a size, each filling a
/// balloon of its own. Laid out in that box, the text spreads across both balloons and runs into
/// the other region's (Free ch 2 p27, owner 2026-10-11).
///
/// A small piece of text inside a real balloon -- an SFX, a stray "1", a split-off interjection --
/// is not enough: about 79 balloon boxes on the F stack hold another region's text, nearly all of
/// them that kind, and only 2 are glued balloons.
pub fn glued_balloon(region: &OcrRegion, page_regions: &[OcrRegion]) -> bool {
    glued_to(region, page_regions).next().is_some()
}

/// The regions whose balloons `region`'s balloon box was glued over (see [`glued_balloon`]).
fn glued_to<'a>(
    region: &'a OcrRegion,
    page_regions: &'a [OcrRegion],
) -> impl Iterator<Item = &'a OcrRegion> + 'a {
    let own = bubble_rect(region).filter(|_| has_detected_bubble(region));
    let text = text_rect(region);
    page_regions.iter().filter(move |other| {
        let (Some(own), Some(inner)) = (
            own,
            bubble_rect(other).filter(|_| other.id != region.id && has_detected_bubble(other)),
        ) else {
            return false;
        };
        let other_text = text_rect(other);
        let (inner_area, own_area) = (inner.2 * inner.3, own.2 * own.3);
        let (a, b) = (text.2 * text.3, other_text.2 * other_text.3);
        inner_area > 0.0
            && own_area > inner_area
            && overlap_area(own, inner) >= GLUED_BALLOON_COVER * inner_area
            && overlap_area(text, other_text) == 0.0
            && a.min(b) >= GLUED_BALLOON_TEXT_RATIO * a.max(b)
    })
}

/// The region's balloon box cut halfway across the gap to the text of each region it is glued to,
/// either way round: a glued box is cut away from the balloon inside it, and that balloon's own
/// box, which can also reach past the gap (Free ch 5 p62's runs 260 px into the lower balloon),
/// is cut away from the glued region's text. `None` for a region glued to nothing.
fn cut_at_gaps(region: &OcrRegion, page_regions: &[OcrRegion]) -> Option<Rect> {
    let (x, y, w, h) = bubble_rect(region)?;
    let (mut left, mut top, mut right, mut bottom) = (x, y, x + w, y + h);
    let (tx, ty, tw, th) = text_rect(region);
    let glued_over_this = page_regions
        .iter()
        .filter(|other| glued_to(other, page_regions).any(|inner| inner.id == region.id));
    let mut cut = false;
    for other in glued_to(region, page_regions).chain(glued_over_this) {
        cut = true;
        let (ox, oy, ow, oh) = text_rect(other);
        // The texts don't overlap, so they sit apart along at least one axis: cut along the wider gap.
        let x_gap = (ox - (tx + tw)).max(tx - (ox + ow));
        let y_gap = (oy - (ty + th)).max(ty - (oy + oh));
        if y_gap >= x_gap {
            if oy + oh <= ty {
                top = top.max((oy + oh + ty) / 2.0);
            } else {
                bottom = bottom.min((ty + th + oy) / 2.0);
            }
        } else if ox + ow <= tx {
            left = left.max((ox + ow + tx) / 2.0);
        } else {
            right = right.min((tx + tw + ox) / 2.0);
        }
    }
    cut.then_some((left, top, right - left, bottom - top))
}

/// The part of a glued balloon box that is the region's own balloon: the box is cut at the gaps
/// ([`cut_at_gaps`]), then trimmed to the largest box centred on the region's own text, as text
/// sits centred in its balloon. The far side of the box is the detector's, so on p27 the lower
/// balloon gets 320x495 back (a 300x475 text box inside it, as wide as the page's other
/// balloons), where a box around its own text alone gave 206x378.
///
/// `None` when that leaves no room around the text.
fn own_balloon(region: &OcrRegion, page_regions: &[OcrRegion]) -> Option<Rect> {
    let (left, top, w, h) = cut_at_gaps(region, page_regions)?;
    let (right, bottom) = (left + w, top + h);
    let (tx, ty, tw, th) = text_rect(region);
    let (cx, cy) = (tx + tw / 2.0, ty + th / 2.0);
    let half_w = (cx - left).min(right - cx);
    let half_h = (cy - top).min(bottom - cy);
    if half_w < tw / 2.0 || half_h < th / 2.0 {
        return None;
    }
    Some((cx - half_w, cy - half_h, 2.0 * half_w, 2.0 * half_h))
}

/// The region as its text is laid out. A glued balloon box is cut down to the region's own
/// balloon ([`own_balloon`]); if that leaves no room, the region is laid out as free-standing
/// text in a box around its own text (the bubble box echoes the bbox, which is how the worker
/// marks a region no balloon matched). A balloon a glued box was glued over keeps its own box,
/// cut where it reaches past the gap to the glued region's text. Either way each text stays in
/// its own balloon. Every other region as it is.
pub fn region_for_layout(region: &OcrRegion, page_regions: &[OcrRegion]) -> OcrRegion {
    let mut region = region.clone();
    let rounded = |(x, y, w, h): Rect| {
        (
            x.round() as i32,
            y.round() as i32,
            w.round() as i32,
            h.round() as i32,
        )
    };
    let (x, y, w, h) = if glued_balloon(&region, page_regions) {
        match own_balloon(&region, page_regions) {
            Some(rect) => rounded(rect),
            None => (region.bbox_x, region.bbox_y, region.bbox_w, region.bbox_h),
        }
    } else {
        match cut_at_gaps(&region, page_regions) {
            Some(rect) => rounded(rect),
            None => return region,
        }
    };
    region.bubble_x = Some(x);
    region.bubble_y = Some(y);
    region.bubble_w = Some(w);
    region.bubble_h = Some(h);
    region
}

trait IntoOptionI32 {
    fn into_option(self) -> Option<i32>;
}
impl IntoOptionI32 for i32 {
    fn into_option(self) -> Option<i32> {
        Some(self)
    }
}

async fn page_bounds<'a>(pool: &'a PgPool, region: &'a OcrRegion) -> Option<(i32, i32)> {
    let image: Option<Image> = sqlx::query_as(
        "SELECT i.* FROM images i JOIN pages p ON p.image_id = i.id WHERE p.id = $1",
    )
    .bind(region.page_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    image.and_then(|img| img.width.zip(img.height))
}

/// Geometry source selection — textBoxFor's exact chain: bubble extent/origin when the
/// bubble exists, else safeText, else the bbox (all-or-nothing like Java's null check).
fn geometry_source(region: &OcrRegion) -> (f64, f64, i32, i32) {
    let w = region.bubble_w.or(region.safe_text_w);
    let h = region.bubble_h.or(region.safe_text_h);
    let x = if region.bubble_w.is_some() {
        region.bubble_x
    } else {
        region.safe_text_x
    };
    let y = if region.bubble_h.is_some() {
        region.bubble_y
    } else {
        region.safe_text_y
    };
    match (x, y, w, h) {
        (Some(x), Some(y), Some(w), Some(h)) => (x as f64, y as f64, w, h),
        _ => (
            region.bbox_x as f64,
            region.bbox_y as f64,
            region.bbox_w,
            region.bbox_h,
        ),
    }
}

/// Where a region's source text is, as an element box `(x, y, w, h, degrees)`: its bbox, or for a
/// region the worker turned (E2), the box along its text at its angle.
pub fn source_text_box(region: &OcrRegion) -> (f64, f64, i32, i32, f64) {
    match turned_text_area(region) {
        Some((x, y, w, h, degrees)) => (x, y, w.round() as i32, h.round() as i32, degrees),
        None => (
            f64::from(region.bbox_x),
            f64::from(region.bbox_y),
            region.bbox_w,
            region.bbox_h,
            0.0,
        ),
    }
}

/// E2 (#180): the angle a region's text elements start at: the region's own, once the worker
/// turned it and gave it a box along its text; level otherwise.
pub fn element_rotation(region: &OcrRegion) -> f64 {
    turned_text_area(region).map_or(0.0, |(.., degrees)| degrees)
}

/// E2 (#180): `(x, y, w, h, degrees)` of the box along a turned region's text, or `None` for a
/// level region (or one whose text area is missing or degenerate). The box is level; it is drawn
/// turned by `degrees` about its centre, as elements are.
pub fn turned_text_area(region: &OcrRegion) -> Option<(f64, f64, f64, f64, f64)> {
    let degrees = region.rotation.filter(|r| r.is_finite() && *r != 0.0)?;
    let (x, y, w, h) = (
        region.text_area_x?,
        region.text_area_y?,
        region.text_area_w?,
        region.text_area_h?,
    );
    (x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0)
        .then_some((x, y, w, h, degrees))
}

/// Pure text-box geometry: everything textBoxFor decides given the page bounds.
/// Split from [`text_box_for`] so TextBoxForTest ports as database-free unit tests.
pub fn text_box_geometry(region: &OcrRegion, page: Option<(f64, f64)>) -> TextBox {
    // E2 (#180): a turned region's box runs along its text. Its bubble, safe-text and bbox boxes
    // are level page-space boxes, too big once turned, so they are not used. It gets the free-text
    // padding and widening, in a balloon too, until E3 fits it to the balloon's outline (owner,
    // 2026-10-10, option a).
    if let Some((x, y, w, h, degrees)) = turned_text_area(region) {
        let half_pad = (FREE_TEXT_PADDING / 2) as f64;
        let padded = free_text_box(
            x - half_pad,
            y - half_pad,
            w.round() as i32 + FREE_TEXT_PADDING,
            h.round() as i32 + FREE_TEXT_PADDING,
            page,
        );
        return keep_turned_box_on_page(padded, degrees, page);
    }
    if !has_detected_bubble(region) {
        let (x, y, w, h) = geometry_source(region);
        let half_pad = (FREE_TEXT_PADDING / 2) as f64;
        return free_text_box(
            x - half_pad,
            y - half_pad,
            w + FREE_TEXT_PADDING,
            h + FREE_TEXT_PADDING,
            page,
        );
    }

    let (x, y, w, h) = geometry_source(region);
    // Only inset when there is room; a tiny bubble keeps its full extent.
    let inset_w = w > MIN_TEXT_BOX + TEXT_BOX_PADDING;
    let inset_h = h > MIN_TEXT_BOX + TEXT_BOX_PADDING;
    let half_pad = (TEXT_BOX_PADDING / 2) as f64;

    TextBox {
        x: (x + if inset_w { half_pad } else { 0.0 }).max(0.0),
        y: (y + if inset_h { half_pad } else { 0.0 }).max(0.0),
        w: if inset_w { w - TEXT_BOX_PADDING } else { w },
        h: if inset_h { h - TEXT_BOX_PADDING } else { h },
    }
}

/// Each region's text box on the page, as laid out before [`grow_into_safe_text`].
pub fn page_text_boxes(
    page_regions: &[OcrRegion],
    page: Option<(f64, f64)>,
) -> Vec<(Uuid, TextBox)> {
    page_regions
        .iter()
        .map(|region| {
            let laid_out = region_for_layout(region, page_regions);
            (region.id, text_box_geometry(&laid_out, page))
        })
        .collect()
}

/// F5 (#244): text may use more of its balloon than the fixed inset. The box only grows.
///
/// - Text alone in its balloon grows into the balloon's `safe_text` box, which stays clear of the
///   outline. It stays inside the balloon, because `safe_text` can reach past it, and can be a
///   narrow source column, which is why it only grows.
/// - Text sharing a balloon has only a crop around its own text as a balloon box, so `safe_text`
///   says nothing about the balloon. It grows sideways into the room the worker measured on the
///   page (`ownershipProvenance.textRoom`), when it measured any.
///
/// Today's box is kept for:
/// - free-standing text (LOCK-1) and turned text, which has its own box until E3;
/// - a `safe_text` box equal to the balloon, as the worker writes for a contour-recovered balloon:
///   it would put the text right against the outline;
/// - growth that would run into a neighbour's box (#182). For a neighbour in the same balloon only
///   the overlap the growth adds counts: a tall column sitting on top of a short line it was split
///   from may still grow sideways past the strip they already share.
pub fn grow_into_safe_text(
    inset: TextBox,
    region: &OcrRegion,
    page_regions: &[OcrRegion],
    neighbour_boxes: &[(Uuid, TextBox)],
) -> TextBox {
    if !has_detected_bubble(region) || turned_text_area(region).is_some() {
        return inset;
    }
    let shares_balloon = |bubble_id: &String| {
        page_regions
            .iter()
            .any(|other| other.id != region.id && other.bubble_id.as_ref() == Some(bubble_id))
    };
    let grown = if region.bubble_id.as_ref().is_none_or(shares_balloon) {
        grown_into_text_room(inset, region)
    } else {
        grown_into_balloon(inset, region)
    };
    let Some(grown) = grown.map(|grown| kept_on_outline(grown, inset, region)) else {
        return inset;
    };

    // Lettering (an SFX or a sign) is artwork the detector put in the balloon, not text split off
    // from this one, so running over it always counts in full.
    let is_lettering = |other: &OcrRegion| {
        other.region_type.as_deref().is_some_and(|kind| {
            kind.eq_ignore_ascii_case("sfx") || kind.eq_ignore_ascii_case("sign")
        })
    };
    let in_same_balloon = |id: &Uuid| {
        region.bubble_id.is_some()
            && page_regions.iter().any(|other| {
                other.id == *id && other.bubble_id == region.bubble_id && !is_lettering(other)
            })
    };
    let runs_into_neighbour = neighbour_boxes
        .iter()
        .filter(|(id, _)| *id != region.id)
        .any(|(id, neighbour)| {
            let shared = overlap_area(box_rect(grown), box_rect(*neighbour));
            let before = overlap_area(box_rect(inset), box_rect(*neighbour));
            let smaller = box_area(grown).min(box_area(*neighbour));
            // A neighbour in the same balloon was split off with a crop around its own text, and
            // the worker measured the room beside it, so only the overlap the growth adds counts.
            // Text in another balloon, or lettering, keeps the whole overlap counted (#424 replay).
            let counted = if in_same_balloon(id) {
                shared - before
            } else {
                shared
            };
            shared > before && counted > NEIGHBOUR_OVERLAP_LIMIT * smaller
        });
    if runs_into_neighbour { inset } else { grown }
}

fn grown_into_balloon(inset: TextBox, region: &OcrRegion) -> Option<TextBox> {
    let (bx, by, bw, bh) = bubble_rect(region)?;
    let (sx, sy, sw, sh) = (
        f64::from(region.safe_text_x?),
        f64::from(region.safe_text_y?),
        f64::from(region.safe_text_w?),
        f64::from(region.safe_text_h?),
    );
    if (sx, sy, sw, sh) == (bx, by, bw, bh) {
        return None;
    }
    let left = inset.x.min(sx.max(bx));
    let top = inset.y.min(sy.max(by));
    let right = (inset.x + f64::from(inset.w)).max((sx + sw).min(bx + bw));
    let bottom = (inset.y + f64::from(inset.h)).max((sy + sh).min(by + bh));
    Some(TextBox {
        x: left,
        y: top,
        w: (right - left).round() as i32,
        h: (bottom - top).round() as i32,
    })
}

fn grown_into_text_room(inset: TextBox, region: &OcrRegion) -> Option<TextBox> {
    let room = region.ownership_provenance.as_ref()?.get("textRoom")?;
    let (x, width) = (room.get("x")?.as_f64()?, room.get("width")?.as_f64()?);
    let left = inset.x.min(x);
    let right = (inset.x + f64::from(inset.w)).max(x + width);
    Some(TextBox {
        x: left,
        y: inset.y,
        w: (right - left).round() as i32,
        h: inset.h,
    })
}

/// A box wider than its outline loses it: `layout.ts` ignores an outline more than 2 px narrower
/// than the box and fits an oval in the box instead, about 15 % smaller (48 to 41, 58 to 49, 54 to
/// 44, 49 to 41 px at one size of box). So a small widening stops at the outline, and only one that
/// pays for the loss goes past it. A box that has already lost its outline has nothing to lose.
fn kept_on_outline(grown: TextBox, inset: TextBox, region: &OcrRegion) -> TextBox {
    let Some((left, right)) = outline_x_extent(region) else {
        return grown;
    };
    let on_outline = |text_box: TextBox, slack: f64| {
        left <= text_box.x + slack && right >= text_box.x + f64::from(text_box.w) - slack
    };
    if on_outline(grown, OUTLINE_SLACK_PX)
        || !on_outline(inset, INSET_OUTLINE_SLACK_PX)
        || box_area(grown) >= OUTLINE_WORTH_LEAVING * box_area(inset)
    {
        return grown;
    }
    let x = grown.x.max(left).min(inset.x);
    let end = (grown.x + f64::from(grown.w))
        .min(right)
        .max(inset.x + f64::from(inset.w));
    TextBox {
        x,
        w: (end - x).round() as i32,
        ..grown
    }
}

fn outline_x_extent(region: &OcrRegion) -> Option<(f64, f64)> {
    let points = region.mask_polygon.as_ref()?.as_array()?;
    let xs: Vec<f64> = points
        .iter()
        .filter_map(|point| point.get(0)?.as_f64())
        .collect();
    (xs.len() >= 3).then(|| {
        (
            xs.iter().copied().fold(f64::INFINITY, f64::min),
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        )
    })
}

fn box_rect(text_box: TextBox) -> Rect {
    (
        text_box.x,
        text_box.y,
        f64::from(text_box.w),
        f64::from(text_box.h),
    )
}

fn box_area(text_box: TextBox) -> f64 {
    f64::from(text_box.w) * f64::from(text_box.h)
}

/// Text box for a region: inset into a detected bubble, grown outward + squared up
/// for free-floating columns (Japanese vertical text).
pub async fn text_box_for(pool: &PgPool, region: &OcrRegion) -> TextBox {
    // Java consults page bounds only on the free-text path (a turned region takes it too).
    if has_detected_bubble(region) && turned_text_area(region).is_none() {
        return text_box_geometry(region, None);
    }
    let page = page_bounds(pool, region)
        .await
        .map(|(pw, ph)| (pw as f64, ph as f64));
    text_box_geometry(region, page)
}

/// Widens a thin vertical column just enough to set English in, keeping the height it already has.
///
/// This used to square the column into a box of equal area — a 91x293 column became 186x187. That
/// trade is backwards: the height was already erased and available, while the width was not, so
/// every pixel of widening bought line length by spending artwork. Measured over the 400-export
/// corpus, it put 329 of 552 free-floating elements' text outside the erased plate, a median 38%
/// of the box width; keeping the height instead leaves 70% of them needing no widening at all, at
/// a median 35px against the squared box's 37px.
///
/// So the height is never touched, and the width grows only for a column too narrow to hold an
/// English word — below `FREE_TEXT_MIN_WIDTH_FRACTION` of the page — still capped at
/// `FREE_TEXT_MAX_WIDEN`. What widening remains is erased along with the column by the renderer,
/// which fills the union of mask and box for a region with no detected bubble.
fn free_text_box(x: f64, y: f64, w: i32, h: i32, page: Option<(f64, f64)>) -> TextBox {
    let unchanged = TextBox {
        x: x.max(0.0),
        y: y.max(0.0),
        w,
        h,
    };
    if w <= 0 || (h as f64) < w as f64 * FREE_TEXT_COLUMN_ASPECT {
        return unchanged;
    }

    // Without page bounds there is no readable-width floor to compare against, so nothing widens.
    let floor = match page {
        Some((page_w, _)) => page_w * FREE_TEXT_MIN_WIDTH_FRACTION,
        None => 0.0,
    };
    let new_w = (w as f64)
        .max(floor.min(w as f64 * FREE_TEXT_MAX_WIDEN))
        .round() as i32;
    if new_w <= w {
        return unchanged;
    }

    // Grow about the column's centre. The height, and therefore `y`, stay exactly as they were.
    let mut nx = x + (w - new_w) as f64 / 2.0;
    match page {
        Some((page_w, _)) => nx = nx.clamp(0.0, (page_w - new_w as f64).max(0.0)),
        None => nx = nx.max(0.0),
    }
    TextBox {
        x: nx,
        y: y.max(0.0),
        w: new_w,
        h,
    }
}

/// E2 (#180): trims a turned text box until all four of its corners are on the page.
///
/// Turned, a box sticks out past its level outline at the corners. Where the source text runs to
/// the page edge (Rotate p5: a sign at 45°, its lines ending 8 px from the right edge), the box
/// along it then has a corner off the page, and the English set along its first line runs off
/// with it. Each corner off the page is pulled back by trimming the box's end on that side,
/// along the text or across it, whichever costs less of the box; the opposite ends stay put, so
/// the text keeps its start. A box that would lose more than half its width or height keeps the
/// rest of its overhang: text squeezed that small is worse than text cut at the edge.
fn keep_turned_box_on_page(text_box: TextBox, degrees: f64, page: Option<(f64, f64)>) -> TextBox {
    let Some((page_w, page_h)) = page else {
        return text_box;
    };
    let (sin, cos) = degrees.to_radians().sin_cos();
    let (along, across) = ((cos, sin), (-sin, cos));
    let (mut cx, mut cy) = (
        text_box.x + text_box.w as f64 / 2.0,
        text_box.y + text_box.h as f64 / 2.0,
    );
    let (mut half_w, mut half_h) = (text_box.w as f64 / 2.0, text_box.h as f64 / 2.0);
    let (min_half_w, min_half_h) = (half_w / 2.0, half_h / 2.0);
    let mut trimmed = false;
    // Each pass pulls in the corner farthest off the page; four corners, two edges each.
    for _ in 0..8 {
        let mut worst: Option<(f64, f64, f64, (f64, f64))> = None;
        for (s_along, s_across) in [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
            let px = cx + s_along * half_w * along.0 + s_across * half_h * across.0;
            let py = cy + s_along * half_w * along.1 + s_across * half_h * across.1;
            for (overhang, outward) in [
                (px - page_w, (1.0, 0.0)),
                (-px, (-1.0, 0.0)),
                (py - page_h, (0.0, 1.0)),
                (-py, (0.0, -1.0)),
            ] {
                if overhang > 0.5 && worst.is_none_or(|w| overhang > w.0) {
                    worst = Some((overhang, s_along, s_across, outward));
                }
            }
        }
        let Some((overhang, s_along, s_across, outward)) = worst else {
            break;
        };
        // Trimming an end by `d` moves its corners inward by `d` along that axis; `rate` is how
        // much of that is toward the page.
        let rate_along = s_along * (along.0 * outward.0 + along.1 * outward.1);
        let rate_across = s_across * (across.0 * outward.0 + across.1 * outward.1);
        let trim_along = (rate_along > 1e-6)
            .then_some(overhang / rate_along)
            .filter(|d| half_w - d / 2.0 >= min_half_w);
        let trim_across = (rate_across > 1e-6)
            .then_some(overhang / rate_across)
            .filter(|d| half_h - d / 2.0 >= min_half_h);
        let use_along = match (trim_along, trim_across) {
            (Some(a), Some(b)) => a * half_h <= b * half_w,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        if use_along {
            let d = trim_along.unwrap_or_default();
            half_w -= d / 2.0;
            cx -= s_along * d / 2.0 * along.0;
            cy -= s_along * d / 2.0 * along.1;
        } else {
            let d = trim_across.unwrap_or_default();
            half_h -= d / 2.0;
            cx -= s_across * d / 2.0 * across.0;
            cy -= s_across * d / 2.0 * across.1;
        }
        trimmed = true;
    }
    if !trimmed {
        return text_box;
    }
    let (w, h) = ((2.0 * half_w).floor(), (2.0 * half_h).floor());
    TextBox {
        x: cx - w / 2.0,
        y: cy - h / 2.0,
        w: w as i32,
        h: h as i32,
    }
}

fn contrasting_text_color(hex_color: Option<&str>) -> String {
    let Some(hex) = hex_color else {
        return "#000000".into();
    };
    let body = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() < 7 || !body.chars().all(|c| c.is_ascii_hexdigit()) || hex.len() != 7 {
        return "#000000".into();
    }
    let parse = |range: std::ops::Range<usize>| u8::from_str_radix(&hex[range], 16);
    match (parse(1..3), parse(3..5), parse(5..7)) {
        (Ok(r), Ok(g), Ok(b)) => {
            let luminance = (0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64) / 255.0;
            if luminance < 0.5 {
                "#ffffff".into()
            } else {
                "#000000".into()
            }
        }
        _ => "#000000".into(),
    }
}

// ---------------------------------------------------------------------------
// Translation / render / QA callbacks
// ---------------------------------------------------------------------------

/// Translation callback. `payload` is the raw translations array plus optional cost map.
/// A region whose cleanup found no glyphs (`cleanup_review`) is translated, but its element stays
/// hidden until vision QA says what is there, and it never carries a mask polygon: with no
/// cleanup patch, a polygon would make the scene paint a flat plate over the art. QA's
/// `dialogue` verdict shows the text over the untouched source; `background_text` and `not_text`
/// reject the region and it stays hidden.
fn awaits_uncertain_check(region: &OcrRegion) -> bool {
    region.qa_status.as_deref() == Some("cleanup_review")
}

/// One Translation row per OCR region. A region the worker did not translate (rejected, skipped,
/// or absent from the callback) still gets a hidden, textless element, so the layer lists the
/// same numbered regions as OCR and shows why a row is not drawn instead of silently omitting it.
async fn add_untranslated_region_rows(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: Uuid,
    layer_id: Uuid,
) -> Result<(), String> {
    let missing: Vec<OcrRegion> = sqlx::query_as(
        "SELECT * FROM ocr_regions r WHERE r.page_id = $1 AND NOT EXISTS \
         (SELECT 1 FROM layer_elements e WHERE e.layer_id = $2 AND e.region_id = r.id)",
    )
    .bind(page_id)
    .bind(layer_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;
    for region in &missing {
        let (x, y, w, h, rotation) = source_text_box(region);
        sqlx::query(
            "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, auto_size, font, \
             font_weight, word_wrap, rotation, layer_id, region_id) \
             VALUES ($1,NULL,$2,$3,$4,$5,FALSE,TRUE,'Comic Neue','bold',TRUE,$6,$7,$8)",
        )
        .bind(Uuid::new_v4())
        .bind(x)
        .bind(y)
        .bind(w)
        .bind(h)
        .bind(rotation)
        .bind(layer_id)
        .bind(region.id)
        .execute(&mut **tx)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Where a page notification points: series/chapter/page labels for the message, and the page
/// and chapter IDs the client needs to open the page in the Reader (#421).
///
/// The page is the callback's own page when it names one on this image, else the image's first
/// page. Empty when the image has no page. Labels and IDs only, never page text.
pub async fn notification_context(
    pool: &PgPool,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
) -> HashMap<String, String> {
    let mut context = HashMap::new();
    let pages: Vec<Page> = sqlx::query_as("SELECT * FROM pages WHERE image_id = $1")
        .bind(image_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let Some(page) = callback_page_id
        .and_then(|pid| pages.iter().find(|p| p.id == pid))
        .or_else(|| pages.first())
    else {
        return context;
    };
    context.insert("pageNumber".into(), page.page_number.to_string());
    context.insert("pageId".into(), page.id.to_string());
    context.insert("chapterId".into(), page.chapter_id.to_string());

    let chapter: Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
        .bind(page.chapter_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
    if let Some(chapter) = chapter {
        context.insert("chapterNumber".into(), chapter.chapter_number.to_string());
        context.insert("chapterTitle".into(), chapter.title.unwrap_or_default());
        let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
            .bind(chapter.series_id)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
        if let Some(series) = series {
            context.insert("seriesTitle".into(), series.title);
        }
    }
    context
}

pub async fn handle_translation_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    translations: &[Value],
    cost: Option<&Value>,
) -> Result<(), String> {
    tracing::info!(
        "Received Translation callback for image: {} with {} translations",
        image_id,
        translations.len()
    );

    if !claim_callback(state, job_id, image_id, "translation").await {
        return Ok(());
    }

    sqlx::query_as::<_, Image>("SELECT * FROM images WHERE id = $1")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Image not found: {image_id}"))?;

    let tl_page_id = translations.first().and_then(|t| extract_uuid(t, "pageId"));
    let page = resolve_page_for_callback(&state.pool, image_id, tl_page_id).await;

    // Series target language decides which translation layers count as "current".
    let mut target_language: Option<String> = None;
    if let Some(page) = &page {
        let chapter: Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
            .bind(page.chapter_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
        if let Some(chapter) = chapter {
            let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
                .bind(chapter.series_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
            target_language = series
                .and_then(|s| s.target_language)
                .map(|lang| lang.trim().to_lowercase());
        }
    }
    let target_language = target_language.unwrap_or_else(|| "en".to_string());

    let success_count = translations
        .iter()
        .filter(|r| !r.get("translationFailed").map(falsy).unwrap_or(false))
        .count();

    // Cleanup's `uncertain` outcome deliberately preserves source pixels and asks for review.
    // Unlike ordinary OCR/translation absence, it must never be presented as a finished clean
    // page merely because no remaining region produced an English layer.
    let cleanup_reviews: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ocr_regions WHERE page_id = $1 AND qa_status = 'cleanup_review'",
    )
    .bind(page.as_ref().map(|p| p.id))
    .fetch_one(&state.pool)
    .await
    .map_err(|e| e.to_string())?;

    // Why each region produced nothing, recorded before the all-failed exit below.
    //
    // This has to run here, not in the per-region loop further down, because that loop sits after
    // `if success_count == 0 { ... return }` -- so a page where *every* region was refused, which
    // is the shape an operator actually meets when a model objects to a plate, stored no reason
    // for any of it. That is precisely the ambiguity these columns exist to remove, so the
    // all-refused page was the one case that still could not say what happened.
    //
    // The reason word describes the last attempt. The model's stated reason is kept until an
    // attempt produces text: a later attempt that fails without stating one -- with the refusal
    // fields switched off, say -- leaves the last stated reason in place rather than erasing it.
    for t in translations {
        let Some(region_id) = t
            .get("regionId")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let failed = t.get("translationFailed").map(falsy).unwrap_or(false);
        let produced = !failed
            && t.get("translatedText")
                .and_then(|v| v.as_str())
                .is_some_and(|text| !text.trim().is_empty());
        let reason = t
            .get("failureReason")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(|reason| reason.chars().take(32).collect::<String>());
        let detail = t
            .get("refusalDetail")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|detail| !detail.is_empty())
            .map(|detail| detail.chars().take(500).collect::<String>());
        // `translation_failed` is raised here too, under the same rule as the per-region loop
        // (only where there is no earlier translation to fall back on): on an all-failed page
        // that loop never runs, and without the flag the page would not count as needing review.
        if let Err(err) = sqlx::query(
            "UPDATE ocr_regions SET \
               translation_failure_reason = CASE WHEN $2 THEN NULL ELSE $3 END, \
               translation_refusal_detail = CASE WHEN $2 THEN NULL \
                                            ELSE COALESCE($4, translation_refusal_detail) END, \
               translation_failed = CASE WHEN $2 THEN translation_failed \
                                         WHEN translated_text IS NULL OR translated_text = '' THEN TRUE \
                                         ELSE translation_failed END \
             WHERE id = $1",
        )
        .bind(region_id)
        .bind(produced)
        .bind(&reason)
        .bind(&detail)
        .execute(&state.pool)
        .await
        {
            tracing::warn!(
                "Could not record the translation failure reason for {region_id}: {err}"
            );
        }
    }

    // AUDIT-B13: a page with nothing translatable on it is a warning, not a failure.
    //
    // This used to mark the job FAILED, which put a red row in the queue that the user had to
    // dismiss by hand — for pages whose only regions were an SFX, a watermark, or an OCR misfire
    // on a texture. It is also the wrong signal for the retry machinery: the worker has already
    // made up to three attempts per region (batch, batch retry, then individual fallback with the
    // fallback models) before it reports zero successes, so the whole-job retries this triggered
    // were three more rounds of LLM calls that could not produce a different answer.
    //
    // Note this is the *all regions failed* case. Zero regions is handled earlier, and quietly,
    // by the OCR callback — that page never enqueues a translation at all.
    if success_count == 0 {
        if cleanup_reviews > 0 {
            let message = format!(
                "Cleanup review required for {cleanup_reviews} region(s); source pixels were preserved and no translation was produced"
            );
            if let Some(mut job) =
                resolve_callback_job(&state.pool, job_id, image_id, "translation").await
            {
                sqlx::query("UPDATE jobs SET error=$2, updated_at=now() WHERE id=$1")
                    .bind(&job.id)
                    .bind(&message)
                    .execute(&state.pool)
                    .await
                    .map_err(|e| e.to_string())?;
                job.error = Some(message.clone());
                state
                    .sse
                    .emit_event_for_image(
                        image_id,
                        "job_update",
                        &serde_json::to_string(&job).unwrap_or_default(),
                    )
                    .await;
            }
            let ctx =
                notification_context(&state.pool, image_id, page.as_ref().map(|p| p.id)).await;
            state
                .sse
                .emit_notification_for_image(
                    image_id,
                    "WARNING",
                    "Cleanup Review Required",
                    &message,
                    Some(&ctx),
                )
                .await;
            return Ok(());
        }
        tracing::warn!(
            "No region on image {image_id} produced a translation — completing with a warning rather than failing"
        );
        if let Some(mut job) =
            resolve_callback_job(&state.pool, job_id, image_id, "translation").await
        {
            sqlx::query(
                "UPDATE jobs SET status='COMPLETED', error=$2, updated_at=now() WHERE id=$1",
            )
            .bind(&job.id)
            .bind("No translatable text: no region produced a translation")
            .execute(&state.pool)
            .await
            .map_err(|e| e.to_string())?;
            job.status = "COMPLETED".into();
            job.error = Some("No translatable text: no region produced a translation".into());
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(&job).unwrap_or_default(),
                )
                .await;
        }
        let ctx = notification_context(&state.pool, image_id, page.as_ref().map(|p| p.id)).await;
        state
            .sse
            .emit_notification_for_image(
                image_id,
                "WARNING",
                "No Translatable Text",
                &format!(
                    "Nothing on this page could be translated — all {} detected region(s) came back empty. The page is left as it is.",
                    translations.len()
                ),
                Some(&ctx),
            )
            .await;
        return Ok(());
    }

    // Existing translation layers for this page+language ⇒ this is a redo pass.
    let all_layers: Vec<Layer> = match &page {
        Some(page) => sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
            .bind(page.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let existing_translation_layers: Vec<&Layer> = all_layers
        .iter()
        .filter(|l| {
            l.layer_type.eq_ignore_ascii_case("translation")
                && l.target_language
                    .as_deref()
                    .map(|l| l.eq_ignore_ascii_case(&target_language))
                    .unwrap_or(false)
        })
        .collect();

    let is_redo = !existing_translation_layers.is_empty();

    // Z-order over ALL layers so the new one is always on top.
    let next_z = all_layers.iter().map(|l| l.z_order).max().unwrap_or(0) + 1;

    // Metadata: provider/model split from "org/model" identifiers, reason labels.
    let first = translations.first().cloned().unwrap_or(Value::Null);
    let model_identifier = first
        .get("modelIdentifier")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let avg_confidence = first
        .get("confidence")
        .and_then(|v| v.as_f64())
        .unwrap_or(1.0);
    let (provider_label, model_label) = match model_identifier.split_once('/') {
        Some((provider, model)) => (provider.to_string(), model.to_string()),
        None => ("Translation Worker".to_string(), model_identifier.clone()),
    };

    let mut metadata = serde_json::Map::new();
    metadata.insert("provider".into(), json!(provider_label));
    metadata.insert("model".into(), json!(model_label));
    metadata.insert("time".into(), json!(chrono::Utc::now().to_rfc3339()));
    metadata.insert("confidence".into(), json!(avg_confidence));

    let mut trans_reason: Option<String> = None;
    if let Some(redis) = &state.redis {
        trans_reason = redis
            .get(&format!("image:translation:reason:{image_id}"))
            .await
            .ok()
            .flatten();
        if trans_reason.is_some() {
            let _ = redis
                .delete(&format!("image:translation:reason:{image_id}"))
                .await;
        }
    }
    metadata.insert(
        "layer_name".into(),
        json!(match (&trans_reason, is_redo) {
            (Some(reason), _) => format!("Translation ({reason})"),
            (None, true) => "Translation (retry)".to_string(),
            (None, false) => "Translation".to_string(),
        }),
    );
    metadata.insert("layer_order".into(), json!(next_z));
    metadata.insert(
        "last_modified".into(),
        json!(chrono::Utc::now().to_rfc3339()),
    );

    if let Some(cost) = cost.filter(|c| !c.is_null()) {
        metadata.insert("tl".into(), json!({ "cost": cost }));
        save_job_costs(state, image_id, job_id, cost).await;
    }

    let layer_id = Uuid::new_v4();
    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
    if is_redo {
        // Stand overlays down from newest to oldest before hiding the complete layers. Each
        // overlay restores its predecessor, so this order walks the chain back to the complete
        // layer and leaves that layer intact for a future editor toggle.
        let mut old_layers = existing_translation_layers.clone();
        old_layers.sort_by_key(|layer| std::cmp::Reverse(layer.z_order));
        for old in old_layers.iter().filter(|layer| is_redo_overlay(layer)) {
            sync_superseded_elements(&mut tx, old.id, false)
                .await
                .map_err(|e| e.to_string())?;
            sqlx::query("UPDATE layers SET visible = FALSE WHERE id = $1")
                .bind(old.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
        for old in old_layers.iter().filter(|layer| !is_redo_overlay(layer)) {
            sqlx::query("UPDATE layers SET visible = FALSE WHERE id = $1")
                .bind(old.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,'translation',$2,TRUE,$3,$4,$5,now())",
    )
    .bind(layer_id)
    .bind(&target_language)
    .bind(next_z)
    .bind(Value::Object(metadata.clone()))
    .bind(page.as_ref().map(|p| p.id))
    .execute(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;

    // Every region on the page, to tell a glued balloon (`region_for_layout`).
    let page_regions: Vec<OcrRegion> = match page.as_ref() {
        Some(page) => sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1")
            .bind(page.id)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    // F5: what a wider box must not run into. Computed once: each box needs the whole page.
    let bounds = match page_regions.first() {
        Some(region) => page_bounds(&state.pool, region)
            .await
            .map(|(w, h)| (f64::from(w), f64::from(h))),
        None => None,
    };
    let neighbour_boxes = page_text_boxes(&page_regions, bounds);
    // The translation layers on screen before this callback hid them. Read from the list loaded
    // above, which predates the hide: by now the transaction has already turned them off.
    let shown_layer_ids: Vec<Uuid> = existing_translation_layers
        .iter()
        .filter(|layer| layer.visible.unwrap_or(true))
        .map(|layer| layer.id)
        .collect();

    for t in translations {
        let Some(region_id) = t
            .get("regionId")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let translated_text = t
            .get("translatedText")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let failed = t.get("translationFailed").map(falsy).unwrap_or(false);
        let score = t.get("translationScore").and_then(|v| v.as_f64());
        // Did this attempt actually produce a translation? Anything else -- a refusal, a
        // transient provider failure, an empty string -- is an attempt that said nothing.
        let produced = !failed
            && translated_text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty());

        // An attempt that said nothing must not erase what the page already has.
        //
        // This used to be an unconditional `SET translated_text=$2`, and the worker sends null
        // for a region it could not translate, so one refused re-translation blanked a good
        // translation. That is reachable without anyone asking for a re-translation: a QA
        // verdict of `failed` sets needs_retry, which re-runs page translation, so a QA model
        // that overstepped on a correct line could wipe it. A refusal is a property of the
        // attempt, not of the region.
        //
        // `translation_failed` is only *raised* when there is nothing to fall back on. A region
        // that already carries a good translation stays usable, because that translation is
        // still the best answer anyone has; marking it failed would hide it and push the scene
        // to `review` over a model's mood.
        sqlx::query(
            "UPDATE ocr_regions SET \
               translated_text = CASE WHEN $3 THEN $2 ELSE translated_text END, \
               translation_failed = CASE WHEN $3 THEN FALSE \
                                        WHEN translated_text IS NULL OR translated_text = '' THEN TRUE \
                                        ELSE translation_failed END, \
               translation_score = CASE WHEN $3 THEN $4 ELSE translation_score END \
             WHERE id=$1",
        )
        .bind(region_id)
        .bind(&translated_text)
        .bind(produced)
        .bind(score)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        // Find or create the LayerElement in THIS layer.
        let existing: Option<crate::models::LayerElement> = sqlx::query_as(
            "SELECT * FROM layer_elements WHERE region_id = $1 AND layer_id = $2 LIMIT 1",
        )
        .bind(region_id)
        .bind(layer_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

        let region: Option<OcrRegion> = sqlx::query_as("SELECT * FROM ocr_regions WHERE id = $1")
            .bind(region_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        let region = region.map(|region| region_for_layout(&region, &page_regions));

        match (existing, &region) {
            (Some(element), Some(region)) => {
                let manually_edited = element.is_manually_edited.unwrap_or(false);
                if manually_edited {
                    // Never touch a hand-tuned layout — text only, and only when this attempt
                    // actually produced some (see the ocr_regions write above).
                    sqlx::query(
                        "UPDATE layer_elements SET text = CASE WHEN $3 THEN $2 ELSE text END \
                         WHERE id=$1",
                    )
                    .bind(element.id)
                    .bind(&translated_text)
                    .bind(produced)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                } else {
                    let box_geom = grow_into_safe_text(
                        text_box_for(&state.pool, region).await,
                        region,
                        &page_regions,
                        &neighbour_boxes,
                    );
                    let uncertain = awaits_uncertain_check(region);
                    // Geometry always refreshes; the text and its visibility only move when
                    // this attempt produced a translation. An element that already carries one
                    // keeps it, and keeps being drawn — a refusal must not blank the page.
                    sqlx::query(
                        "UPDATE layer_elements SET \
                           text = CASE WHEN $10 THEN $2 ELSE text END, \
                           x=$3, y=$4, max_width=$5, max_height=$6, mask_polygon=$7, \
                           visible = CASE WHEN $10 THEN $8 \
                                          WHEN $11 THEN FALSE \
                                          WHEN text IS NOT NULL AND text <> '' THEN visible \
                                          ELSE FALSE END, \
                           rotation=$9 \
                         WHERE id=$1",
                    )
                    .bind(element.id)
                    .bind(&translated_text)
                    .bind(box_geom.x)
                    .bind(box_geom.y)
                    .bind(box_geom.w)
                    .bind(box_geom.h)
                    .bind(if uncertain {
                        None
                    } else {
                        region.mask_polygon.clone()
                    })
                    .bind(!failed && !uncertain)
                    .bind(element_rotation(region))
                    .bind(produced)
                    // A cleanup_review region stays hidden until vision QA says what is really
                    // there, whatever text it is carrying, so the preserve clause above must not
                    // reveal it.
                    .bind(uncertain)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                }
            }
            (_, Some(region)) => {
                let uncertain = awaits_uncertain_check(region);
                // An attempt that said nothing keeps what was on screen. The region kept its
                // canonical text above, so the scene builder still draws its cleanup patch; an
                // element left empty here erased the balloon and drew nothing back. The element
                // is copied rather than rebuilt from `translated_text` because a hand edit lives
                // only on the element (the editor never writes it back to the region), and the
                // newest one wins, so a region redo overlay beats the layer under it.
                let carried: Option<Uuid> = if produced || shown_layer_ids.is_empty() {
                    None
                } else {
                    sqlx::query_scalar(
                        "SELECT le.id FROM layer_elements le JOIN layers l ON l.id = le.layer_id \
                         WHERE le.region_id = $1 AND le.layer_id = ANY($2) \
                         ORDER BY l.z_order DESC LIMIT 1",
                    )
                    .bind(region_id)
                    .bind(&shown_layer_ids)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?
                };
                if let Some(previous) = carried {
                    // A cleanup_review region still waits for vision QA, as in the arms above.
                    sqlx::query(
                        "INSERT INTO layer_elements (id, layer_id, region_id, auto_size, background_color, \
                         box_shape, edited_at, font, font_style, font_weight, is_manually_edited, mask_polygon, \
                         max_height, max_width, overflow, rotation, size, text, text_color, visible, word_wrap, \
                         x, y, cleanup_ref, opacity, hidden_with_text) \
                         SELECT $1, $2, region_id, auto_size, background_color, box_shape, edited_at, font, \
                         font_style, font_weight, is_manually_edited, \
                         CASE WHEN $4 THEN NULL ELSE mask_polygon END, max_height, max_width, overflow, \
                         rotation, size, text, text_color, COALESCE(visible, FALSE) AND NOT $4, word_wrap, \
                         x, y, cleanup_ref, opacity, hidden_with_text \
                         FROM layer_elements WHERE id = $3",
                    )
                    .bind(Uuid::new_v4())
                    .bind(layer_id)
                    .bind(previous)
                    .bind(uncertain)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| e.to_string())?;
                    continue;
                }
                let box_geom = grow_into_safe_text(
                    text_box_for(&state.pool, region).await,
                    region,
                    &page_regions,
                    &neighbour_boxes,
                );
                // visible = !failed. The worker reports a region it could not translate as
                // translationFailed:true with a null translatedText, having already tried the
                // batch, a retry pass and a per-region fallback. Creating that element visible
                // anyway gave it a mask_polygon and no text, so it erased the artwork and drew
                // nothing back -- the empty bubble. The flag was read and written onto
                // ocr_regions but never consulted here.
                sqlx::query(
                    "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, auto_size, font, font_weight, \
                     background_color, text_color, box_shape, mask_polygon, word_wrap, rotation, layer_id, region_id) \
                     VALUES ($1,$2,$3,$4,$5,$6,$7,TRUE,'Comic Neue','bold',$8,$9,$10,$11,TRUE,$12,$13,$14)",
                )
                .bind(Uuid::new_v4())
                .bind(&translated_text)
                .bind(box_geom.x)
                .bind(box_geom.y)
                .bind(box_geom.w)
                .bind(box_geom.h)
                .bind(!failed && !uncertain)
                .bind(&region.background_color)
                .bind(contrasting_text_color(region.background_color.as_deref()))
                // AUDIT-R19 (tracker R2): the shape says what was *found*, not what the layout
                // classifier guessed. A detected container -- YOLO balloon or a contour the
                // fallback found -- is elliptical/contour-based; free-standing text, whose only
                // geometry is its bbox, is a rectangle, whatever `region_type` says. A turned region's
                // box is the tight box along its text, so it is a rectangle too (E2).
                .bind(if has_detected_bubble(region) && turned_text_area(region).is_none() {
                    "elliptical"
                } else {
                    "rectangular"
                })
                .bind(if uncertain { None } else { region.mask_polygon.clone() })
                .bind(element_rotation(region))
                .bind(layer_id)
                .bind(region_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            }
            (Some(element), None) => {
                sqlx::query(
                    "UPDATE layer_elements SET \
                       text = CASE WHEN $4 THEN $2 ELSE text END, \
                       visible = CASE WHEN $4 THEN $3 \
                                      WHEN text IS NOT NULL AND text <> '' THEN visible \
                                      ELSE FALSE END \
                     WHERE id=$1",
                )
                .bind(element.id)
                .bind(&translated_text)
                .bind(!failed)
                .bind(produced)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            }
            (None, None) => {}
        }
    }
    // The layer edits and the revision they produce commit together (page_freshness), then the
    // render is queued from that snapshot. A page-less image has nothing to snapshot and gets no
    // render: there is no Pillow path to fall back to any more (tracker R1).
    let Some(page) = page.as_ref() else {
        tx.commit().await.map_err(|e| e.to_string())?;
        tracing::warn!("translation callback for image {image_id} has no page; nothing to render");
        return Ok(());
    };
    add_untranslated_region_rows(&mut tx, page.id, layer_id).await?;
    let snapshot =
        crate::page_scene_builder::snapshot_pipeline_scene(state, &mut tx, page.id).await;
    tx.commit().await.map_err(|e| e.to_string())?;
    match snapshot {
        Ok(_) => enqueue_snapshot_render(state, page.id, json!({})).await,
        Err(err) => tracing::error!(
            "Could not snapshot page {} after translation: {err}",
            page.id
        ),
    }
    Ok(())
}

/// Queues an immutable render of the page's current snapshot with the given job flags, logging
/// rather than failing the callback when the queue refuses: the snapshot is already committed and
/// the debounce poller will pick the page up.
async fn enqueue_snapshot_render(state: &AppState, page_id: Uuid, flags: Value) {
    let page: Option<Page> = sqlx::query_as("SELECT * FROM pages WHERE id = $1")
        .bind(page_id)
        .fetch_optional(&state.pool)
        .await
        .unwrap_or(None);
    let Some(page) = page else {
        tracing::error!("Cannot queue render: page {page_id} vanished after its snapshot");
        return;
    };
    let mut extra = flags.as_object().cloned().unwrap_or_default();
    // A pipeline render may shrink a colliding text box once (#182, overlap_shrink); editor renders never.
    extra.insert("overlapShrink".into(), json!(true));
    match crate::jobs::recovery::enqueue_current_snapshot_render(state, &page, extra).await {
        Ok(true) => tracing::info!(
            "Queued immutable render for page {page_id} revision {}",
            page.scene_revision
        ),
        Ok(false) => tracing::info!(
            "Page {page_id} revision {} already has a render queued or done; not re-queuing",
            page.scene_revision
        ),
        Err(err) => tracing::error!("Could not queue render for page {page_id}: {err}"),
    }
}

fn falsy(value: &Value) -> bool {
    matches!(value, Value::Bool(true))
        || value
            .as_str()
            .map(|s| s.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
}

/// Re-render a page whose layers QA has just changed, marked so it does not re-enter QA.
///
/// AUDIT-B12. The pipeline renders *before* it runs QA, so without this every QA verdict lands
/// after the only render the page gets. `finalPass` is what stops `handle_render_callback` queuing
/// QA off the back of it, which would be a render/QA loop with no ceiling.
/// `completes_pipeline` decides who gets to say the page is done. On the terminal QA path the
/// answer is this render, not the QA callback — see `handle_render_callback`. On the manual-review
/// path nothing is complete, so the render happens but claims nothing.
async fn enqueue_final_pass_render(
    state: &AppState,
    image_id: Uuid,
    page_id: Option<Uuid>,
    completes_pipeline: bool,
) {
    tracing::info!("QA changed layers for image {image_id}; re-rendering so the export matches");
    let page_id = match page_id {
        Some(id) => Some(id),
        None => sqlx::query_scalar::<_, Uuid>("SELECT id FROM pages WHERE image_id = $1 LIMIT 1")
            .bind(image_id)
            .fetch_optional(&state.pool)
            .await
            .unwrap_or(None),
    };
    let Some(page_id) = page_id else {
        tracing::error!("QA final-pass render for image {image_id}: no page to snapshot");
        return;
    };
    // QA's layer edits were committed by their own routes; snapshot what is there now.
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::error!(
                "Could not open transaction for final-pass snapshot of {page_id}: {err}"
            );
            return;
        }
    };
    let snapshot =
        crate::page_scene_builder::snapshot_pipeline_scene(state, &mut tx, page_id).await;
    let (snapshot, _) = match snapshot {
        Ok(snapshot) => snapshot,
        Err(err) => {
            tracing::error!("Could not snapshot page {page_id} for QA final pass: {err}");
            return;
        }
    };
    // Keep the final-pass intent beside its exact snapshot before dispatch. Recovery must not
    // turn this into a new QA cycle, or claim success on a review-required page.
    if let Ok(identity) = CALLBACK_IDENTITY.try_with(Clone::clone) {
        let intent = json!({"pageRevision": snapshot.revision,
            "logicalSceneSha256": snapshot.logical_scene_sha256,
            "finalPass": true, "completesPipeline": completes_pipeline});
        if let Err(err) = sqlx::query("UPDATE jobs SET payload=(COALESCE(payload::jsonb, '{}'::jsonb) || jsonb_build_object('requiredRender', $2::jsonb))::text WHERE id=$1")
            .bind(&identity.job_id).bind(intent).execute(&mut *tx).await {
            tracing::error!("Could not persist final-pass intent for {page_id}: {err}");
            return;
        }
    }
    if let Err(err) = tx.commit().await {
        tracing::error!("Could not commit final-pass snapshot of {page_id}: {err}");
        return;
    }
    enqueue_snapshot_render(
        state,
        page_id,
        json!({ "finalPass": true, "completesPipeline": completes_pipeline }),
    )
    .await;
}

/// Re-render a page after its late patches (`queue_late_patches`) landed, as a final pass so it
/// does not queue QA again. It claims nothing: the QA callback already finished the pipeline.
pub async fn render_after_late_patch(state: &AppState, image_id: Uuid, page_id: Uuid) {
    enqueue_final_pass_render(state, image_id, Some(page_id), false).await;
}

/// The render-job payload key that marks a render a person's edit asked for: the debounce sweep's
/// and Render now's. The pipeline's own renders (after a page translation, QA's final pass, a late
/// patch, the overlap shrink) never carry it.
///
/// A render with it does not queue QA. Resolving a finding in the Reader (accept, keep the
/// original, mask, delete, a region redo or a merge) is the person's decision; running QA again
/// off the re-render undid it and, on a failed verdict, re-translated the whole page. Ten pages of
/// one chapter were re-translated that way in seven minutes of review (user review, 2026-12-15).
/// QA runs again when the person re-translates the page.
pub const EDIT_RENDER_FLAG: &str = "fromEdit";

/// The flags a render job carries in its stored payload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RenderJobFlags {
    final_pass: bool,
    completes_pipeline: bool,
    from_edit: bool,
}

/// [`RenderJobFlags`] for a render job, read from its stored payload.
///
/// Read from the job row rather than threaded through the callback, because the worker's render
/// callback does not echo the payload back. A job that cannot be resolved reads as all false,
/// which keeps the pre-existing behaviour (run QA, notify from the QA callback) for every job that
/// predates these flags.
async fn render_job_flags(state: &AppState, job_id: Option<&str>) -> RenderJobFlags {
    let Some(job_id) = job_id else {
        return RenderJobFlags::default();
    };
    let payload: Option<String> = sqlx::query_scalar("SELECT payload FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    let Some(value) = payload.and_then(|raw| serde_json::from_str::<Value>(&raw).ok()) else {
        return RenderJobFlags::default();
    };
    render_flags_of(&value)
}

fn render_flags_of(payload: &Value) -> RenderJobFlags {
    let flag = |key: &str| payload.get(key).and_then(Value::as_bool).unwrap_or(false);
    RenderJobFlags {
        final_pass: flag("finalPass"),
        completes_pipeline: flag("completesPipeline"),
        from_edit: flag(EDIT_RENDER_FLAG),
    }
}

/// Result of applying a render callback.
///
/// `artifact_current` is deliberately separate from pipeline completion: an old callback may be
/// valid for its job but must never make a newer revision appear rendered.
#[derive(Debug, Clone, Copy, Default)]
pub struct RenderCallbackOutcome {
    pub completes_pipeline: bool,
    pub artifact_current: bool,
}

/// Immutable storage path for one render result. The output hash makes retries append-only even
/// when a renderer produces different bytes for the same logical input.
pub fn rendered_artifact_path(
    page_id: Uuid,
    revision: i32,
    logical_scene_sha256: &str,
    rendered_png_sha256: &str,
) -> String {
    format!(
        "rendered/revisions/{page_id}/{revision}/{logical_scene_sha256}/{rendered_png_sha256}.png"
    )
}

/// Render callback: copy a render result into immutable storage, then advance the current pointer
/// only when the job's revision and logical digest still equal the page's current snapshot.
///
/// A missing ledger is an old pipeline callback. It can still drive its legacy QA flow, but it
/// cannot stamp an image or page rendered because it has no immutable input/output identity.
/// `(layer_element id, font px)` for every `text-<uuid>` object in a renderer layout array
/// (`[{object_id, font_size, lines: [...]}, ...]`, see services/page-renderer static-entry).
pub fn resolved_font_sizes(layout: &Value) -> Vec<(Uuid, f64)> {
    layout
        .as_array()
        .map(|objects| {
            objects
                .iter()
                .filter_map(|object| {
                    let id = object
                        .get("object_id")
                        .or_else(|| object.get("objectId"))
                        .and_then(Value::as_str)?
                        .strip_prefix("text-")?;
                    let font_size = object
                        .get("font_size")
                        .or_else(|| object.get("fontSize"))
                        .and_then(Value::as_f64)
                        .filter(|px| px.is_finite() && *px > 0.0)?;
                    Some((Uuid::parse_str(id).ok()?, font_size))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Read only the content-addressed output owned by this job attempt. Never resolve a mutable
/// image-level staging key: another render can overwrite it before this callback arrives.
pub async fn verify_job_artifact(
    state: &AppState,
    image_id: Uuid,
    identity: &CallbackIdentity,
    artifact: &Value,
) -> Result<Vec<u8>, String> {
    let digest = artifact
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or("render artifact requires a SHA-256 digest")?;
    let expected_path = format!(
        "rendered/{image_id}/jobs/{}/attempts/{}/{digest}.png",
        identity.job_id, identity.attempt
    );
    if artifact.get("storagePath").and_then(Value::as_str) != Some(expected_path.as_str())
        || artifact.get("contentType").and_then(Value::as_str) != Some("image/png")
    {
        return Err("render artifact does not belong to this job attempt".into());
    }
    let bytes = state
        .storage
        .download_bytes(&expected_path)
        .await
        .ok_or("render artifact unavailable; callback remains retryable")?;
    if artifact.get("byteLength").and_then(Value::as_u64) != Some(bytes.len() as u64)
        || hex::encode(Sha256::digest(&bytes)) != digest
    {
        return Err("render artifact bytes do not match the callback digest/length".into());
    }
    Ok(bytes)
}

/// Whether a page has been worked on by hand: its sticky `hand_edited_at`
/// (`page_freshness::advance_page_revision_by_hand`), or, for pages edited before that column,
/// an element saved by hand. Such a page is not handed back to machine QA.
pub async fn page_hand_edited(pool: &PgPool, page_id: Uuid) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pages WHERE id = $1 AND hand_edited_at IS NOT NULL) \
         OR EXISTS (SELECT 1 FROM layer_elements WHERE is_manually_edited = TRUE \
                    AND layer_id IN (SELECT id FROM layers WHERE page_id = $1))",
    )
    .bind(page_id)
    .fetch_one(pool)
    .await
    .unwrap_or(false)
}

pub async fn handle_render_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    page_id: Option<Uuid>,
    diagnostics: Value,
    layout: Value,
    reported_artifact: Value,
) -> Result<RenderCallbackOutcome, String> {
    let mut tx = state.pool.begin().await.map_err(|err| err.to_string())?;
    if !claim_callback_tx(&mut tx, job_id, image_id, "render")
        .await
        .map_err(|err| err.to_string())?
        .is_claimed()
    {
        tx.rollback().await.map_err(|err| err.to_string())?;
        return Ok(RenderCallbackOutcome::default());
    }
    let identity = CALLBACK_IDENTITY
        .try_with(Clone::clone)
        .map_err(|err| err.to_string())?;
    let ledger: Option<(Uuid, i32, String)> = match job_id.filter(|id| !id.is_empty()) {
        Some(job_id) => sqlx::query_as(
            "SELECT page_id, page_revision, logical_scene_sha256 \
             FROM page_render_jobs WHERE job_id = $1",
        )
        .bind(job_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(|err| err.to_string())?,
        None => None,
    };

    let artifact = if let Some((ledger_page_id, revision, logical_scene_sha256)) = &ledger {
        if page_id.is_some_and(|reported| reported != *ledger_page_id) {
            return Err(format!(
                "render job belongs to page {ledger_page_id}, not reported page {}",
                page_id.unwrap()
            ));
        }
        let bytes = verify_job_artifact(state, image_id, &identity, &reported_artifact).await?;
        let rendered_png_sha256 = hex::encode(Sha256::digest(&bytes));
        let storage_path = rendered_artifact_path(
            *ledger_page_id,
            *revision,
            logical_scene_sha256,
            &rendered_png_sha256,
        );
        if !state.storage.exists(&storage_path).await {
            state
                .storage
                .upload_bytes(&storage_path, bytes, "image/png")
                .await
                .map_err(|err| err.to_string())?;
        }
        Some((storage_path, rendered_png_sha256))
    } else {
        None
    };

    let qa_render_binding = ledger.as_ref().zip(artifact.as_ref()).map(
        |((_, revision, logical_sha), (path, png_sha))| {
            json!({
                "pageRevision": revision, "logicalSceneSha256": logical_sha, "renderJobId": job_id,
                "renderArtifact": {"storagePath": path, "sha256": png_sha,
                    "byteLength": reported_artifact["byteLength"], "contentType": "image/png"}
            })
        },
    );
    let mut artifact_current = false;
    if let (
        Some((ledger_page_id, revision, logical_scene_sha256)),
        Some((storage_path, png_sha256)),
    ) = (ledger, artifact)
    {
        let persisted = sqlx::query(
            "UPDATE page_render_jobs \
             SET rendered_png_sha256 = $2, rendered_png_storage_path = $3, diagnostics_json = $4, \
                 layout_json = $5, status = 'succeeded', completed_at = now() \
             WHERE job_id = $1 AND status IN ('queued', 'running')",
        )
        .bind(job_id.expect("ledger requires job id"))
        .bind(&png_sha256)
        .bind(&storage_path)
        .bind(&diagnostics)
        .bind(&layout)
        .execute(&mut *tx)
        .await
        .map_err(|err| err.to_string())?;

        if persisted.rows_affected() > 0 {
            let pointer = sqlx::query(
                "UPDATE pages SET current_render_job_id = $1, last_rendered_at = now() \
                 WHERE id = $2 AND scene_revision = $3 \
                   AND EXISTS ( \
                     SELECT 1 FROM page_scene_snapshots \
                     WHERE page_id = $2 AND revision = $3 AND logical_scene_sha256 = $4 \
                   )",
            )
            .bind(job_id.expect("ledger requires job id"))
            .bind(ledger_page_id)
            .bind(revision)
            .bind(logical_scene_sha256)
            .execute(&mut *tx)
            .await
            .map_err(|err| err.to_string())?;
            artifact_current = pointer.rows_affected() > 0;
            if artifact_current {
                // An obsolete layout must never resize elements belonging to the newer scene.
                for (element_id, font_size) in resolved_font_sizes(&layout) {
                    sqlx::query("UPDATE layer_elements SET size = $2 WHERE id = $1 AND COALESCE(auto_size, TRUE) = TRUE AND layer_id IN (SELECT id FROM layers WHERE page_id=$3)")
                        .bind(element_id).bind(font_size).bind(ledger_page_id)
                        .execute(&mut *tx).await.map_err(|err| err.to_string())?;
                }
            }
        }
    }
    tx.commit().await.map_err(|err| err.to_string())?;

    if !artifact_current {
        // Accepted historical output is retained for diagnosis, but cannot judge/advance a new scene.
        return Ok(RenderCallbackOutcome::default());
    }
    if crate::overlap_shrink::after_render(state, job_id, &layout).await {
        // #182 shrank a colliding text box and queued the page's next render, carrying this job's QA
        // intent; that render queues QA or completes the pipeline, not this one.
        return Ok(RenderCallbackOutcome {
            completes_pipeline: false,
            artifact_current,
        });
    }

    let pages: Vec<Page> = match page_id {
        Some(page_id) => sqlx::query_as("SELECT * FROM pages WHERE id = $1")
            .bind(page_id)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect(),
        None => sqlx::query_as("SELECT * FROM pages WHERE image_id = $1")
            .bind(image_id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| e.to_string())?,
    };

    let mut manual_changes_done = false;
    for page in &pages {
        if page_hand_edited(&state.pool, page.id).await {
            manual_changes_done = true;
            break;
        }
    }

    let flags = render_job_flags(state, job_id).await;
    let (is_final_pass, completes_pipeline) = (flags.final_pass, flags.completes_pipeline);
    if is_final_pass {
        tracing::info!(
            "Received Render callback for image: {image_id}. This was QA's own re-render; not re-running QA."
        );
        if let Some(redis) = &state.redis {
            let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
        }
    } else if flags.from_edit {
        tracing::info!(
            "Received Render callback for image: {image_id}. It follows an edit or a review \
             decision; not running QA."
        );
        if let Some(redis) = &state.redis {
            let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
        }
    } else if manual_changes_done {
        tracing::info!(
            "Received Render callback for image: {image_id}. Skipping QA as manual edits exist."
        );
        if let Some(redis) = &state.redis {
            let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
        }
    } else {
        tracing::info!("Received Render callback for image: {image_id}. Enqueuing QA job...");
        let qa_page_id = page_id.or_else(|| pages.first().map(|p| p.id));
        let retries = qa_retry_count(state, image_id, qa_page_id).await;
        enqueue_job_directly(
            state,
            "qa",
            image_id,
            qa_page_id,
            None,
            "normal",
            move |job| {
                job.insert("qaPass".into(), json!(retries + 1));
                if let Some(Value::Object(binding)) = qa_render_binding {
                    job.extend(binding);
                }
            },
        )
        .await;
    }
    Ok(RenderCallbackOutcome {
        completes_pipeline: is_final_pass && completes_pipeline && artifact_current,
        artifact_current,
    })
}

/// QA retries are counted per PAGE when known (two chapters sharing a duplicated image
/// must not consume each other's retry budget), per image otherwise.
/// QA retries are counted per PAGE when known (two chapters sharing a duplicated image
/// must not consume each other's retry budget), per image otherwise.
fn qa_retry_key(image_id: Uuid, page_id: Option<Uuid>) -> String {
    match page_id {
        Some(page_id) => format!("page:qa:retries:{page_id}"),
        None => format!("image:qa:retries:{image_id}"),
    }
}

async fn qa_retry_count(state: &AppState, image_id: Uuid, page_id: Option<Uuid>) -> i64 {
    let key = qa_retry_key(image_id, page_id);
    match &state.redis {
        Some(redis) => redis
            .get(&key)
            .await
            .ok()
            .flatten()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0),
        None => 0,
    }
}

/// QA Re-OCR callback: write corrected text back, then retry translation with the new OCR.
pub async fn handle_qa_re_ocr_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
    results: &[Value],
    cost: Option<&Value>,
) -> Result<(), String> {
    tracing::info!(
        "Received QA Re-OCR callback for image: {} with {} results",
        image_id,
        results.len()
    );

    if !claim_callback(state, job_id, image_id, "qa-re-ocr").await {
        return Ok(());
    }

    for r in results {
        let Some(region_id) = r
            .get("regionId")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        // Blank is not a reading. COALESCE below guards NULL only, so "" replaced the source
        // text with nothing and stamped the region re_ocr_completed over it -- a re-OCR that
        // found no glyphs, or a model that declined and answered with an empty string, erased
        // what the first pass had read.
        let text = r
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let confidence = r.get("confidence").and_then(|v| v.as_f64());
        let language = r.get("detectedLanguage").and_then(|v| v.as_str());
        let _ = sqlx::query(
            "UPDATE ocr_regions SET text=COALESCE($2,text), confidence=$3, detected_language=COALESCE($4,detected_language), qa_status='re_ocr_completed' WHERE id=$1",
        )
        .bind(region_id)
        .bind(text)
        .bind(confidence)
        .bind(language)
        .execute(&state.pool)
        .await;
    }

    // The worker attaches this (qa_re_ocr.py), and until now the handler took the callback and
    // dropped the spend on the floor — a cloud re-OCR cost real money and left no row behind.
    if let Some(cost) = cost.filter(|c| !c.is_null()) {
        save_job_costs(state, image_id, job_id, cost).await;
    }

    tracing::info!("QA Re-OCR complete for image {image_id}. Enqueuing translation job...");
    let reocr_page = resolve_page_for_callback(&state.pool, image_id, callback_page_id).await;
    if let Some(redis) = &state.redis {
        let _ = redis
            .set_ex(
                &format!("image:translation:reason:{image_id}"),
                "qa-re-ocr",
                REDO_REASON_TTL_SECS,
            )
            .await;
    }
    enqueue_job_directly(
        state,
        "translation",
        image_id,
        reocr_page.map(|p| p.id),
        None,
        "normal",
        |_| {},
    )
    .await;
    Ok(())
}

/// Hybrid QA first pass (LLM): apply direct fixes / SFX rejections, then fix layer
/// visibility so exactly the newest translation layer shows.
/// Applies the LLM first pass's fixes and layer visibility, then snapshots the page and returns
/// the immutable render payload the worker draws through the browser renderer for its VLM check.
/// `None` when the image has no page (nothing to render).
pub async fn prepare_hybrid_qa(
    state: &AppState,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
    qa_results: &[Value],
) -> Result<Option<Value>, String> {
    tracing::info!(
        "Preparing hybrid QA for image: {image_id} with {} LLM first pass results",
        qa_results.len()
    );

    let hybrid_page = resolve_page_for_callback(&state.pool, image_id, callback_page_id).await;
    let Some(page) = &hybrid_page else {
        return Ok(None);
    };

    // Latest translation layer by z_order (Java compared zOrder for the same purpose).
    let layers: Vec<Layer> = sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
        .bind(page.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?;
    // Skips redo overlays: QA hides everything but the layer it picks, so choosing a one-element
    // overlay would blank every other bubble on the page and leave direct fixes with no element to
    // land on.
    let latest_translation = latest_complete_layer(&layers, "translation").map(|l| l.id);

    for r in qa_results {
        let Some(region_id) = r
            .get("regionId")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let status = r.get("qaStatus").and_then(|v| v.as_str());
        let score = r.get("qaScore").and_then(|v| v.as_f64());
        let feedback = r.get("qaFeedback").and_then(|v| v.as_str());

        if status
            .map(|s| s.eq_ignore_ascii_case("direct_fix"))
            .unwrap_or(false)
            && r.get("directFix").is_some()
        {
            match usable_direct_fix(r) {
                Some((corrected, font_size)) => {
                    let fixed = apply_direct_fix(
                        state,
                        region_id,
                        latest_translation,
                        corrected,
                        font_size,
                    )
                    .await;
                    // direct_fix lands as "fixed" (Java overwrote the status after fixing) -- but
                    // only when the correction actually reached an element. Stamping "fixed" over
                    // a write that did not happen is what let the dropped-bubble bug stay
                    // invisible.
                    let _ = sqlx::query(
                        "UPDATE ocr_regions SET qa_status=$4, qa_score=$2, qa_feedback=$3 WHERE id=$1",
                    )
                    .bind(region_id)
                    .bind(score)
                    .bind(feedback)
                    .bind(if fixed { "fixed" } else { "failed" })
                    .execute(&state.pool)
                    .await;
                }
                None => {
                    // Score and feedback are recorded; the status is left as it was, because this
                    // pass produced no verdict for the region.
                    tracing::warn!(
                        "QA direct_fix for region {region_id} carried nothing to apply; leaving \
                         its status as it was rather than marking it failed"
                    );
                    let _ = sqlx::query(
                        "UPDATE ocr_regions SET qa_score=$2, qa_feedback=$3 WHERE id=$1",
                    )
                    .bind(region_id)
                    .bind(score)
                    .bind(feedback)
                    .execute(&state.pool)
                    .await;
                }
            }
        } else if status
            .map(|s| s.eq_ignore_ascii_case("reject_sfx"))
            .unwrap_or(false)
        {
            hide_translation_elements(state, region_id, latest_translation).await;
            let _ = sqlx::query(
                "UPDATE ocr_regions SET qa_status=$2, qa_score=$3, qa_feedback=$4 WHERE id=$1",
            )
            .bind(region_id)
            .bind(status)
            .bind(score)
            .bind(feedback)
            .execute(&state.pool)
            .await;
        } else {
            let _ = sqlx::query(
                "UPDATE ocr_regions SET qa_status=$2, qa_score=$3, qa_feedback=$4 WHERE id=$1",
            )
            .bind(region_id)
            .bind(status)
            .bind(score)
            .bind(feedback)
            .execute(&state.pool)
            .await;
        }
    }

    // Visibility sweep: newest translation visible, OCR hidden, SFX visible, others kept.
    for layer in &layers {
        // Redo overlays are left exactly as the editor left them. An overlay is paired with the
        // element it superseded — that element is flagged invisible and only
        // `sync_superseded_elements` gives it back — so flipping the layer here would blank the
        // redone bubble instead of reverting it. A stale overlay is not a worry: a fresh full
        // translation pass already hides same-language layers, overlays included, before QA runs.
        let should_be_visible = if is_redo_overlay(layer) {
            layer.visible.unwrap_or(true)
        } else if layer.layer_type.eq_ignore_ascii_case("translation") {
            latest_translation == Some(layer.id)
        } else if layer.layer_type.eq_ignore_ascii_case("ocr") {
            false
        } else if layer.layer_type.eq_ignore_ascii_case("sfx") {
            true
        } else {
            layer.visible.unwrap_or(true)
        };
        if layer.visible.unwrap_or(true) != should_be_visible {
            let _ = sqlx::query("UPDATE layers SET visible=$2 WHERE id=$1")
                .bind(layer.id)
                .bind(should_be_visible)
                .execute(&state.pool)
                .await;
        }
    }
    crate::page_scene_builder::snapshot_render_payload(state, page.id, image_id)
        .await
        .map(Some)
}

/// Picks the single translation layer QA may change for this region.
///
/// A visible overlay layer is not enough. Older overlays stay visible as layers while their
/// elements are hidden by newer redos. Select the topmost overlay whose element is rendering,
/// then fall back to the newest complete translation layer.
async fn qa_may_edit(
    state: &AppState,
    region_id: Uuid,
    latest_translation: Option<Uuid>,
) -> Option<Uuid> {
    let active_overlay: Option<Uuid> = sqlx::query_scalar(
        "SELECT l.id FROM layers l JOIN layer_elements e ON e.layer_id = l.id \
         WHERE e.region_id = $1 \
           AND l.type ILIKE 'translation' \
           AND COALESCE(l.visible, TRUE) = TRUE \
           AND e.visible IS TRUE \
           AND l.metadata_json->>'overlay' = 'true' \
         ORDER BY l.z_order DESC LIMIT 1",
    )
    .bind(region_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    if active_overlay.is_some() {
        return active_overlay;
    }

    if latest_translation.is_some() {
        return latest_translation;
    }

    sqlx::query_scalar(
        "SELECT l.id FROM layers l JOIN layer_elements e ON e.layer_id = l.id \
         WHERE e.region_id = $1 \
           AND l.type ILIKE 'translation' \
           AND l.metadata_json->>'overlay' IS DISTINCT FROM 'true' \
         ORDER BY l.z_order DESC LIMIT 1",
    )
    .bind(region_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten()
}

/// The usable part of a `directFix`, or `None` when it carries nothing to apply.
///
/// A verdict with neither replacement text nor a font size is not a correction, and the region it
/// names was not judged -- so it must not be stamped `failed` either. `failed` feeds the page's
/// open-region set, which is what sends a page to manual review, so stamping it would let a
/// model's unwillingness stand as a verdict on the artwork. That is the thing a refusal is least
/// able to tell us: another model usually corrects the same region without complaint.
///
/// Kept separate from `apply_direct_fix` returning false, which means the correction *was*
/// usable and the write still did not land -- a real failure, and one worth flagging.
fn usable_direct_fix(result: &Value) -> Option<(Option<String>, Option<f64>)> {
    let direct_fix = result.get("directFix")?;
    let corrected = direct_fix
        .get("correctedText")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    let font_size = direct_fix.get("suggestedFontSize").and_then(|v| v.as_f64());
    if corrected.is_none() && font_size.is_none() {
        return None;
    }
    Some((corrected, font_size))
}

async fn apply_direct_fix(
    state: &AppState,
    region_id: Uuid,
    latest_translation: Option<Uuid>,
    corrected_text: Option<String>,
    font_size: Option<f64>,
) -> bool {
    // A correction that is empty or only whitespace is not a correction. COALESCE guards NULL
    // only, so " " used to be written straight through -- to the element *and* to
    // ocr_regions.translated_text, erasing a good translation in both places. The mask has
    // already taken the artwork out from under it, so the page then renders an empty bubble.
    //
    // This is the shape a model produces when it declines a region but still fills the schema it
    // was given: the verdict arrives complete, with nothing in it. The worker screens refusal
    // prose out of correctedText before sending, but a blank is not prose and "the worker checked"
    // is not a guarantee the backend should rest on -- a verdict is an instruction from outside.
    let corrected_text = corrected_text.filter(|text| !text.trim().is_empty());
    if corrected_text.is_none() && font_size.is_none() {
        tracing::warn!(
            "QA direct_fix for region {region_id} carried neither usable text nor a font size; \
             keeping what the page already had"
        );
        return false;
    }
    let Some(layer_id) = qa_may_edit(state, region_id, latest_translation).await else {
        tracing::warn!(
            "QA direct_fix for region {region_id} matched no translation element — \
             the correction was not applied"
        );
        return false;
    };
    let applied = sqlx::query(
        "UPDATE layer_elements SET text=COALESCE($3,text), size=COALESCE($4,size) \
         WHERE region_id=$1 AND layer_id=$2",
    )
    .bind(region_id)
    .bind(layer_id)
    .bind(corrected_text.as_deref())
    .bind(font_size)
    .execute(&state.pool)
    .await
    .map(|result| result.rows_affected())
    .unwrap_or(0);
    if applied == 0 {
        tracing::warn!(
            "QA direct_fix for region {region_id} found layer {layer_id}, but no element was updated"
        );
        return false;
    }
    if corrected_text.is_some() {
        // Clearing the failure reason too: a correction that lands is an attempt that produced
        // text, so a "the model refused" left from an earlier attempt is now stale.
        let _ = sqlx::query(
            "UPDATE ocr_regions SET translated_text=$2, translation_failure_reason=NULL, \
             translation_refusal_detail=NULL WHERE id=$1",
        )
        .bind(region_id)
        .bind(corrected_text)
        .execute(&state.pool)
        .await;
    }
    true
}

/// Hide typeset text for a region QA judged a sound effect. Hidden, not deleted: an
/// editor may disagree, and the renderer skips invisible elements anyway.
pub async fn hide_translation_elements(
    state: &AppState,
    region_id: Uuid,
    latest_translation: Option<Uuid>,
) {
    let Some(layer_id) = qa_may_edit(state, region_id, latest_translation).await else {
        return;
    };
    let hidden =
        sqlx::query("UPDATE layer_elements SET visible=FALSE WHERE region_id=$1 AND layer_id=$2")
            .bind(region_id)
            .bind(layer_id)
            .execute(&state.pool)
            .await
            .map(|result| result.rows_affected())
            .unwrap_or(0);
    tracing::info!(
        "QA rejected region {region_id} as SFX, hiding {hidden} element(s) on layer {layer_id}"
    );
}

/// Records a redone region as a one-element layer stacked on top, and hides the element it
/// supersedes so the same bubble is not drawn twice.
///
/// Region redo was the one destructive step in a system that otherwise versions everything by
/// layer: a full re-run inserts fresh regions and a new layer, while a redo overwrote
/// `ocr_regions` and the visible layer element in place, so the previous read was simply gone.
/// Losing it is the opposite of what the editor is for.
///
/// An overlay rather than a full copy because every renderer already composites — `render.py`
/// filters elements on `layerVisible` instead of picking a layer, and the reader and the canvas
/// export both iterate every visible layer — so one small layer on top is enough. It also keeps N
/// redos to N small layers instead of N full copies whose visibility has to be reconciled, and
/// they flatten on export for free.
///
/// Returns the new layer's id, or None when there is nothing to supersede (a region with no
/// visible element of this type yet — in that case the in-place write is all there is to do).
pub async fn create_region_redo_overlay(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    region_id: Uuid,
    new_text: Option<&str>,
    layer_type: &str,
    job_id: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let target_language: Option<String> = if layer_type.eq_ignore_ascii_case("translation") {
        sqlx::query_scalar(
            "SELECT COALESCE( \
               (SELECT payload::jsonb->>'targetLanguage' FROM jobs WHERE id = $1), \
               (SELECT s.target_language FROM ocr_regions r \
                JOIN pages p ON p.id = r.page_id \
                JOIN chapters c ON c.id = p.chapter_id \
                JOIN series s ON s.id = c.series_id WHERE r.id = $2) \
             )",
        )
        .bind(job_id)
        .bind(region_id)
        .fetch_one(&mut **tx)
        .await?
    } else {
        None
    };

    // The element being superseded, topmost first. It supplies the geometry and styling the
    // overlay has to reproduce exactly, or the redone bubble would be typeset unlike the one it
    // replaces.
    //
    // Never filtered to visible-only: a bubble is resolved through the region it belongs to, so
    // whichever layers happen to be hidden or stacked over each other cannot change which region a
    // redo lands on. Requiring `visible = TRUE` meant a redo silently did nothing once the user had
    // toggled the layer off — or, on a second redo, once the first had hidden what it replaced.
    //
    // But what is *rendering* wins the tie. Ordering by z_order alone can pick a hidden element
    // that sits above a visible one, and then the update below hides something already invisible
    // while the visible stale text stays underneath the new overlay — old and new composited on top
    // of each other. Visible first, then topmost; hidden matches only when nothing is showing.
    let Some(prev): Option<LayerElement> = sqlx::query_as(
        "SELECT e.* FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE e.region_id = $1 AND l.type ILIKE $2 \
           AND ($3::text IS NULL OR LOWER(l.target_language) = LOWER($3)) \
         ORDER BY (e.visible AND l.visible) DESC NULLS LAST, l.z_order DESC LIMIT 1",
    )
    .bind(region_id)
    .bind(layer_type)
    .bind(target_language.as_deref())
    .fetch_optional(&mut **tx)
    .await?
    else {
        // Nothing to supersede — a region with no element of this type yet. Not an error: the
        // in-place write is all there is to do. Distinct from the Err path, which means the write
        // genuinely failed and the caller must not acknowledge the delivery.
        return Ok(None);
    };

    let Some(source_layer): Option<Layer> = sqlx::query_as("SELECT * FROM layers WHERE id = $1")
        .bind(prev.layer_id)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let page_id = source_layer.page_id;

    let next_z: i32 =
        sqlx::query_scalar("SELECT COALESCE(MAX(z_order), -1) + 1 FROM layers WHERE page_id = $1")
            .bind(page_id)
            .fetch_one(&mut **tx)
            .await
            .unwrap_or(0);

    let pretty_type = if layer_type.eq_ignore_ascii_case("translation") {
        "Translation"
    } else {
        "OCR"
    };
    let metadata = json!({
        "layer_name": format!("{pretty_type} (region redo)"),
        // Marks this as a patch, not a full pass. export.rs keeps choosing the full layer as
        // `activeLayer` on the strength of this, because the QA verdict lives in that layer's
        // metadata and an overlay has none.
        "overlay": true,
        "region_id": region_id.to_string(),
        "supersedes_layer": prev.layer_id.to_string(),
        "layer_order": next_z,
        "last_modified": chrono::Utc::now().to_rfc3339(),
    });

    // An OCR overlay starts hidden like every OCR layer (see `handle_ocr_callback`); its element is
    // still the region's current read, which the editor finds whatever the layer's visibility.
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,now())",
    )
    .bind(layer_id)
    .bind(&source_layer.layer_type)
    .bind(&source_layer.target_language)
    .bind(!source_layer.layer_type.eq_ignore_ascii_case("ocr"))
    .bind(next_z)
    .bind(&metadata)
    .bind(page_id)
    .execute(&mut **tx)
    .await?;

    sqlx::query(
        "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, auto_size, \
         font, font_style, font_weight, background_color, text_color, box_shape, mask_polygon, \
         word_wrap, rotation, size, layer_id, region_id) \
         VALUES ($1,$2,$3,$4,$5,$6,TRUE,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)",
    )
    .bind(Uuid::new_v4())
    .bind(new_text)
    .bind(prev.x)
    .bind(prev.y)
    .bind(prev.max_width)
    .bind(prev.max_height)
    .bind(prev.auto_size)
    .bind(&prev.font)
    .bind(&prev.font_style)
    .bind(&prev.font_weight)
    .bind(&prev.background_color)
    .bind(&prev.text_color)
    .bind(&prev.box_shape)
    .bind(&prev.mask_polygon)
    .bind(prev.word_wrap)
    .bind(prev.rotation)
    .bind(prev.size)
    .bind(layer_id)
    .bind(region_id)
    .execute(&mut **tx)
    .await?;

    let hidden: Vec<Uuid> = sqlx::query_scalar(concat!(
        "UPDATE layer_elements SET visible = FALSE \
         WHERE region_id = $1 AND visible = TRUE AND layer_id <> $2 \
           AND layer_id IN ( \
             SELECT l.id FROM layers l WHERE l.type ILIKE $3 AND \
               ($4::text IS NULL OR LOWER(l.target_language) = LOWER($4)) AND ",
        crate::layer_shown!("l"),
        ") RETURNING id",
    ))
    .bind(region_id)
    .bind(layer_id)
    .bind(layer_type)
    .bind(target_language.as_deref())
    .fetch_all(&mut **tx)
    .await?;

    sqlx::query(
        "UPDATE layers SET metadata_json = jsonb_set(metadata_json::jsonb, '{superseded_elements}', $2::jsonb) WHERE id = $1",
    )
    .bind(layer_id)
    .bind(json!(hidden.iter().map(|i| i.to_string()).collect::<Vec<_>>()))
    .execute(&mut **tx)
    .await?;

    tracing::info!(
        "Region {region_id} redo recorded as overlay layer {layer_id} (z={next_z}), superseding element {} on layer {}",
        prev.id,
        prev.layer_id
    );
    Ok(Some(layer_id))
}

type PredecessorRow = (Option<bool>, Uuid, Option<bool>, Option<Value>);

async fn predecessor_elements(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    layer_id: Uuid,
    ids: &[Uuid],
    exposed_only: bool,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut predecessors = Vec::new();
    let mut queue = ids.to_vec();
    let mut seen = Vec::new();
    while let Some(element_id) = queue.pop() {
        if seen.contains(&element_id) {
            continue;
        }
        seen.push(element_id);
        let row: Option<PredecessorRow> = sqlx::query_as(
            "SELECT e.visible, l.id, l.visible, l.metadata_json FROM layer_elements e \
             JOIN layers l ON l.id = e.layer_id WHERE e.id = $1",
        )
        .bind(element_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((element_visible, owning_layer, layer_visible, layer_meta)) = row else {
            continue;
        };
        let is_overlay = layer_meta
            .as_ref()
            .and_then(|meta| meta.get("overlay"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_target = owning_layer != layer_id
            && if is_overlay {
                layer_visible.unwrap_or(false)
                    && (!exposed_only || element_visible.unwrap_or(false))
            } else {
                true
            };
        if is_target {
            predecessors.push(element_id);
            continue;
        }
        if let Some(meta) = layer_meta
            && let Some(list) = meta.get("superseded_elements").and_then(Value::as_array)
        {
            for id in list.iter().filter_map(Value::as_str) {
                if let Ok(id) = Uuid::parse_str(id) {
                    queue.push(id);
                }
            }
        }
    }
    Ok(predecessors)
}

async fn active_overlay_successor(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    layer_id: Uuid,
    region_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH RECURSIVE successor_layers(id) AS ( \
           SELECT candidate.id FROM layers candidate \
           JOIN layer_elements predecessor ON predecessor.layer_id = $1 \
           WHERE candidate.id <> $1 \
             AND candidate.page_id = (SELECT page_id FROM layers WHERE id = $1) \
             AND candidate.metadata_json->>'overlay' = 'true' \
             AND candidate.metadata_json->>'region_id' = $2 \
             AND EXISTS ( \
               SELECT 1 FROM jsonb_array_elements_text( \
                 CASE WHEN jsonb_typeof(candidate.metadata_json->'superseded_elements') = 'array' \
                   THEN candidate.metadata_json->'superseded_elements' ELSE '[]'::jsonb END \
               ) referenced(element_id) \
               WHERE referenced.element_id = predecessor.id::text \
             ) \
           UNION \
           SELECT candidate.id FROM successor_layers previous \
           JOIN layer_elements predecessor ON predecessor.layer_id = previous.id \
           JOIN layers candidate \
             ON candidate.id <> $1 \
            AND candidate.page_id = (SELECT page_id FROM layers WHERE id = $1) \
            AND candidate.metadata_json->>'overlay' = 'true' \
            AND candidate.metadata_json->>'region_id' = $2 \
           WHERE EXISTS ( \
             SELECT 1 FROM jsonb_array_elements_text( \
               CASE WHEN jsonb_typeof(candidate.metadata_json->'superseded_elements') = 'array' \
                 THEN candidate.metadata_json->'superseded_elements' ELSE '[]'::jsonb END \
             ) referenced(element_id) \
             WHERE referenced.element_id = predecessor.id::text \
           ) \
         ) \
         SELECT successor.id FROM successor_layers successor \
         JOIN layers layer ON layer.id = successor.id \
         WHERE layer.visible = TRUE \
           AND EXISTS ( \
             SELECT 1 FROM layer_elements element \
             WHERE element.layer_id = successor.id \
               AND element.region_id = $3 \
               AND element.visible = TRUE \
           ) \
         LIMIT 1",
    )
    .bind(layer_id)
    .bind(region_id.to_string())
    .bind(region_id)
    .fetch_optional(&mut **tx)
    .await
}

/// Keeps a redo overlay and the elements it superseded in step.
///
/// The overlay hides what it replaces so the two do not composite, but that flag lives on the
/// *element*, not on the overlay. Hiding or deleting the overlay therefore left the bubble blank
/// rather than reverting it — the previous reading still in the database and still unreachable.
///
/// `active` is whether the overlay is (about to be) in effect: false when it is being hidden or
/// deleted, true when it is shown again. A no-op for any layer that is not a redo overlay.
///
/// Restoration walks the chain rather than flipping the ids recorded on this layer. Redo twice and
/// the layers chain — base ← A ← B — so standing A down while B is up must not surface the base
/// underneath B, and standing B down afterwards must not stop at A's element when A's own layer is
/// hidden, which would leave the bubble showing nothing at all. Both cases are the same question:
/// what is the newest reading for this region that lives on a layer the user can actually see.
pub async fn sync_superseded_elements(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    layer_id: Uuid,
    active: bool,
) -> Result<(), sqlx::Error> {
    let metadata: Option<Value> =
        sqlx::query_scalar("SELECT metadata_json FROM layers WHERE id = $1")
            .bind(layer_id)
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
    let Some(metadata) = metadata else {
        return Ok(());
    };
    if !metadata
        .get("overlay")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(());
    }
    let ids: Vec<Uuid> = metadata
        .get("superseded_elements")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter_map(|s| Uuid::parse_str(s).ok())
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        return Ok(());
    }

    if active {
        // The recorded element may belong to an overlay that is still hidden. Follow that
        // overlay's history until reaching the element that is currently exposed, then hide it.
        let exposed = predecessor_elements(tx, layer_id, &ids, true).await?;
        if exposed.is_empty() {
            return Ok(());
        }
        sqlx::query("UPDATE layer_elements SET visible = FALSE WHERE id = ANY($1)")
            .bind(&exposed)
            .execute(&mut **tx)
            .await?;
        return Ok(());
    }

    let Some(region_id) = metadata
        .get("region_id")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return Ok(());
    };

    // Walk through hidden overlays, but retain a full-layer predecessor even when its layer is
    // hidden. Its element visibility still has to be restored now so showing that layer later
    // brings the reading back.
    let restore = predecessor_elements(tx, layer_id, &ids, false).await?;

    // Follow the recorded replacement chain. z-order is presentation state that users can reorder;
    // it does not say which overlay superseded which.
    if let Some(successor) = active_overlay_successor(tx, layer_id, region_id).await? {
        tracing::info!(
            "Redo overlay {layer_id} stood down, but overlay {successor} still supersedes region {region_id} — leaving its elements hidden"
        );
        return Ok(());
    }

    if restore.is_empty() {
        return Ok(());
    }
    sqlx::query("UPDATE layer_elements SET visible = TRUE WHERE id = ANY($1)")
        .bind(&restore)
        .execute(&mut **tx)
        .await?;
    tracing::info!(
        "Redo overlay {layer_id} stood down — restored {} element(s) for region {region_id}",
        restore.len()
    );
    Ok(())
}

/// Rewrites overlay history before one layer is deleted.
///
/// A successor records element ids, and deleting their owning layer cascades those elements away.
/// Replace each reference to the deleted layer with that layer's own predecessors so later toggles
/// can still reach the surviving history.
pub async fn relink_overlay_successors(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    layer_id: Uuid,
) -> Result<(), sqlx::Error> {
    let metadata: Option<Value> =
        sqlx::query_scalar("SELECT metadata_json FROM layers WHERE id = $1")
            .bind(layer_id)
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
    let Some(metadata) = metadata else {
        return Ok(());
    };
    if !metadata
        .get("overlay")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Ok(());
    }

    let predecessors: Vec<Uuid> = metadata
        .get("superseded_elements")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .filter_map(|id| Uuid::parse_str(id).ok())
                .collect()
        })
        .unwrap_or_default();
    let owned: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM layer_elements WHERE layer_id = $1")
        .bind(layer_id)
        .fetch_all(&mut **tx)
        .await?;
    if owned.is_empty() {
        return Ok(());
    }

    let successors: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
        "SELECT id, metadata_json FROM layers \
         WHERE id <> $1 \
           AND page_id = (SELECT page_id FROM layers WHERE id = $1) \
           AND metadata_json->>'overlay' = 'true' \
         FOR UPDATE",
    )
    .bind(layer_id)
    .fetch_all(&mut **tx)
    .await?;

    for (successor_id, successor_meta) in successors {
        let Some(mut successor_meta) = successor_meta else {
            continue;
        };
        let Some(recorded) = successor_meta
            .get("superseded_elements")
            .and_then(Value::as_array)
        else {
            continue;
        };
        let mut changed = false;
        let mut rewritten = Vec::new();
        for recorded_id in recorded.iter().filter_map(Value::as_str) {
            let Ok(recorded_id) = Uuid::parse_str(recorded_id) else {
                continue;
            };
            if owned.contains(&recorded_id) {
                changed = true;
                for predecessor in &predecessors {
                    if !rewritten.contains(predecessor) {
                        rewritten.push(*predecessor);
                    }
                }
            } else if !rewritten.contains(&recorded_id) {
                rewritten.push(recorded_id);
            }
        }
        if !changed {
            continue;
        }
        successor_meta["superseded_elements"] =
            json!(rewritten.iter().map(Uuid::to_string).collect::<Vec<_>>());
        if let Some(object) = successor_meta.as_object_mut() {
            object.remove("supersedes_layer");
        }
        sqlx::query("UPDATE layers SET metadata_json = $2 WHERE id = $1")
            .bind(successor_id)
            .bind(successor_meta)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

/// Records an incomplete QA pass on the newest translation layer, which is where the reader and
/// queue read QA status from. No per-region verdict is written: a partial set cannot be trusted.
async fn record_incomplete_qa(
    state: &AppState,
    page: &Page,
    problems: &[String],
    cost: Option<&Value>,
) {
    let newest: Option<Layer> = sqlx::query_as(
        "SELECT * FROM layers WHERE page_id = $1 AND type ILIKE 'translation' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(page.id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();
    let Some(layer) = newest else {
        return;
    };
    let mut metadata = layer
        .metadata_json
        .clone()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut qa = serde_json::Map::new();
    qa.insert("status".into(), json!("incomplete"));
    qa.insert("problems".into(), json!(problems));
    qa.insert("last_qa_at".into(), json!(chrono::Utc::now().to_rfc3339()));
    if let Some(cost) = cost.filter(|c| !c.is_null()) {
        qa.insert("cost".into(), cost.clone());
    }
    metadata.insert("qa".into(), Value::Object(qa));
    let _ = sqlx::query("UPDATE layers SET metadata_json=$2 WHERE id=$1")
        .bind(layer.id)
        .bind(Value::Object(metadata))
        .execute(&state.pool)
        .await;
}

/// The full QA verdict. Returns one of DUPLICATE / MANUAL_REVIEW / RETRIED /
/// COMPLETED_NO_QA / COMPLETED — the controller turns the last two into SSE notifications.
/// Applies vision QA's `uncertainChecks`: what is really inside regions whose cleanup found no
/// glyphs. `not_text` (artwork misread as text), `sfx` (sound effects stay as drawn) and
/// `background_text` (signs, spines, labels) reject the region -- it stays hidden and drops out of review. `dialogue` shows its translation
/// over the untouched source (no plate, no cleanup) and keeps the region flagged for review.
/// A region QA did not answer for keeps its hidden, flagged state. Returns whether a drawn element
/// changed, i.e. whether the page needs its final render.
/// Brings the newest Translation layer's QA summary in line with the regions after a user review
/// action (reject/delete): drops resolved regions from `failed_regions`, recounts
/// `cleanup_review`, and lifts a `manual_review` status that only those regions were holding.
pub async fn refresh_review_summary(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    page_id: Uuid,
) -> Result<(), String> {
    let layer: Option<Layer> = sqlx::query_as(
        "SELECT * FROM layers WHERE page_id = $1 AND type ILIKE 'translation' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(page_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;
    let Some(layer) = layer else { return Ok(()) };
    let mut metadata = layer
        .metadata_json
        .clone()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let Some(mut qa) = metadata.get("qa").and_then(Value::as_object).cloned() else {
        return Ok(());
    };
    let open: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, qa_status FROM ocr_regions WHERE page_id = $1 \
         AND qa_status IN ('failed', 'manual_review', 'cleanup_review')",
    )
    .bind(page_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;
    let open_ids: std::collections::HashSet<String> =
        open.iter().map(|(id, _)| id.to_string()).collect();
    let remaining: Vec<Value> = qa
        .get("failed_regions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry
                .get("regionId")
                .and_then(Value::as_str)
                .is_some_and(|id| open_ids.contains(id))
        })
        .cloned()
        .collect();
    let cleanup_reviews = open.iter().filter(|(_, s)| s == "cleanup_review").count();
    let still_manual = open
        .iter()
        .any(|(_, s)| s == "manual_review" || s == "cleanup_review");
    qa.insert("cleanup_review".into(), json!(cleanup_reviews));
    qa.insert("failed_regions".into(), Value::Array(remaining));
    if qa.get("status").and_then(Value::as_str) == Some("manual_review") && !still_manual {
        let count = |key: &str| qa.get(key).and_then(Value::as_i64).unwrap_or(0);
        let status = if count("failed") > 0 || count("direct_fix") > 0 {
            "partial_pass"
        } else {
            "passed"
        };
        qa.insert("status".into(), json!(status));
        if let Some(name) = metadata.get("layer_name").and_then(Value::as_str) {
            let cleaned = name
                .replace(" (qa-manual-review-needed)", "")
                .replace("qa-manual-review-needed", "");
            let cleaned = cleaned.replace(" ()", "").trim().to_string();
            metadata.insert(
                "layer_name".into(),
                json!(if cleaned.is_empty() {
                    "Translation".to_string()
                } else {
                    cleaned
                }),
            );
        }
    }
    metadata.insert("qa".into(), Value::Object(qa));
    sqlx::query("UPDATE layers SET metadata_json = $2 WHERE id = $1")
        .bind(layer.id)
        .bind(Value::Object(metadata))
        .execute(&mut **tx)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// A failed QA verdict whose only problem is how the English fits its balloon (the worker's
/// `escalation.fitOnly`). It is not retried: a whole-page re-translation lands new text in the
/// same box, and on one chapter 44 of 75 QA findings were fit complaints, each costing up to two
/// re-translations of its page while every later page waited (2026-12-15). A verdict that also
/// asks for a re-OCR, a corrected source or a new reading order is not fit-only.
fn fit_only(verdict: &Value) -> bool {
    let Some(escalation) = verdict.get("escalation") else {
        return false;
    };
    let flag = |key: &str| {
        escalation
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    flag("fitOnly") && !flag("needsReOcr") && !flag("ocrBad") && !flag("orderBad")
}

async fn apply_uncertain_checks(
    state: &AppState,
    accounting: &Value,
    awaiting: &[Uuid],
    latest_translation: Option<Uuid>,
) -> Result<bool, String> {
    let mut changed = false;
    let checks = accounting
        .get("uncertainChecks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for check in &checks {
        let Some(region_id) = check
            .get("regionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        if !awaiting.contains(&region_id) {
            continue;
        }
        let reason = check
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let kind = check.get("kind").and_then(Value::as_str).unwrap_or("");
        let rejected_as = match kind {
            "not_text" => Some("not text"),
            "sfx" => Some("sound effect"),
            "background_text" => Some("background text"),
            _ => None,
        };
        if let Some(label) = rejected_as {
            sqlx::query(
                "UPDATE ocr_regions SET qa_status = 'rejected', qa_feedback = $2 WHERE id = $1",
            )
            .bind(region_id)
            .bind(format!("Rejected by QA ({label}): {reason}"))
            .execute(&state.pool)
            .await
            .map_err(|e| e.to_string())?;
            hide_translation_elements(state, region_id, latest_translation).await;
        } else if kind == "dialogue" {
            sqlx::query("UPDATE ocr_regions SET qa_feedback = $2 WHERE id = $1")
                .bind(region_id)
                .bind(format!(
                    "QA found dialogue the text detector missed: {reason} Translated over the \
                     original lettering; cleanup was not applied. Hide or delete it if it looks wrong."
                ))
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(layer_id) = latest_translation {
                let shown = sqlx::query(
                    "UPDATE layer_elements SET visible = TRUE, mask_polygon = NULL \
                     WHERE layer_id = $1 AND region_id = $2 AND btrim(COALESCE(text, '')) <> '' \
                       AND COALESCE(visible, FALSE) = FALSE",
                )
                .bind(layer_id)
                .bind(region_id)
                .execute(&state.pool)
                .await
                .map_err(|e| e.to_string())?;
                changed |= shown.rows_affected() > 0;
            }
        }
    }
    Ok(changed)
}

pub async fn handle_qa_callback(
    state: &AppState,
    job_id: Option<&str>,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
    qa_results: &[Value],
    cost: Option<&Value>,
    accounting: &Value,
) -> Result<&'static str, String> {
    tracing::info!(
        "Received QA callback for image: {} with {} results",
        image_id,
        qa_results.len()
    );

    if !claim_callback(state, job_id, image_id, "qa").await {
        return Ok("DUPLICATE");
    }

    // OQ-01/OQ-02: decide whether these verdicts may be applied at all before touching anything.
    let Some(checked_page) =
        resolve_page_for_callback(&state.pool, image_id, callback_page_id).await
    else {
        tracing::warn!("QA callback for image {image_id} has no page; not applying verdicts");
        return Ok("STALE");
    };
    match check_qa_callback(
        state,
        job_id,
        image_id,
        &checked_page,
        qa_results,
        accounting,
    )
    .await?
    {
        None => {}
        Some(QaRejection::Stale(reason)) => {
            tracing::warn!(
                "Ignoring stale QA verdicts for page {}: {reason}",
                checked_page.id
            );
            return Ok("STALE");
        }
        Some(QaRejection::Incomplete(problems)) => {
            tracing::error!(
                "QA for page {} is incomplete ({} problem(s)); applying no verdicts: {:?}",
                checked_page.id,
                problems.len(),
                problems.iter().take(10).collect::<Vec<_>>()
            );
            record_incomplete_qa(state, &checked_page, &problems, cost).await;
            if let Some(redis) = &state.redis {
                let _ = redis
                    .delete(&qa_retry_key(image_id, Some(checked_page.id)))
                    .await;
                let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
            }
            if let Some(cost) = cost {
                save_job_costs(state, image_id, job_id, cost).await;
            }
            // FAILED, with the cause, so the queue shows it and offers Retry. A retry re-runs QA
            // against the same bound artifact; a newer revision gets its own QA instead.
            if let Some(job_id) = job_id {
                let listed = problems
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ");
                let summary = match qa_incomplete_cause(accounting) {
                    Some(cause) => {
                        format!(
                            "QA incomplete ({} problem(s)): {cause}. {listed}",
                            problems.len()
                        )
                    }
                    None => format!("QA incomplete ({} problem(s)): {listed}", problems.len()),
                };
                mark_claimed_callback_failed(state, job_id, &summary).await;
            }
            return Ok("QA_INCOMPLETE");
        }
    }

    let mut needs_retry = false;
    // Failed verdicts whose only problem is fit (`fit_only`): left for a person, never retried.
    let mut fit_held = 0usize;
    let mut needs_manual_intervention = false;
    // AUDIT-B12: set when QA rewrote text or hid an element, i.e. when the rendered PNG on disk
    // no longer matches the layers. See the final render pass at the end of this function.
    let mut qa_changed_the_page = false;
    let mut regions_to_re_ocr: Vec<String> = Vec::new();
    let mut failed_regions_list: Vec<Value> = Vec::new();
    // 0 total, 1 passed, 2 failed, 3 fixed/direct_fix, 4 manual_review
    let mut stats = [0i64; 5];
    let mut score_sum = 0.0f64;
    let mut score_count = 0i64;
    let mut discarded_results = 0i64;

    // Latest translation layer by z_order, so a direct_fix edits the layer the reader is looking
    // at rather than every superseded retranslation sharing the region. Same derivation as
    // prepare_hybrid_qa. None (page unresolved) still works: both helpers read it as "any
    // translation layer".
    let qa_page = resolve_page_for_callback(&state.pool, image_id, callback_page_id).await;
    let cleanup_review_regions: Vec<Uuid> = match &qa_page {
        Some(page) => sqlx::query_scalar(
            "SELECT id FROM ocr_regions WHERE page_id = $1 AND qa_status = 'cleanup_review'",
        )
        .bind(page.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let latest_translation = match &qa_page {
        Some(page) => {
            let layers: Vec<Layer> = sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default();
            latest_complete_layer(&layers, "translation").map(|l| l.id)
        }
        None => None,
    };
    if apply_uncertain_checks(
        state,
        accounting,
        &cleanup_review_regions,
        latest_translation,
    )
    .await?
    {
        qa_changed_the_page = true;
    }
    // Only regions QA left unresolved (no verdict) or confirmed as dialogue still need review.
    let cleanup_review_regions: Vec<Uuid> = match &qa_page {
        Some(page) => sqlx::query_scalar(
            "SELECT id FROM ocr_regions WHERE page_id = $1 AND qa_status = 'cleanup_review'",
        )
        .bind(page.id)
        .fetch_all(&state.pool)
        .await
        .map_err(|e| e.to_string())?,
        None => Vec::new(),
    };

    for r in qa_results {
        // A truncated model response loses its identifying fields; without this guard
        // the counters stayed at zero — which scored as a clean "passed".
        let raw_region_id = r.get("regionId").and_then(|v| v.as_str()).unwrap_or("");
        if raw_region_id.trim().is_empty() {
            discarded_results += 1;
            tracing::warn!(
                "Discarding QA result without a regionId for image {image_id} (likely a truncated model response)"
            );
            continue;
        }
        let Ok(region_id) = Uuid::parse_str(raw_region_id) else {
            discarded_results += 1;
            continue;
        };
        let status_before = r
            .get("qaStatus")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let score = r.get("qaScore").and_then(|v| v.as_f64());
        let feedback = r.get("qaFeedback").and_then(|v| v.as_str());

        let existing: Option<OcrRegion> = sqlx::query_as("SELECT * FROM ocr_regions WHERE id = $1")
            .bind(region_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();

        if let Some(mut region) = existing {
            let mut final_status = status_before.to_string();

            if status_before.eq_ignore_ascii_case("direct_fix")
                && let Some((corrected, font_size)) = usable_direct_fix(r)
            {
                let fixed =
                    apply_direct_fix(state, region_id, latest_translation, corrected, font_size)
                        .await;
                final_status = if fixed {
                    qa_changed_the_page = true;
                    "fixed".into()
                } else {
                    "failed".into()
                };
            } else if status_before.eq_ignore_ascii_case("failed") && r.get("escalation").is_some()
            {
                let escalation = r.get("escalation").cloned().unwrap_or(Value::Null);
                let flag = |key: &str| {
                    escalation
                        .get(key)
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                };
                if flag("needsManualIntervention") {
                    final_status = "manual_review".into();
                } else if flag("needsReOcr") {
                    regions_to_re_ocr.push(region_id.to_string());
                } else if flag("ocrBad") {
                    // `is_some()` was true for a JSON null and for "", and the UPDATE had no
                    // COALESCE, so either wiped the region's source text -- the text every later
                    // retranslation reads. Losing it is worse than losing a translation: the
                    // region cannot be translated again at all. A model that declines a region
                    // while still filling the schema it was handed sends exactly this.
                    let corrected = escalation
                        .get("correctedSourceText")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|text| !text.is_empty());
                    match corrected {
                        Some(text) => {
                            let _ = sqlx::query("UPDATE ocr_regions SET text=$2 WHERE id=$1")
                                .bind(region_id)
                                .bind(text)
                                .execute(&state.pool)
                                .await;
                        }
                        None => tracing::warn!(
                            "QA called region {region_id}'s OCR bad but sent no replacement \
                             source text; keeping what was already read"
                        ),
                    }
                }
                if flag("orderBad") && escalation.get("suggestedReadingOrderIndex").is_some() {
                    let order = escalation
                        .get("suggestedReadingOrderIndex")
                        .and_then(Value::as_i64)
                        .unwrap_or(0) as i32;
                    let _ =
                        sqlx::query("UPDATE ocr_regions SET bubble_reading_order=$2 WHERE id=$1")
                            .bind(region_id)
                            .bind(order)
                            .execute(&state.pool)
                            .await;
                    region.bubble_reading_order = Some(order);
                }
            } else if status_before.eq_ignore_ascii_case("reject_sfx") {
                hide_translation_elements(state, region_id, latest_translation).await;
                qa_changed_the_page = true;
            }

            let _ = sqlx::query(
                "UPDATE ocr_regions SET qa_status=$2, qa_score=$3, qa_feedback=$4 WHERE id=$1",
            )
            .bind(region_id)
            .bind(if final_status.is_empty() {
                None
            } else {
                Some(final_status.as_str())
            })
            .bind(score)
            .bind(feedback)
            .execute(&state.pool)
            .await;

            stats[0] += 1;
            match final_status.as_str() {
                s if s.eq_ignore_ascii_case("passed") => stats[1] += 1,
                s if s.eq_ignore_ascii_case("failed") => stats[2] += 1,
                s if s.eq_ignore_ascii_case("fixed") || s.eq_ignore_ascii_case("direct_fix") => {
                    stats[3] += 1
                }
                s if s.eq_ignore_ascii_case("manual_review") => stats[4] += 1,
                _ => {}
            }
            if let Some(score) = score {
                score_sum += score;
                score_count += 1;
            }

            if !final_status.eq_ignore_ascii_case("passed") {
                failed_regions_list.push(json!({
                    "regionId": region_id.to_string(),
                    "bubbleReadingOrder": region.bubble_reading_order,
                    "qaStatus": final_status,
                    "qaScore": score,
                    "qaFeedback": feedback,
                    "escalation": r.get("escalation"),
                }));
            }
        }

        if status_before.eq_ignore_ascii_case("failed") {
            let manual = r
                .get("escalation")
                .and_then(|e| e.get("needsManualIntervention"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if manual {
                needs_manual_intervention = true;
            } else if fit_only(r) {
                // Translating the page again cannot fix a fit problem: the new text lands in the
                // same box. The region keeps its failed verdict for a person to resolve.
                fit_held += 1;
            } else {
                needs_retry = true;
            }
        }
    }

    // Regions vision QA was not shown: crops were on, the region could not be cropped, and the
    // owner chose to leave such regions out rather than send the whole page. Each is flagged for
    // review with the reason, so the page reads "needs review" rather than "passed". Unlike the
    // uncertain regions below this does not halt the pipeline: the rest of the page was judged,
    // and a failed region there should still be re-translated. An uncertain region keeps its
    // status -- that decides whether it is shown -- and only gets the note.
    let skipped_regions = qa_skipped(accounting);
    if let Some(page) = &qa_page {
        for (region_id, reason) in &skipped_regions {
            let Ok(region_uuid) = Uuid::parse_str(region_id) else {
                continue;
            };
            let feedback = format!("Not checked by vision QA: {reason}");
            let flagged: Option<String> = sqlx::query_scalar(
                "UPDATE ocr_regions SET \
                   qa_status = CASE WHEN COALESCE(qa_status, '') IN ('cleanup_review', 'rejected') \
                                    THEN qa_status ELSE 'manual_review' END, \
                   qa_feedback = $3 \
                 WHERE id = $1 AND page_id = $2 RETURNING qa_status",
            )
            .bind(region_uuid)
            .bind(page.id)
            .bind(&feedback)
            .fetch_optional(&state.pool)
            .await
            .map_err(|e| e.to_string())?;
            if flagged.as_deref() == Some("manual_review") {
                stats[0] += 1;
                stats[4] += 1;
                failed_regions_list.push(json!({
                    "regionId": region_id,
                    "qaStatus": "manual_review",
                    "qaFeedback": feedback,
                }));
            }
        }
    }

    // These regions were intentionally omitted from translation and therefore are absent from
    // the QA request's expected visible-element set.  Count them here so QA cannot call the
    // surviving subset a pass.  The marker is reset only by a later successful/excluded cleanup
    // callback, never by this QA response.
    if !cleanup_review_regions.is_empty() {
        needs_manual_intervention = true;
        failed_regions_list.extend(cleanup_review_regions.iter().map(|region_id| {
            json!({
                "regionId": region_id.to_string(),
                "qaStatus": "cleanup_review",
                "qaFeedback": "Needs review: the text detector found no lettering in this region. \
                               It is either dialogue drawn over its original lettering, or QA could not judge it.",
            })
        }));
    }

    // A QA pass that scored nothing is not a QA pass.
    let qa_unusable = discarded_results > 0 && stats[0] == 0;
    if qa_unusable {
        tracing::error!(
            "QA produced no usable results for image {image_id} ({discarded_results} discarded). Not reporting a pass."
        );
    }

    let qa_page = resolve_page_for_callback(&state.pool, image_id, callback_page_id).await;
    let qa_page_id = qa_page.as_ref().map(|p| p.id);
    let retries = qa_retry_count(state, image_id, qa_page_id).await;

    // Record the pass on the NEWEST translation layer only (per-cycle results).
    if let Some(page) = &qa_page {
        let newest: Option<Layer> = sqlx::query_as(
            "SELECT * FROM layers WHERE page_id = $1 AND type ILIKE 'translation' ORDER BY created_at DESC LIMIT 1",
        )
        .bind(page.id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();

        if let Some(layer) = newest {
            let mut metadata = layer
                .metadata_json
                .clone()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();

            let status = if qa_unusable {
                "error"
            } else if needs_manual_intervention || stats[4] > 0 {
                "manual_review"
            } else if stats[2] > 0 {
                if needs_retry {
                    "partial_pass"
                } else {
                    "failed"
                }
            } else if stats[3] > 0 {
                "partial_pass"
            } else {
                "passed"
            };

            let mut qa_node = serde_json::Map::new();
            qa_node.insert("status".into(), json!(status));
            if discarded_results > 0 {
                qa_node.insert("discarded_results".into(), json!(discarded_results));
            }
            qa_node.insert("total_regions".into(), json!(stats[0]));
            qa_node.insert("passed".into(), json!(stats[1]));
            qa_node.insert("failed".into(), json!(stats[2]));
            qa_node.insert("direct_fix".into(), json!(stats[3]));
            qa_node.insert("manual_review".into(), json!(stats[4]));
            qa_node.insert("cleanup_review".into(), json!(cleanup_review_regions.len()));
            qa_node.insert(
                "avg_score".into(),
                json!(if score_count > 0 {
                    score_sum / score_count as f64
                } else {
                    0.0
                }),
            );
            qa_node.insert("last_qa_at".into(), json!(chrono::Utc::now().to_rfc3339()));
            qa_node.insert("retries_used".into(), json!(retries));
            qa_node.insert(
                "failed_regions".into(),
                Value::Array(failed_regions_list.clone()),
            );
            if let Some(cost) = cost.filter(|c| !c.is_null()) {
                qa_node.insert("cost".into(), cost.clone());
            }
            metadata.insert("qa".into(), Value::Object(qa_node));

            if needs_manual_intervention {
                let current = metadata
                    .get("layer_name")
                    .and_then(Value::as_str)
                    .unwrap_or("Translation")
                    .to_string();
                if !current.contains("qa-manual-review-needed") {
                    metadata.insert(
                        "layer_name".into(),
                        json!(format!("{current} (qa-manual-review-needed)")),
                    );
                }
            }

            let _ = sqlx::query("UPDATE layers SET metadata_json=$2 WHERE id=$1")
                .bind(layer.id)
                .bind(Value::Object(metadata))
                .execute(&state.pool)
                .await;

            if cost.is_some() {
                save_job_costs(state, image_id, job_id, cost.unwrap_or(&Value::Null)).await;
            }
        }
    }

    if needs_manual_intervention {
        tracing::warn!("QA requested manual intervention for image {image_id}. Halting pipeline.");
        // One QA response can carry both an accepted verdict and a region needing a human: a
        // direct_fix on region A and needsManualIntervention on region B. Those accepted edits are
        // already written to the layers, and this branch halts the pipeline — so without a render
        // here they would never reach the PNG or the ZIP, and nothing would come back for them.
        // Halting means "stop translating", not "leave the artifact disagreeing with the layers".
        if qa_changed_the_page {
            enqueue_final_pass_render(state, image_id, qa_page_id, false).await;
        }
        queue_late_patches(state, qa_page_id).await;
        if let Some(redis) = &state.redis {
            if let Some(page_id) = qa_page_id {
                let _ = redis.delete(&format!("page:qa:retries:{page_id}")).await;
            }
            let _ = redis.delete(&qa_retry_key(image_id, qa_page_id)).await;
            let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
        }
        Ok("MANUAL_REVIEW")
    } else if needs_retry && retries < 2 {
        if let Some(redis) = &state.redis {
            let _ = redis
                .set(
                    &qa_retry_key(image_id, qa_page_id),
                    &(retries + 1).to_string(),
                )
                .await;
        }
        if !regions_to_re_ocr.is_empty() {
            tracing::info!(
                "QA failed for image {image_id} with Re-OCR request. Retry {}/2. Enqueuing qa-re-ocr job...",
                retries + 1
            );
            let payload_regions = regions_to_re_ocr.clone();
            enqueue_job_directly(
                state,
                "qa-re-ocr",
                image_id,
                qa_page_id,
                None,
                "high",
                move |job| {
                    job.insert("regionsToReOcr".into(), json!(payload_regions));
                },
            )
            .await;
        } else {
            tracing::info!(
                "QA failed for image {image_id}. Retry {}/2. Enqueuing translation job...",
                retries + 1
            );
            if let Some(redis) = &state.redis {
                let _ = redis
                    .set_ex(
                        &format!("image:translation:reason:{image_id}"),
                        "qa-re-translate",
                        REDO_REASON_TTL_SECS,
                    )
                    .await;
            }
            enqueue_job_directly(
                state,
                "translation",
                image_id,
                qa_page_id,
                None,
                "normal",
                |_| {},
            )
            .await;
        }
        // Deliberately no final render on this path. A retry re-runs translation (or qa-re-ocr,
        // which leads back to translation), and the translation callback enqueues a render of its
        // own — so rendering here would be work thrown away, and would race the retranslation
        // that is about to rewrite the same layers.
        Ok("RETRIED")
    } else {
        if needs_retry {
            tracing::warn!(
                "QA failed for image {image_id} but reached max retries. Completing pipeline."
            );
        } else if fit_held > 0 {
            tracing::info!(
                "QA left {fit_held} fit finding(s) on image {image_id} for review; a re-translation \
                 cannot change the box the text sits in, so not retrying. Completing pipeline."
            );
        } else if qa_unusable {
            tracing::warn!(
                "QA returned no usable results for image {image_id}. Completing pipeline without a QA verdict."
            );
        } else {
            tracing::info!("QA passed for image {image_id}. Pipeline complete!");
        }
        // AUDIT-B12. The pipeline renders *before* it runs QA — `render` is enqueued in exactly
        // one place, at the end of the translation callback — so until now every QA verdict landed
        // after the only render the page ever got. A `direct_fix` rewrote text that `/rendered`
        // and the chapter ZIP kept showing in its uncorrected form, and a `reject_sfx` hid an
        // element the rendered PNG still had typeset. The reader looked right and the artifact did
        // not, which is the whole of the reported "QA rejections don't reach the output".
        //
        // Only when QA actually changed something, and marked `finalPass` so `handle_render_callback`
        // does not queue QA again off the back of it — that would be an unbounded render/QA loop.
        // AUDIT-B12 follow-up: when QA changed something, the page is not finished until the
        // re-render lands. Saying "Page Processing Complete" here would let the user export the
        // still-stale PNG, and would be a claim we cannot retract if that render then fails. The
        // render callback makes the claim instead, off `completesPipeline`.
        //
        // `qa_unusable` cannot coincide with `qa_changed_the_page`: unusable means no verdict was
        // applied, so there is nothing to re-render and COMPLETED_NO_QA still answers here.
        // Retry exhaustion leaves failed verdicts standing: the page is finished, not passed, so
        // no render may announce "Page Processing Complete" for it.
        // A held fit finding leaves a failed verdict standing just as exhaustion does.
        let exhausted = needs_retry || fit_held > 0;
        if qa_changed_the_page {
            enqueue_final_pass_render(state, image_id, qa_page_id, !exhausted).await;
        }
        queue_late_patches(state, qa_page_id).await;
        if let Some(redis) = &state.redis {
            let _ = redis.delete(&qa_retry_key(image_id, qa_page_id)).await;
            let _ = redis.delete(&format!("pipeline:trace:{image_id}")).await;
        }
        Ok(if exhausted {
            "COMPLETED_WITH_FAILURES"
        } else if qa_unusable {
            "COMPLETED_NO_QA"
        } else if qa_changed_the_page {
            "COMPLETED_PENDING_RENDER"
        } else {
            "COMPLETED"
        })
    }
}

// ---------------------------------------------------------------------------
// TextBoxForTest port — pure geometry, no database.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod render_layout_tests {
    use super::*;

    #[test]
    fn only_a_pure_fit_finding_is_held_back_from_a_retry() {
        let verdict = |escalation: serde_json::Value| serde_json::json!({ "qaStatus": "failed", "escalation": escalation });
        assert!(fit_only(&verdict(serde_json::json!({ "fitOnly": true }))));
        assert!(!fit_only(&verdict(serde_json::json!({ "fitOnly": false }))));
        assert!(!fit_only(&verdict(serde_json::json!({}))));
        assert!(!fit_only(&serde_json::json!({ "qaStatus": "failed" })));
        for other in ["needsReOcr", "ocrBad", "orderBad"] {
            assert!(
                !fit_only(&verdict(
                    serde_json::json!({ "fitOnly": true, other: true })
                )),
                "{other} still needs its own fix"
            );
        }
    }

    #[test]
    fn render_flags_read_the_edit_mark_and_default_to_the_pipeline() {
        let edit = render_flags_of(&serde_json::json!({ "fromEdit": true }));
        assert!(edit.from_edit && !edit.final_pass && !edit.completes_pipeline);
        let final_pass =
            render_flags_of(&serde_json::json!({ "finalPass": true, "completesPipeline": true }));
        assert!(final_pass.final_pass && final_pass.completes_pipeline && !final_pass.from_edit);
        // A payload from before the flag, or a string where a bool belongs, is a pipeline render.
        assert_eq!(
            render_flags_of(&serde_json::json!({ "fromEdit": "true" })),
            RenderJobFlags::default()
        );
        assert_eq!(
            render_flags_of(&serde_json::json!({})),
            RenderJobFlags::default()
        );
    }

    #[test]
    fn resolved_font_sizes_reads_text_objects_in_either_case() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let layout = serde_json::json!([
            { "object_id": format!("text-{a}"), "font_size": 31.5, "lines": ["one", "two"] },
            { "objectId": format!("text-{b}"), "fontSize": 20 },
            { "object_id": "manual-not-a-text-object", "font_size": 12 },
            { "object_id": format!("text-{}", Uuid::new_v4()), "font_size": 0 },
            { "object_id": format!("text-{}", Uuid::new_v4()) },
        ]);
        assert_eq!(resolved_font_sizes(&layout), vec![(a, 31.5), (b, 20.0)]);
        assert!(resolved_font_sizes(&serde_json::json!({})).is_empty());
    }
}

#[cfg(test)]
mod textbox_tests {
    use super::*;
    use uuid::Uuid;

    /// OcrRegion fixtures via JSON (camelCase, same as the wire shape).
    fn region(value: serde_json::Value) -> OcrRegion {
        serde_json::from_value(value).expect("region fixture")
    }

    /// A region with a real detected bubble: the bubble is strictly larger than the bbox.
    fn bubble_region(bx: i32, by: i32, bw: i32, bh: i32) -> serde_json::Value {
        serde_json::json!({
            "id": Uuid::new_v4(), "pageId": Uuid::new_v4(),
            "detectedLanguage": "ja",
            "bubbleId": "bubble_0",
            "bubbleX": bx, "bubbleY": by, "bubbleW": bw, "bubbleH": bh,
            // The text sits well inside the bubble, as it does when detection fires.
            "bboxX": bx + bw / 4, "bboxY": by + bh / 4, "bboxW": bw / 2, "bboxH": bh / 2,
        })
    }

    /// A free-floating region: the worker copies bubble* from the text bbox.
    fn direct_text_region(x: i32, y: i32, w: i32, h: i32) -> serde_json::Value {
        serde_json::json!({
            "id": Uuid::new_v4(), "pageId": Uuid::new_v4(),
            "detectedLanguage": "ja",
            "bubbleId": "direct_text_0",
            "bubbleX": x, "bubbleY": y, "bubbleW": w, "bubbleH": h,
            "bboxX": x, "bboxY": y, "bboxW": w, "bboxH": h,
            "safeTextX": x, "safeTextY": y, "safeTextW": w, "safeTextH": h,
        })
    }

    /// E2: a region the worker turned 12°, with the box along its text.
    fn turned(mut value: serde_json::Value) -> serde_json::Value {
        value["rotation"] = serde_json::json!(12.0);
        value["textAreaX"] = serde_json::json!(100.0);
        value["textAreaY"] = serde_json::json!(200.0);
        value["textAreaW"] = serde_json::json!(300.0);
        value["textAreaH"] = serde_json::json!(40.0);
        value
    }

    /// A region from a real page: its balloon box, then its text box.
    fn on_page(bubble: (i32, i32, i32, i32), bbox: (i32, i32, i32, i32)) -> OcrRegion {
        region(serde_json::json!({
            "id": Uuid::new_v4(), "pageId": Uuid::nil(),
            "detectedLanguage": "ja",
            "bubbleX": bubble.0, "bubbleY": bubble.1, "bubbleW": bubble.2, "bubbleH": bubble.3,
            "bboxX": bbox.0, "bboxY": bbox.1, "bboxW": bbox.2, "bboxH": bbox.3,
        }))
    }

    #[test]
    fn a_balloon_box_glued_over_two_balloons_is_cut_down_to_the_regions_own_balloon() {
        // Free ch 2 p27: the detector's box for the lower-right balloon also covers the upper one,
        // which has its own box and its own text.
        let lower = on_page((944, 91, 334, 1086), (1025, 686, 186, 358));
        let upper = on_page((944, 104, 307, 491), (1015, 154, 148, 395));
        let page = [lower.clone(), upper.clone()];
        assert!(glued_balloon(&lower, &page));
        assert!(!glued_balloon(&upper, &page));

        // Cut halfway between the texts (549 and 686), then centred on its own text (1118, 865).
        let laid_out = region_for_layout(&lower, &page);
        assert_eq!(
            (
                laid_out.bubble_x,
                laid_out.bubble_y,
                laid_out.bubble_w,
                laid_out.bubble_h
            ),
            (Some(958), Some(618), Some(320), Some(495))
        );
        // Still a balloon: inset as one, about as wide as the page's other balloons (287-321).
        let box_geom = text_box_geometry(&laid_out, None);
        assert_eq!(
            (box_geom.x, box_geom.y, box_geom.w, box_geom.h),
            (968.0, 628.0, 300, 475)
        );
        assert!(box_geom.y > 549.0, "clear of the upper balloon's text");
        assert_eq!(
            region_for_layout(&upper, &page).bubble_h,
            upper.bubble_h,
            "the upper balloon keeps its box"
        );
    }

    #[test]
    fn a_glued_box_wider_than_the_balloon_is_trimmed_around_the_text() {
        // Free ch 5 p62: the glued box reaches 100 px past the lower balloon's right edge, where
        // the upper balloon sticks out. Centred on its own text (x 1002) it keeps 842-1162.
        let lower = on_page((842, 210, 420, 1093), (916, 695, 172, 508));
        let upper = on_page((961, 164, 291, 718), (1046, 204, 115, 414));
        let page = [lower.clone(), upper.clone()];
        let laid_out = region_for_layout(&lower, &page);
        assert_eq!(
            (
                laid_out.bubble_x,
                laid_out.bubble_y,
                laid_out.bubble_w,
                laid_out.bubble_h
            ),
            (Some(842), Some(657), Some(320), Some(585))
        );
        // The upper balloon's own box ran down to 882, deep into the lower balloon, so its text
        // ran into the lower one's. It stops at the same line, halfway between the texts.
        let upper_laid_out = region_for_layout(&upper, &page);
        assert_eq!(
            (
                upper_laid_out.bubble_x,
                upper_laid_out.bubble_y,
                upper_laid_out.bubble_w,
                upper_laid_out.bubble_h
            ),
            (Some(961), Some(164), Some(291), Some(493))
        );
    }

    #[test]
    fn a_glued_box_with_no_room_around_the_text_falls_back_to_the_text_box() {
        // The text runs past the glued box's right edge, so no box centred on it fits inside.
        let lower = on_page((0, 0, 100, 400), (60, 250, 80, 100));
        let upper = on_page((0, 0, 100, 150), (10, 20, 60, 100));
        let laid_out = region_for_layout(&lower, &[lower.clone(), upper]);
        assert!(!has_detected_bubble(&laid_out));
        assert_eq!((laid_out.bubble_x, laid_out.bubble_w), (Some(60), Some(80)));
    }

    #[test]
    fn a_small_piece_of_text_in_a_balloon_leaves_the_balloon_box_alone() {
        // B #230 p4: a two-character exclamation sits inside the box of a speech balloon, as free text.
        let balloon = on_page((576, 191, 288, 442), (682, 232, 135, 358));
        let sfx = on_page((599, 202, 57, 99), (599, 202, 57, 99));
        assert!(!glued_balloon(&balloon, &[balloon.clone(), sfx]));

        // Test ch 1 p27: a short sound has a small balloon box of its own inside the column's box, apart
        // from the column's text, but it is a fifth of the column's size.
        let column = on_page((0, 353, 104, 365), (8, 359, 34, 351));
        let aside = on_page((59, 369, 47, 82), (62, 377, 39, 66));
        assert!(!glued_balloon(&column, &[column.clone(), aside]));
    }

    #[test]
    fn regions_splitting_one_balloon_keep_its_box() {
        // E rotation ja p1: three columns of one balloon, each detected with nearly the same box.
        // Their texts overlap, so the box is one balloon, not two glued together.
        let a = on_page((48, 542, 134, 354), (68, 562, 94, 328));
        let b = on_page((38, 552, 121, 344), (36, 572, 103, 333));
        let page = [a.clone(), b.clone()];
        assert!(!glued_balloon(&a, &page));
        assert!(!glued_balloon(&b, &page));
    }

    #[test]
    fn a_turned_free_region_takes_the_box_along_its_text_not_its_level_bbox() {
        // The level box around 300x40 text at 12° is about 302x101; the free-text path would pad
        // that. The text area is the box along the text, padded the same way.
        let r = region(turned(direct_text_region(95, 175, 302, 101)));
        let box_geom = text_box_geometry(&r, Some((2000.0, 3000.0)));
        assert_eq!((box_geom.x, box_geom.y), (90.0, 190.0));
        assert_eq!((box_geom.w, box_geom.h), (320, 60));
        assert_eq!(element_rotation(&r), 12.0);
        assert_eq!(source_text_box(&r), (100.0, 200.0, 300, 40, 12.0));
    }

    /// The four corners of a box drawn turned by `degrees` about its centre.
    fn turned_corners(b: &TextBox, degrees: f64) -> Vec<(f64, f64)> {
        let (sin, cos) = degrees.to_radians().sin_cos();
        let (cx, cy) = (b.x + b.w as f64 / 2.0, b.y + b.h as f64 / 2.0);
        let (hw, hh) = (b.w as f64 / 2.0, b.h as f64 / 2.0);
        [(1.0, 1.0), (1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)]
            .iter()
            .map(|(a, c)| {
                (
                    cx + a * hw * cos - c * hh * sin,
                    cy + a * hw * sin + c * hh * cos,
                )
            })
            .collect()
    }

    #[test]
    fn a_turned_box_whose_corner_runs_off_the_page_is_trimmed_back_onto_it() {
        // Rotate p5: a sign at 45°, its Japanese ending at x 1342 on a 1350 px page. Padded, the
        // box along it had its right-hand corner at x 1427, and the first English line ran off.
        let mut value = direct_text_region(936, 210, 406, 548);
        value["rotation"] = serde_json::json!(45.0);
        value["textAreaX"] = serde_json::json!(873.4);
        value["textAreaY"] = serde_json::json!(333.5);
        value["textAreaW"] = serde_json::json!(492.1);
        value["textAreaH"] = serde_json::json!(338.0);
        let r = region(value);
        let box_geom = text_box_geometry(&r, Some((1350.0, 2048.0)));
        for (x, y) in turned_corners(&box_geom, 45.0) {
            assert!(
                (-0.5..=1350.5).contains(&x) && (-0.5..=2048.5).contains(&y),
                "({x}, {y})"
            );
        }
        // The cheaper trim is along the text: the lines get shorter, the box keeps its height.
        assert_eq!(box_geom.h, 358);
        assert!((400..=406).contains(&box_geom.w), "w = {}", box_geom.w);
        assert_eq!(element_rotation(&r), 45.0);
    }

    #[test]
    fn a_turned_box_mostly_off_the_page_keeps_its_size_rather_than_shrink_past_half() {
        // 300x40 text at 12° starting 150 px from the right edge: pulling its far corner in would
        // take 166 px of a 320 px box.
        let mut value = turned(direct_text_region(1850, 175, 302, 101));
        value["textAreaX"] = serde_json::json!(1850.0);
        let box_geom = text_box_geometry(&region(value), Some((2000.0, 3000.0)));
        assert_eq!((box_geom.x, box_geom.w, box_geom.h), (1840.0, 320, 60));
    }

    #[test]
    fn a_turned_region_in_a_balloon_also_runs_along_its_text_until_e3() {
        let r = region(turned(bubble_region(0, 100, 600, 300)));
        let box_geom = text_box_geometry(&r, None);
        assert_eq!((box_geom.w, box_geom.h), (320, 60));
    }

    #[test]
    fn a_level_region_ignores_any_text_area_and_keeps_todays_box() {
        let mut value = turned(bubble_region(100, 200, 300, 400));
        value["rotation"] = serde_json::json!(0.0);
        let r = region(value);
        let box_geom = text_box_geometry(&r, None);
        assert_eq!(
            (box_geom.x, box_geom.y, box_geom.w, box_geom.h),
            (110.0, 210.0, 280, 380)
        );
        assert_eq!(element_rotation(&r), 0.0);
        // A rotation with no text area (a region from before E2, or a hand edit) stays level too.
        let mut value = bubble_region(100, 200, 300, 400);
        value["rotation"] = serde_json::json!(15.0);
        assert_eq!(element_rotation(&region(value)), 0.0);
    }

    #[test]
    fn insets_inside_the_bubble_rather_than_growing_past_it() {
        let box_geom = text_box_geometry(&region(bubble_region(100, 200, 300, 400)), None);
        assert_eq!(box_geom.x, 110.0);
        assert_eq!(box_geom.y, 210.0);
        assert_eq!(box_geom.w, 280);
        assert_eq!(box_geom.h, 380);
        assert!(box_geom.x >= 100.0, "left edge inside bubble");
        assert!(box_geom.y >= 200.0, "top edge inside bubble");
        assert!(
            box_geom.x + box_geom.w as f64 <= 400.0,
            "right edge inside bubble"
        );
        assert!(
            box_geom.y + box_geom.h as f64 <= 600.0,
            "bottom edge inside bubble"
        );
    }

    #[test]
    fn uses_bubble_width_not_the_vertical_japanese_text_extent() {
        let mut r = bubble_region(0, 0, 300, 200);
        // safeText traces the source text: tall and narrow — English must not inherit it.
        r["safeTextX"] = serde_json::json!(120);
        r["safeTextY"] = serde_json::json!(10);
        r["safeTextW"] = serde_json::json!(60);
        r["safeTextH"] = serde_json::json!(180);

        let box_geom = text_box_geometry(&region(r), None);
        assert_eq!(
            box_geom.w, 280,
            "should take the bubble's width, not safeText's 60"
        );
        assert!(
            box_geom.w > box_geom.h,
            "a wide bubble should yield a wide text box"
        );
    }

    #[test]
    fn tiny_bubble_keeps_its_extent_instead_of_collapsing() {
        let box_geom = text_box_geometry(&region(bubble_region(5, 5, 30, 18)), None);
        assert!(
            box_geom.w > 0 && box_geom.h > 0,
            "must never invert to zero or negative"
        );
        assert_eq!(box_geom.w, 30);
        assert_eq!(box_geom.h, 18);
    }

    #[test]
    fn keeps_the_column_height_instead_of_squaring_it_away() {
        // Openrouter ch. 11 p22: a 49x489 caption, padded to 69x509.
        let box_geom = text_box_geometry(
            &region(direct_text_region(71, 675, 49, 489)),
            Some((1000.0, 2000.0)),
        );
        assert_eq!(
            box_geom.h, 509,
            "the column's own height is never traded away"
        );
        assert_eq!(box_geom.y, 665.0, "and so the top edge does not move");
        assert_eq!(
            box_geom.w, 70,
            "69px sits just under the 70px readable floor for a 1000px page"
        );
        assert!(
            box_geom.w < 3 * 49,
            "nowhere near the 173px the equal-area squaring used to produce"
        );
    }

    /// A column already wide enough to set English in is left exactly as it is.
    #[test]
    fn does_not_widen_a_column_that_clears_the_readable_floor() {
        // HKXfexLbAAAN7IE p4's caption: 91x293 on a 1075px page, padded to 111x313.
        let box_geom = text_box_geometry(
            &region(direct_text_region(2, 1005, 91, 293)),
            Some((1075.0, 1518.0)),
        );
        assert_eq!(
            box_geom.w, 111,
            "111px clears the 75px floor, so nothing widens"
        );
        assert_eq!(box_geom.h, 313);
        assert_eq!(box_geom.x, 0.0, "the padded left edge clamps onto the page");
        assert_eq!(box_geom.y, 995.0);
    }

    /// The widening a very narrow column does get is still capped.
    #[test]
    fn caps_the_widening_of_an_extremely_narrow_column() {
        // A 25px column padded to 45px on a 1600px page: the floor asks for 112, the cap allows 112.
        let box_geom = text_box_geometry(
            &region(direct_text_region(400, 200, 25, 300)),
            Some((1600.0, 2000.0)),
        );
        assert_eq!(box_geom.w, 112, "2.5x the padded 45px column");
        assert_eq!(box_geom.h, 320, "height still untouched");
        assert_eq!(
            box_geom.x + box_geom.w as f64 / 2.0,
            412.5,
            "widened about the column's own centre"
        );
    }

    /// Rows written before bubbleId existed are caught by the geometry, not the tag.
    #[test]
    fn treats_bubble_geometry_identical_to_the_bbox_as_no_bubble_at_all() {
        let mut untagged = direct_text_region(1050, 631, 57, 428);
        untagged["bubbleId"] = serde_json::Value::Null;
        // 57 + 20 of padding, taken whole: the free-text path. The bubble path would have inset
        // it to 37 instead, so the width is what tells the two apart.
        assert_eq!(text_box_geometry(&region(untagged), None).w, 77);
    }

    /// Horizontal text is already a shape English fits; reshaping would only move it.
    #[test]
    fn leaves_text_that_is_not_a_vertical_column_alone() {
        let box_geom = text_box_geometry(&region(direct_text_region(100, 100, 540, 120)), None);
        assert_eq!(box_geom.w, 560);
        assert_eq!(box_geom.h, 140);
        assert_eq!(box_geom.x, 90.0);
    }

    /// A column near the edge of the page reshapes onto the paper, not off it.
    #[test]
    fn keeps_a_reshaped_box_on_the_page() {
        let box_geom = text_box_geometry(
            &region(direct_text_region(5, 700, 40, 400)),
            Some((1200.0, 1600.0)),
        );
        assert!(box_geom.x >= 0.0, "left edge on the page");
        assert!(
            box_geom.x + box_geom.w as f64 <= 1200.0,
            "right edge on the page"
        );
        assert!(
            box_geom.y >= 0.0 && box_geom.y + box_geom.h as f64 <= 1600.0,
            "vertically on the page"
        );
        assert_eq!(
            box_geom.h, 420,
            "height carried through the clamp untouched"
        );
    }

    /// The worker's contour fallback can supply a real container for a region YOLO
    /// matched to no bubble; the direct_text tag must not decide this.
    #[test]
    fn insets_a_contour_recovered_bubble_even_though_it_is_still_tagged_direct_text() {
        let mut recovered = direct_text_region(71, 675, 49, 489);
        recovered["bubbleX"] = serde_json::json!(30);
        recovered["bubbleY"] = serde_json::json!(640);
        recovered["bubbleW"] = serde_json::json!(127);
        recovered["bubbleH"] = serde_json::json!(560);

        let box_geom = text_box_geometry(&region(recovered), None);
        assert_eq!(
            box_geom.w, 107,
            "inset into the recovered bubble, not grown past it"
        );
        assert_eq!(box_geom.h, 540);
        assert!(
            box_geom.x >= 30.0 && box_geom.x + box_geom.w as f64 <= 157.0,
            "stays within the recovered bubble"
        );
    }

    /// Absent bubble == synthetic bubble: safeText then bbox both grow rather than inset.
    #[test]
    fn falls_back_to_safe_text_then_bbox_when_bubble_geometry_is_missing() {
        let no_bubble = serde_json::json!({
            "id": Uuid::new_v4(), "pageId": Uuid::new_v4(),
            "detectedLanguage": "ja",
            "safeTextX": 50, "safeTextY": 60, "safeTextW": 200, "safeTextH": 100,
            "bboxX": 0, "bboxY": 0, "bboxW": 999, "bboxH": 999,
        });
        let box_geom = text_box_geometry(&region(no_bubble), None);
        assert_eq!(
            box_geom.w, 220,
            "safeText preferred over bbox when bubble is absent"
        );
        assert_eq!(box_geom.x, 40.0);

        let bbox_only = serde_json::json!({
            "id": Uuid::new_v4(), "pageId": Uuid::new_v4(),
            "detectedLanguage": "ja",
            "bboxX": 10, "bboxY": 10, "bboxW": 120, "bboxH": 120,
        });
        assert_eq!(text_box_geometry(&region(bbox_only), None).w, 140);
    }

    /// The balloon of `bubble_region(100, 200, 300, 400)`, with this `safe_text` box.
    fn with_safe_text(mut value: serde_json::Value, safe: (i32, i32, i32, i32)) -> OcrRegion {
        value["safeTextX"] = serde_json::json!(safe.0);
        value["safeTextY"] = serde_json::json!(safe.1);
        value["safeTextW"] = serde_json::json!(safe.2);
        value["safeTextH"] = serde_json::json!(safe.3);
        region(value)
    }

    fn balloon_with_safe_text(safe: (i32, i32, i32, i32)) -> OcrRegion {
        with_safe_text(bubble_region(100, 200, 300, 400), safe)
    }

    fn grown(region: &OcrRegion, page: &[OcrRegion]) -> TextBox {
        let boxes = page_text_boxes(page, None);
        grow_into_safe_text(text_box_geometry(region, None), region, page, &boxes)
    }

    const INSET_BOX: TextBox = TextBox {
        x: 110.0,
        y: 210.0,
        w: 280,
        h: 380,
    };

    #[test]
    fn f5_text_alone_in_its_balloon_takes_the_safe_text_box() {
        let r = balloon_with_safe_text((103, 203, 294, 394));
        assert_eq!(
            grown(&r, std::slice::from_ref(&r)),
            TextBox {
                x: 103.0,
                y: 203.0,
                w: 294,
                h: 394
            }
        );
    }

    #[test]
    fn f5_a_safe_text_box_narrower_than_todays_never_shrinks_it() {
        // safe_text can trace a tall, narrow source column inside a wide balloon.
        let r = balloon_with_safe_text((220, 210, 60, 380));
        assert_eq!(grown(&r, std::slice::from_ref(&r)), INSET_BOX);
    }

    #[test]
    fn f5_a_safe_text_box_past_the_balloon_stops_at_the_balloon() {
        let r = balloon_with_safe_text((90, 190, 320, 420));
        assert_eq!(
            grown(&r, std::slice::from_ref(&r)),
            TextBox {
                x: 100.0,
                y: 200.0,
                w: 300,
                h: 400
            }
        );
    }

    #[test]
    fn f5_text_sharing_its_balloon_keeps_todays_box() {
        // Both regions are in `bubble_0`: each one's box is only a crop around its own text.
        let r = balloon_with_safe_text((103, 203, 294, 394));
        let other = with_safe_text(bubble_region(900, 200, 300, 400), (903, 203, 294, 394));
        assert_eq!(grown(&r, &[r.clone(), other]), INSET_BOX);
    }

    #[test]
    fn f5_lock_1_free_standing_text_is_never_widened() {
        let mut value = direct_text_region(100, 200, 300, 400);
        value["safeTextX"] = serde_json::json!(50);
        value["safeTextW"] = serde_json::json!(500);
        let r = region(value);
        let today = text_box_geometry(&r, None);
        assert_eq!(grown(&r, std::slice::from_ref(&r)), today);
    }

    #[test]
    fn f5_a_turned_region_keeps_its_box_along_the_text() {
        let r = region(turned(bubble_region(100, 200, 300, 400)));
        let today = text_box_geometry(&r, None);
        assert_eq!(grown(&r, std::slice::from_ref(&r)), today);
    }

    #[test]
    fn f5_a_safe_text_box_equal_to_the_balloon_leaves_no_margin_so_keeps_todays_box() {
        // A contour-recovered balloon: the worker sets safe_text to the contour box itself.
        let mut value = direct_text_region(150, 250, 200, 300);
        value["bubbleX"] = serde_json::json!(100);
        value["bubbleY"] = serde_json::json!(200);
        value["bubbleW"] = serde_json::json!(300);
        value["bubbleH"] = serde_json::json!(400);
        let r = with_safe_text(value, (100, 200, 300, 400));
        assert_eq!(grown(&r, std::slice::from_ref(&r)), INSET_BOX);
    }

    /// `bubble_region(100, 200, 300, 400)` sharing its balloon with another region, as the worker
    /// records it: the text room under `ownershipProvenance.textRoom`.
    fn sharing_with_room(x: i32, width: i32) -> (OcrRegion, OcrRegion) {
        let mut value = bubble_region(100, 200, 300, 400);
        value["ownershipProvenance"] = serde_json::json!({
            "containerResolution": "resolved-local-split",
            "textRoom": {"x": x, "width": width, "method": "rays-v1"},
        });
        (region(value), region(bubble_region(900, 200, 300, 400)))
    }

    fn with_outline(mut r: OcrRegion, left: i32, right: i32) -> OcrRegion {
        r.mask_polygon = Some(serde_json::json!([
            [left, 200],
            [right, 200],
            [right, 600],
            [left, 600]
        ]));
        r
    }

    #[test]
    fn f5_text_sharing_a_balloon_grows_sideways_into_its_measured_room() {
        let (r, other) = sharing_with_room(50, 500);
        assert_eq!(
            grown(&r, &[r.clone(), other]),
            TextBox {
                x: 50.0,
                y: 210.0,
                w: 500,
                h: 380
            }
        );
    }

    #[test]
    fn f5_measured_room_narrower_than_todays_box_never_shrinks_it() {
        let (r, other) = sharing_with_room(200, 50);
        assert_eq!(grown(&r, &[r.clone(), other]), INSET_BOX);
    }

    #[test]
    fn f5_a_turned_region_ignores_its_measured_room() {
        let mut value = turned(bubble_region(100, 200, 300, 400));
        value["ownershipProvenance"] = serde_json::json!({
            "textRoom": {"x": 0, "width": 800, "method": "rays-v1"},
        });
        let r = region(value);
        let today = text_box_geometry(&r, None);
        assert_eq!(grown(&r, std::slice::from_ref(&r)), today);
    }

    #[test]
    fn f5_room_that_would_run_into_a_neighbour_keeps_todays_box() {
        let (r, _) = sharing_with_room(50, 500);
        let mut neighbour = bubble_region(380, 300, 200, 200);
        neighbour["bubbleId"] = serde_json::json!("bubble_0");
        let neighbour = region(neighbour);
        assert_eq!(grown(&r, &[r.clone(), neighbour]), INSET_BOX);
    }

    #[test]
    fn a_cleanup_entry_asks_for_a_redraw_only_when_ocr_did() {
        let plain = region(bubble_region(60, 540, 440, 300));
        let before = cleanup_region_entry(1, &plain);
        assert!(before.get("cleanupMode").is_none());

        let mut marked = plain.clone();
        marked.ownership_provenance = Some(serde_json::json!({ "cleanupMode": "aot" }));
        let mut entry = cleanup_region_entry(1, &marked);
        assert_eq!(entry["cleanupMode"], "aot");
        // Nothing else about the entry moves.
        entry.as_object_mut().unwrap().remove("cleanupMode");
        assert_eq!(entry, before);

        // Anything but a redraw is not OCR's to choose.
        marked.ownership_provenance = Some(serde_json::json!({ "cleanupMode": "off" }));
        assert_eq!(cleanup_region_entry(1, &marked), before);
    }

    #[test]
    fn f5_an_overlap_the_box_already_had_does_not_stop_it_growing() {
        // A tall column above a short line in the same balloon: today's box already reaches 40 px
        // into the line's box. Growing sideways makes that strip wider (11,200 to 16,800 px², over
        // the limit of 11,760), but adds only 5,600, so the column still gets its room.
        let (r, _) = sharing_with_room(50, 500);
        let below = region(bubble_region(60, 540, 440, 300));
        assert_eq!(
            grown(&r, &[r.clone(), below]),
            TextBox {
                x: 50.0,
                y: 210.0,
                w: 500,
                h: 380
            }
        );
    }

    #[test]
    fn f5_an_overlap_with_another_balloon_still_counts_in_full() {
        // The same geometry, but the line below sits in a balloon of its own (or is an SFX): the
        // whole overlap counts, as before, and the box stays.
        let (r, _) = sharing_with_room(50, 500);
        let mut below = bubble_region(60, 540, 440, 300);
        below["bubbleId"] = serde_json::json!("bubble_9");
        let below = region(below);
        assert_eq!(grown(&r, &[r.clone(), below]), INSET_BOX);

        // So does a sign or an SFX the detector put in the same balloon.
        let mut sign = bubble_region(60, 540, 440, 300);
        sign["regionType"] = serde_json::json!("sign");
        let sign = region(sign);
        assert_eq!(grown(&r, &[r.clone(), sign]), INSET_BOX);
    }

    #[test]
    fn f5_a_small_widening_stops_at_the_outline_because_the_fitter_would_drop_it() {
        // layout.ts ignores an outline more than 2 px narrower than the box, and the text then
        // sets about 15 % smaller. Measured: 54 to 48 px in a box 13 % wider.
        let (r, other) = sharing_with_room(90, 320);
        let r = with_outline(r, 100, 400);
        assert_eq!(
            grown(&r, &[r.clone(), other]),
            TextBox {
                x: 100.0,
                y: 210.0,
                w: 300,
                h: 380
            }
        );
    }

    #[test]
    fn f5_a_large_widening_leaves_the_outline_because_it_pays_for_the_loss() {
        // B ja p10's short line: the outline is only a crop around the text, and leaving
        // it takes the text from 24 to 53 px.
        let (r, other) = sharing_with_room(50, 500);
        let r = with_outline(r, 100, 400);
        assert_eq!(grown(&r, &[r.clone(), other]).w, 500);
    }

    #[test]
    fn f5_growth_inside_the_outline_is_untouched() {
        let r = with_outline(balloon_with_safe_text((103, 203, 294, 394)), 100, 400);
        assert_eq!(grown(&r, std::slice::from_ref(&r)).w, 294);
    }

    #[test]
    fn f5_a_box_just_wider_than_its_outline_still_has_it_because_of_the_padding() {
        // test p3: a box 6 px past its outline still fitted 58 px; 2 px wider it fitted 50.
        let (r, other) = sharing_with_room(90, 320);
        let r = with_outline(r, 116, 384);
        assert_eq!(grown(&r, &[r.clone(), other]), INSET_BOX);
    }

    #[test]
    fn f5_stopping_at_the_outline_never_makes_the_box_narrower_than_today() {
        // The outline is narrower than today's box, so the fitter already ignores it.
        let (r, other) = sharing_with_room(90, 320);
        let r = with_outline(r, 200, 300);
        assert_eq!(grown(&r, &[r.clone(), other]).w, 320);
    }

    #[test]
    fn f5_growing_into_a_neighbours_box_keeps_todays_box() {
        let r = balloon_with_safe_text((103, 203, 294, 394));
        let mut neighbour = bubble_region(380, 300, 200, 200);
        neighbour["bubbleId"] = serde_json::json!("bubble_1");
        let neighbour = region(neighbour);
        // The neighbour's box starts at x 390, where today's box ends. The grown one would take
        // 7 px of it, under the limit: that much is allowed.
        let page = [r.clone(), neighbour];
        assert_eq!(grown(&r, &page).w, 294);

        // A small neighbour loses far more of itself to the same growth, so the box stays.
        let mut small = bubble_region(380, 300, 40, 40);
        small["bubbleId"] = serde_json::json!("bubble_2");
        let small = region(small);
        let page = [r.clone(), small];
        assert_eq!(grown(&r, &page), INSET_BOX);
    }

    #[test]
    fn never_positions_off_the_top_left_of_the_image() {
        assert!(text_box_geometry(&region(bubble_region(0, 0, 200, 200)), None).x >= 0.0);
        assert!(text_box_geometry(&region(bubble_region(0, 0, 200, 200)), None).y >= 0.0);
        // Free-floating text grows outward — the case that can go negative.
        assert!(text_box_geometry(&region(direct_text_region(0, 0, 200, 200)), None).x >= 0.0);
        assert!(text_box_geometry(&region(direct_text_region(0, 0, 200, 200)), None).y >= 0.0);
    }
}

#[cfg(test)]
mod qa_coverage_tests {
    use super::*;
    use std::collections::BTreeSet;

    fn staged(stages: Value) -> Value {
        json!({"qaResponseIntegrity": {"complete": false, "errors": [], "stages": stages}})
    }

    #[test]
    fn an_incomplete_qa_names_its_last_vision_rung() {
        let acc = staged(json!([
            {"stage": "text", "complete": false, "remaining": [], "attempts": [
                {"model": "t", "reason": "deadline", "elapsedMs": 1000}]},
            {"stage": "vision", "complete": false, "remaining": [], "attempts": [
                {"model": "v1", "reason": "refused", "elapsedMs": 200},
                {"model": "v2", "reason": "no_compatible_endpoint", "elapsedMs": 1500,
                 "promptTokens": 1200, "completionTokens": 0}]},
        ]));
        let cause = qa_incomplete_cause(&acc).unwrap();
        assert!(cause.starts_with("vision QA stopped at v2: no compatible endpoint"));
        assert!(cause.contains("after 1.5 s (1200 in / 0 out tokens)"));
        assert!(cause.contains(", chain exhausted"));
        assert!(cause.ends_with("; tried before it: v1: the model declined after 0.2 s"));
    }

    #[test]
    fn a_retry_takes_todays_global_switches_and_nothing_else() {
        let settings = crate::settings::GlobalSettings {
            qa_reasoning_effort: String::new(),
            tl_reasoning_effort: "low".into(),
            qa_vision_crops: true,
            ..Default::default()
        };
        let queued = json!({
            "jobId": "j", "attempt": 2, "qaReasoningEffort": "high", "qaVisionCrops": false,
            "qaVlmModel": "series/model", "qaVlmFallbackModels": ["fallback/free"]
        })
        .to_string();
        let refreshed: Value =
            serde_json::from_str(&refresh_global_switches(&queued, &settings)).unwrap();
        assert_eq!(refreshed["qaReasoningEffort"], "");
        assert_eq!(refreshed["qaVisionCrops"], true);
        // Keys the job never carried stay out; models and lists keep their queued values.
        assert!(refreshed.get("tlReasoningEffort").is_none());
        assert!(refreshed.get("refusalFields").is_none());
        assert_eq!(refreshed["qaVlmModel"], "series/model");
        assert_eq!(refreshed["qaVlmFallbackModels"], json!(["fallback/free"]));
        assert_eq!(refreshed["attempt"], 2);
        assert_eq!(refresh_global_switches("not json", &settings), "not json");
    }

    #[test]
    fn an_incomplete_qa_names_every_model_it_asked() {
        let acc = staged(json!([
            {"stage": "vision", "complete": false, "remaining": [], "attempts": [
                {"model": "series/model", "reason": "deadline", "elapsedMs": 55000},
                {"model": "fallback/free", "reason": "deadline", "elapsedMs": 55000},
                {"model": "worker/default", "reason": "delivery_uncertain", "elapsedMs": 45200}]},
        ]));
        let cause = qa_incomplete_cause(&acc).unwrap();
        assert!(cause.starts_with("vision QA stopped at worker/default: delivery_uncertain"));
        assert!(cause.ends_with(
            "; tried before it: series/model: no answer before the deadline after 55.0 s; \
             fallback/free: no answer before the deadline after 55.0 s"
        ));
    }

    #[test]
    fn a_complete_vision_stage_falls_back_to_the_text_record_or_nothing() {
        let text_only = staged(json!([
            {"stage": "text", "complete": false, "remaining": ["t2"], "attempts": [
                {"model": "t1", "reason": "deadline", "elapsedMs": 55000}]},
            {"stage": "vision", "complete": true, "attempts": []},
        ]));
        let cause = qa_incomplete_cause(&text_only).unwrap();
        assert!(cause.starts_with("text QA stopped at t1: no answer before the deadline"));
        assert!(!cause.contains("chain exhausted"));
        assert_eq!(
            qa_incomplete_cause(&staged(
                json!([{"stage": "vision", "complete": false, "attempts": []}])
            )),
            Some("vision QA had no model to ask".into())
        );
        assert_eq!(
            qa_incomplete_cause(&json!({"qaResponseIntegrity": {"complete": false}})),
            None
        );
    }

    #[test]
    fn a_rung_skipped_for_the_late_backlog_says_so() {
        let acc = staged(json!([
            {"stage": "vision", "complete": false, "remaining": [], "attempts": [
                {"model": "v1", "reason": "late_backlog", "elapsedMs": 0}]},
        ]));
        let cause = qa_incomplete_cause(&acc).unwrap();
        assert!(cause.starts_with(
            "vision QA stopped at v1: skipped while too many calls past their deadline were still running"
        ));
    }

    fn id() -> String {
        Uuid::new_v4().to_string()
    }
    fn accounting(targets: &[&String], complete: bool) -> Value {
        json!({"qaTargetIds": targets, "qaResponseIntegrity": {"complete": complete, "errors":
               if complete { json!([]) } else { json!(["missing verdict for x"]) }}})
    }
    fn verdict(region: &str, status: &str) -> Value {
        json!({"regionId": region, "qaStatus": status})
    }

    fn skipping(targets: &[&String], skipped: &[&String]) -> Value {
        let mut acc = accounting(targets, true);
        acc["qaSkipped"] = json!(
            skipped
                .iter()
                .map(|id| json!({"regionId": id, "reason": "the region has no box"}))
                .collect::<Vec<_>>()
        );
        acc
    }

    #[test]
    fn a_skipped_region_counts_as_accounted_for() {
        let (a, b) = (id(), id());
        let shown: BTreeSet<String> = [a.clone(), b.clone()].into();
        let results = [verdict(&a, "passed")];
        assert!(qa_coverage_problems(&results, &skipping(&[&a], &[&b]), &shown).is_empty());
        // Without the skip report the same callback is a gap, as before.
        let problems = qa_coverage_problems(&results, &accounting(&[&a], true), &shown);
        assert_eq!(
            problems,
            vec![format!("displayed region {b} was not submitted to QA")]
        );
    }

    #[test]
    fn a_skipped_region_cannot_also_be_judged() {
        let a = id();
        let shown: BTreeSet<String> = [a.clone()].into();
        let problems =
            qa_coverage_problems(&[verdict(&a, "passed")], &skipping(&[&a], &[&a]), &shown);
        assert!(
            problems.contains(&format!("region {a} is both judged and skipped")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_verdict_for_a_skipped_region_is_foreign() {
        let (a, b) = (id(), id());
        let shown: BTreeSet<String> = [a.clone(), b.clone()].into();
        let results = [verdict(&a, "passed"), verdict(&b, "failed")];
        let problems = qa_coverage_problems(&results, &skipping(&[&a], &[&b]), &shown);
        assert!(
            problems.contains(&format!("verdict for foreign region {b}")),
            "{problems:?}"
        );
    }

    #[test]
    fn a_malformed_skip_report_is_rejected() {
        let a = id();
        let shown: BTreeSet<String> = [a.clone()].into();
        let mut acc = accounting(&[&a], true);
        acc["qaSkipped"] = json!([{"reason": "no id"}]);
        assert!(!qa_coverage_problems(&[verdict(&a, "passed")], &acc, &shown).is_empty());
        acc["qaSkipped"] = json!([{"regionId": "not-a-uuid"}]);
        assert!(!qa_coverage_problems(&[verdict(&a, "passed")], &acc, &shown).is_empty());
    }

    #[test]
    fn complete_set_has_no_problems() {
        let (a, b) = (id(), id());
        let shown: BTreeSet<String> = [a.clone(), b.clone()].into();
        let results = [verdict(&a, "passed"), verdict(&b, "reject_sfx")];
        assert!(qa_coverage_problems(&results, &accounting(&[&a, &b], true), &shown).is_empty());
    }

    #[test]
    fn every_kind_of_gap_is_reported() {
        let (a, b, c) = (id(), id(), id());
        let shown: BTreeSet<String> = [a.clone(), b.clone(), c.clone()].into();
        let results = [
            verdict(&a, "passed"),
            verdict(&a, "passed"),
            verdict(&id(), "passed"),
            verdict(&b, "direct_fix"),
            json!({"qaStatus": "passed"}),
        ];
        let problems = qa_coverage_problems(&results, &accounting(&[&a, &b], false), &shown);
        let joined = problems.join("\n");
        for expected in [
            format!("duplicate verdict for {a}"),
            "verdict for foreign region".into(),
            format!("malformed verdict for {b}"),
            "verdict without regionId".into(),
            format!("displayed region {c} was not submitted to QA"),
            "model response: missing verdict for x".into(),
        ] {
            assert!(joined.contains(&expected), "{expected} not in {joined}");
        }
    }

    #[test]
    fn empty_response_for_submitted_targets_is_incomplete() {
        let a = id();
        let shown: BTreeSet<String> = [a.clone()].into();
        let problems = qa_coverage_problems(&[], &accounting(&[&a], true), &shown);
        assert_eq!(problems, vec![format!("missing verdict for {a}")]);
    }

    #[test]
    fn missing_accounting_fails_closed() {
        let problems = qa_coverage_problems(&[], &json!({}), &BTreeSet::new());
        assert_eq!(problems.len(), 1);
        let problems = qa_coverage_problems(&[], &json!({"qaTargetIds": []}), &BTreeSet::new());
        assert_eq!(
            problems,
            vec!["QA callback carries no response-integrity report"]
        );
    }

    #[test]
    fn a_page_with_nothing_to_judge_passes() {
        assert!(qa_coverage_problems(&[], &accounting(&[], true), &BTreeSet::new()).is_empty());
    }
}
