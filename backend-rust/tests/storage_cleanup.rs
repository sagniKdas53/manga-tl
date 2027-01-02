//! The storage clean-up (#464) against a real Postgres and a real S3 server.
//! Skipped (prints "skipping") when SPRING_DATASOURCE_URL or MINIO_TEST_ENDPOINT is unset.

mod common;

use std::time::Duration;

use manga_backend::config::{DatabaseConfig, MinioConfig, parse_jdbc_url};
use manga_backend::minio::MinioService;
use manga_backend::storage_cleanup::{Mode, Options, RETIRED_MARK, run};
use sqlx::PgPool;
use uuid::Uuid;

/// A run looks at the whole bucket and database, so these tests take turns.
static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Files older than this may go. Long enough for a slow machine to store a file and start a run.
const GRACE_SECS: u64 = 5;

fn storage_at(endpoint: String) -> MinioService {
    let var = |name: &str| std::env::var(name).unwrap_or_else(|_| "minioadmin".into());
    MinioService::new(&MinioConfig {
        endpoint,
        external_url: None,
        access_key: Some(var("MINIO_TEST_ACCESS_KEY")),
        secret_key: Some(var("MINIO_TEST_SECRET_KEY")),
    })
}

async fn services() -> Option<(PgPool, MinioService)> {
    let (Ok(url), Ok(endpoint)) = (
        std::env::var("SPRING_DATASOURCE_URL"),
        std::env::var("MINIO_TEST_ENDPOINT"),
    ) else {
        assert!(
            std::env::var_os("CI").is_none(),
            "SPRING_DATASOURCE_URL and MINIO_TEST_ENDPOINT must be set under CI"
        );
        eprintln!("skipping: SPRING_DATASOURCE_URL or MINIO_TEST_ENDPOINT not set");
        return None;
    };
    common::assert_disposable_services();
    let (host, port, name) = parse_jdbc_url(&url).expect("database url");
    let pool = common::connect(&DatabaseConfig {
        host,
        port,
        name,
        user: std::env::var("SPRING_DATASOURCE_USERNAME").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("SPRING_DATASOURCE_PASSWORD").unwrap_or_default(),
    })
    .await
    .expect("test database");
    let storage = storage_at(endpoint);
    storage.ensure_bucket().await;
    Some((pool, storage))
}

/// Other suites leave unused files behind, so the share limit is off unless a test sets it.
fn options(mode: Mode) -> Options {
    Options {
        mode,
        interval: Duration::from_secs(3600),
        grace: chrono::Duration::seconds(GRACE_SECS as i64),
        max_share: 1.0,
    }
}

async fn outlive_grace() {
    tokio::time::sleep(Duration::from_secs(GRACE_SECS + 2)).await;
}

async fn store(storage: &MinioService, key: &str) {
    storage
        .upload_bytes(key, b"filler".to_vec(), "application/octet-stream")
        .await
        .expect("upload");
}

async fn missing(storage: &MinioService, keys: &[String]) -> Vec<String> {
    let mut gone = Vec::new();
    for key in keys {
        if !storage.exists(key).await {
            gone.push(key.clone());
        }
    }
    gone
}

async fn seed_series(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language, source_language, target_language) \
         VALUES ($1, now(), now(), 'Clean-up test', 'rightToLeft', 'ja', 'ja', 'en')",
    )
    .bind(id)
    .execute(pool)
    .await
    .expect("series");
    id
}

async fn seed_chapter(pool: &PgPool, series: Uuid, number: f64) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, $2, now(), now(), TRUE, $3)",
    )
    .bind(id)
    .bind(number)
    .bind(series)
    .execute(pool)
    .await
    .expect("chapter");
    id
}

/// An image from yesterday with its original and thumbnail stored. Returns (id, keys).
async fn seed_image(pool: &PgPool, storage: &MinioService) -> (Uuid, Vec<String>) {
    let id = Uuid::new_v4();
    let keys = vec![
        format!("originals/{}.png", Uuid::new_v4()),
        format!("thumbnails/{id}.webp"),
    ];
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, thumbnail_storage_path, hash) \
         VALUES ($1, now() - interval '1 day', 'page.png', $2, $3, $4)",
    )
    .bind(id)
    .bind(&keys[0])
    .bind(&keys[1])
    .bind(hash_of(id))
    .execute(pool)
    .await
    .expect("image");
    for key in &keys {
        store(storage, key).await;
    }
    (id, keys)
}

fn hash_of(image: Uuid) -> String {
    format!("{:0>64}", image.simple().to_string())
}

async fn hash_in_db(pool: &PgPool, image: Uuid) -> String {
    sqlx::query_scalar("SELECT hash FROM images WHERE id = $1")
        .bind(image)
        .fetch_one(pool)
        .await
        .expect("image row")
}

async fn seed_page(pool: &PgPool, chapter: Uuid, number: i32, image: Uuid) -> Uuid {
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, $2, $3, $4)",
    )
    .bind(id)
    .bind(number)
    .bind(chapter)
    .bind(image)
    .execute(pool)
    .await
    .expect("page");
    id
}

/// A page's recorded render and everything stored for it. Returns the keys.
async fn seed_render(
    pool: &PgPool,
    storage: &MinioService,
    page: Uuid,
    image: Uuid,
) -> Vec<String> {
    let job = Uuid::new_v4().to_string();
    let scene = hash_of(page);
    let png = hash_of(Uuid::new_v4());
    let patch = hash_of(Uuid::new_v4());
    let render = format!("rendered/revisions/{page}/1/{scene}/{png}.png");
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, payload) \
         VALUES ($1, 'render', 'COMPLETED', $2, $3, '{}')",
    )
    .bind(&job)
    .bind(image)
    .bind(page)
    .execute(pool)
    .await
    .expect("job");
    sqlx::query(
        "INSERT INTO page_scene_snapshots (page_id, revision, contract_version, source_sha256, logical_scene_sha256, scene_json) \
         VALUES ($1, 1, 'page-scene/v1', $2, $2, '{}'::jsonb)",
    )
    .bind(page)
    .bind(&scene)
    .execute(pool)
    .await
    .expect("snapshot");
    sqlx::query(
        "INSERT INTO page_render_jobs (job_id, page_id, page_revision, logical_scene_sha256, rendered_png_sha256, rendered_png_storage_path, status) \
         VALUES ($1, $2, 1, $3, $4, $5, 'succeeded')",
    )
    .bind(&job)
    .bind(page)
    .bind(&scene)
    .bind(&png)
    .bind(&render)
    .execute(pool)
    .await
    .expect("render job");
    let keys = vec![
        render,
        format!("thumbnails/rendered/{png}.webp"),
        format!("scene-assets/{page}/{patch}.png"),
    ];
    for key in &keys {
        store(storage, key).await;
    }
    keys
}

async fn drop_series(pool: &PgPool, series: Uuid) {
    sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series)
        .execute(pool)
        .await
        .expect("series delete");
}

#[tokio::test]
async fn a_deleted_chapter_is_swept_but_shared_and_young_files_stay() {
    let Some((pool, storage)) = services().await else {
        return;
    };
    let _turn = ONE_AT_A_TIME.lock().await;
    let series = seed_series(&pool).await;
    let doomed = seed_chapter(&pool, series, 1.0).await;
    let kept = seed_chapter(&pool, series, 2.0).await;
    let (own_image, own_files) = seed_image(&pool, &storage).await;
    let (shared_image, mut kept_files) = seed_image(&pool, &storage).await;
    let doomed_page = seed_page(&pool, doomed, 1, own_image).await;
    seed_page(&pool, doomed, 2, shared_image).await;
    let kept_page = seed_page(&pool, kept, 1, shared_image).await;
    let page_files = seed_render(&pool, &storage, doomed_page, own_image).await;
    kept_files.extend(seed_render(&pool, &storage, kept_page, shared_image).await);
    let foreign = format!("something-else/{}.bin", Uuid::new_v4());
    store(&storage, &foreign).await;
    kept_files.push(foreign.clone());

    // What `delete_chapter` runs; the pages and their renders go by cascade.
    sqlx::query("DELETE FROM chapters WHERE id = $1")
        .bind(doomed)
        .execute(&pool)
        .await
        .expect("chapter delete");
    outlive_grace().await;
    let young = format!("originals/{}.png", Uuid::new_v4());
    store(&storage, &young).await;

    let dry = run(&pool, &storage, &options(Mode::DryRun))
        .await
        .expect("dry run");
    assert!(dry.plan.delete.contains(&page_files[0]));
    assert_eq!(dry.deleted, 0);
    assert!(missing(&storage, &page_files).await.is_empty());
    assert_eq!(hash_in_db(&pool, own_image).await, hash_of(own_image));

    // A run that is refused changes nothing either.
    let strict = Options {
        max_share: 0.0,
        ..options(Mode::On)
    };
    let refused = run(&pool, &storage, &strict).await.expect("refused run");
    assert!(refused.plan.refused.is_some());
    assert!(missing(&storage, &page_files).await.is_empty());
    assert_eq!(hash_in_db(&pool, own_image).await, hash_of(own_image));

    let first = run(&pool, &storage, &options(Mode::On))
        .await
        .expect("first run");
    assert_eq!(first.failed, 0);
    assert_eq!(missing(&storage, &page_files).await, page_files);
    assert!(
        missing(&storage, &own_files).await.is_empty(),
        "images wait a run"
    );
    assert!(storage.exists(&young).await, "a young file stays");
    assert_eq!(
        hash_in_db(&pool, own_image).await,
        format!("{RETIRED_MARK}{}", hash_of(own_image))
    );

    run(&pool, &storage, &options(Mode::On))
        .await
        .expect("second run");
    assert_eq!(missing(&storage, &own_files).await, own_files);
    assert!(missing(&storage, &kept_files).await.is_empty());
    assert_eq!(hash_in_db(&pool, shared_image).await, hash_of(shared_image));

    drop_series(&pool, series).await;
    storage.delete_quietly(&foreign).await;
}

/// An upload can find an image's row just before a run hides it, and attach its page after.
#[tokio::test]
async fn an_image_that_gets_a_page_back_keeps_its_files() {
    let Some((pool, storage)) = services().await else {
        return;
    };
    let _turn = ONE_AT_A_TIME.lock().await;
    let series = seed_series(&pool).await;
    let chapter = seed_chapter(&pool, series, 1.0).await;
    let (other_image, _) = seed_image(&pool, &storage).await;
    seed_page(&pool, chapter, 1, other_image).await;
    let (image, files) = seed_image(&pool, &storage).await;
    outlive_grace().await;

    run(&pool, &storage, &options(Mode::On))
        .await
        .expect("first run");
    assert!(hash_in_db(&pool, image).await.starts_with(RETIRED_MARK));
    seed_page(&pool, chapter, 2, image).await;

    run(&pool, &storage, &options(Mode::On))
        .await
        .expect("second run");
    assert_eq!(hash_in_db(&pool, image).await, hash_of(image));
    assert!(missing(&storage, &files).await.is_empty());

    drop_series(&pool, series).await;
}

#[tokio::test]
async fn a_database_or_listing_error_deletes_nothing() {
    let Some((pool, storage)) = services().await else {
        return;
    };
    let _turn = ONE_AT_A_TIME.lock().await;
    let series = seed_series(&pool).await;
    let chapter = seed_chapter(&pool, series, 1.0).await;
    let (image, _) = seed_image(&pool, &storage).await;
    seed_page(&pool, chapter, 1, image).await;
    let unused = vec![format!("originals/{}.png", Uuid::new_v4())];
    store(&storage, &unused[0]).await;
    outlive_grace().await;

    // One table is missing, so the run fails part-way through reading what is in use, not at its
    // first query. It is put back before anything is checked.
    let rename = async |sql: &'static str| {
        sqlx::query(sql).execute(&pool).await.expect("rename");
    };
    rename("ALTER TABLE page_render_jobs RENAME TO page_render_jobs_away").await;
    let broken = run(&pool, &storage, &options(Mode::On)).await;
    rename("ALTER TABLE page_render_jobs_away RENAME TO page_render_jobs").await;
    let err = broken.expect_err("a missing table");
    assert!(err.contains("page_render_jobs"), "{err}");
    assert!(missing(&storage, &unused).await.is_empty());

    // Nothing listens on port 1.
    let unreachable = storage_at("http://127.0.0.1:1".into());
    run(&pool, &unreachable, &options(Mode::On))
        .await
        .expect_err("no storage");
    assert!(missing(&storage, &unused).await.is_empty());

    // The same file goes once the database answers.
    run(&pool, &storage, &options(Mode::On)).await.expect("run");
    assert_eq!(missing(&storage, &unused).await, unused);

    drop_series(&pool, series).await;
}
