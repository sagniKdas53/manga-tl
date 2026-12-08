//! ChapterExportService parity tests (ChapterExportServiceTest port): the ZIP carries
//! page images + meta-data.json with layer model/cost/qa metadata, the export id is a
//! content hash (identical rebuild = cache hit, no second upload), and success/failure
//! reaches the user as EXPORT_SUCCESS / EXPORT_ERROR pending notifications.
//!
//! Requires REAL Postgres + Valkey + the throwaway MinIO on :19000.

use axum::Router;
use std::io::Read;
use uuid::Uuid;

use manga_backend::config::{DatabaseConfig, MinioConfig};
use manga_backend::db;
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::redis_service::RedisService;
use manga_backend::state::AppState;

const SECRET: &str = "test-secret-long-enough-for-hmac-signing-1234567890";

fn db_config_from_env() -> Option<DatabaseConfig> {
    let url = std::env::var("SPRING_DATASOURCE_URL").ok()?;
    let rest = url.strip_prefix("jdbc:postgresql://")?;
    let (hostport, name) = rest.split_once('/')?;
    let (host, port) = match hostport.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
        None => (hostport.to_string(), 5432),
    };
    Some(DatabaseConfig {
        host,
        port,
        name: name.to_string(),
        user: std::env::var("SPRING_DATASOURCE_USERNAME").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("SPRING_DATASOURCE_PASSWORD").unwrap_or_default(),
    })
}

fn minio_from_env() -> Option<MinioConfig> {
    let endpoint = std::env::var("MINIO_TEST_ENDPOINT").ok()?;
    Some(MinioConfig {
        endpoint,
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    })
}

async fn app() -> Option<(Router, sqlx::PgPool, AppState, RedisService)> {
    let pool = db::connect(&db_config_from_env()?).await.ok()?;
    let addr = std::env::var("REDIS_TEST_ADDR").ok()?;
    let (host, port) = addr.split_once(':')?;
    let redis = RedisService::connect(host, port.parse().expect("numeric port"))
        .await
        .expect("redis connect");
    let minio = minio_from_env()?;
    let storage = MinioService::new(&minio);
    storage.ensure_bucket().await;
    let config = manga_backend::config::Config {
        context_path: "/tlhub".into(),
        port: 0,
        development: true,
        database: DatabaseConfig {
            host: "localhost".into(),
            port: 5432,
            name: "test".into(),
            user: "postgres".into(),
            password: "pw".into(),
        },
        jwt_secret: None,
        internal_api_token: None,
        jwt_expiration_ms: 3_600_000,
        self_hosted_admin: false,
        minio: minio.clone(),
        redis: manga_backend::config::RedisConfig {
            host: "localhost".into(),
            port: 6379,
        },
    };
    let state = AppState::new(
        config,
        pool.clone(),
        JwtUtils::new(SECRET.into(), 3_600_000),
        storage,
        Some(std::sync::Arc::new(redis.clone())),
    );
    Some((
        manga_backend::routes::build_router(state.clone()),
        pool,
        state,
        redis,
    ))
}

/// Minimal 1x1 PNG.
fn png_bytes() -> Vec<u8> {
    const BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(BASE64)
        .expect("png fixture")
}

async fn seed_chapter_with_page(pool: &sqlx::PgPool, storage: &MinioService) -> (Uuid, Uuid, Uuid) {
    sqlx::query("DELETE FROM series WHERE title LIKE '__export-e2e-%'")
        .execute(pool)
        .await
        .expect("pre-cleanup");

    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language, target_language) \
         VALUES ($1, now(), now(), '__export-e2e-series__', 'rightToLeft', 'ja', 'en')",
    )
    .bind(series_id)
    .execute(pool)
    .await
    .expect("series");

    let chapter_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, title, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 3.0, 'Exported Chapter', now(), now(), TRUE, $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .execute(pool)
    .await
    .expect("chapter");

    let image_id = Uuid::new_v4();
    let storage_path = format!("originals/{image_id}.png");
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), '001.jpg', $2, 'hash-export', 1, 1)",
    )
    .bind(image_id)
    .bind(&storage_path)
    .execute(pool)
    .await
    .expect("image");

    // The original bytes the export will package.
    storage
        .upload_bytes(&storage_path, png_bytes(), "image/png")
        .await
        .expect("upload original");

    let page_id = Uuid::new_v4();
    sqlx::query("INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)")
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(pool)
        .await
        .expect("page");

    let logical_scene_sha256 = "b".repeat(64);
    let rendered_png_sha256 = "c".repeat(64);
    let rendered_path =
        format!("rendered/revisions/{page_id}/0/{logical_scene_sha256}/{rendered_png_sha256}.png");
    let rendered = image::RgbaImage::from_fn(2, 2, |_, _| image::Rgba([10, 200, 90, 255]));
    let mut rendered_cursor = std::io::Cursor::new(Vec::new());
    rendered
        .write_to(&mut rendered_cursor, image::ImageFormat::Png)
        .expect("encode immutable render");
    let rendered_bytes = rendered_cursor.into_inner();
    storage
        .upload_bytes(&rendered_path, rendered_bytes, "image/png")
        .await
        .expect("upload immutable render");
    let render_job_id = format!("__export-render-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, created_at, updated_at) \
         VALUES ($1, 'render', 'COMPLETED', $2, now(), now())",
    )
    .bind(&render_job_id)
    .bind(image_id)
    .execute(pool)
    .await
    .expect("render job");
    sqlx::query(
        "INSERT INTO page_scene_snapshots \
         (page_id, revision, contract_version, source_sha256, logical_scene_sha256, scene_json) \
         VALUES ($1, 0, 'page-scene/v1', repeat('a', 64), $2, '{}'::jsonb)",
    )
    .bind(page_id)
    .bind(&logical_scene_sha256)
    .execute(pool)
    .await
    .expect("scene snapshot");
    sqlx::query(
        "INSERT INTO page_render_jobs \
         (job_id, page_id, page_revision, logical_scene_sha256, rendered_png_sha256, \
          rendered_png_storage_path, status, diagnostics_json, completed_at) \
         VALUES ($1, $2, 0, $3, $4, $5, 'succeeded', '[]'::jsonb, now())",
    )
    .bind(&render_job_id)
    .bind(page_id)
    .bind(&logical_scene_sha256)
    .bind(&rendered_png_sha256)
    .bind(&rendered_path)
    .execute(pool)
    .await
    .expect("render ledger");
    sqlx::query(
        "UPDATE pages SET current_render_job_id = $1, last_rendered_at = now() WHERE id = $2",
    )
    .bind(&render_job_id)
    .bind(page_id)
    .execute(pool)
    .await
    .expect("current render pointer");

    // A translation layer carrying model/cost/qa metadata like the pipeline leaves it.
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, created_at, metadata_json, target_language, type, visible, z_order, page_id) \
         VALUES ($1, now(), $2, 'en', 'translation', TRUE, 1, $3)",
    )
    .bind(layer_id)
    .bind(serde_json::json!({
        "model": "test-model",
        "cost": {"estimated_cost": 0.05},
        "qa": {"status": "manual_review"}
    }))
    .bind(page_id)
    .execute(pool)
    .await
    .expect("layer");

    sqlx::query(
        "INSERT INTO layer_elements (id, text, size, font, font_style, font_weight, x, y, auto_size, word_wrap, overflow, visible, is_manually_edited, box_shape, max_width, max_height, rotation, layer_id) \
         VALUES ($1, 'Hello', 16.0, 'Comic Neue', 'normal', 'normal', 10.0, 20.0, FALSE, FALSE, FALSE, TRUE, FALSE, 'rectangular', 150, 80, 0.0, $2)",
    )
    .bind(Uuid::new_v4())
    .bind(layer_id)
    .execute(pool)
    .await
    .expect("element");

    (series_id, chapter_id, image_id)
}

async fn cleanup_series(pool: &sqlx::PgPool, series_id: Uuid) {
    let _ = sqlx::query(
        "DELETE FROM layer_elements WHERE layer_id IN (SELECT l.id FROM layers l JOIN pages p ON p.id=l.page_id WHERE p.chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM layers WHERE page_id IN (SELECT id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM job_costs WHERE image_id IN (SELECT image_id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "UPDATE pages SET current_render_job_id = NULL \
         WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id = $1)",
    )
    .bind(series_id)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM page_render_jobs WHERE page_id IN ( \
             SELECT id FROM pages WHERE chapter_id IN ( \
                 SELECT id FROM chapters WHERE series_id = $1 \
             ) \
         )",
    )
    .bind(series_id)
    .execute(pool)
    .await;
    let _ = sqlx::query(
        "DELETE FROM jobs WHERE image_id IN (SELECT image_id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1)",
    )
    .bind(series_id)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE series_id=$1")
        .bind(series_id)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id=$1")
        .bind(series_id)
        .execute(pool)
        .await;
}

async fn pending_notifications(redis: &RedisService, user_id: Uuid) -> Vec<serde_json::Value> {
    redis
        .list_range(&format!("notifications:user:{user_id}"))
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|j| serde_json::from_str(j).ok())
        .collect()
}

#[tokio::test]
async fn export_zip_metadata_cache_hit_and_notifications() {
    let Some((_app, pool, state, redis)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };

    let user_id = Uuid::new_v4();
    let (series_id, chapter_id, _image_id) = seed_chapter_with_page(&pool, &state.storage).await;
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;

    // --- first build: uploads exports/{chapter}_{hash}.zip ---
    manga_backend::export::build_and_upload_export(state.clone(), chapter_id, Some(user_id), false)
        .await;

    let keys = state
        .storage
        .list_keys_under_prefix(&format!("exports/{chapter_id}_"))
        .await;
    assert_eq!(keys.len(), 1, "exactly one cached zip: {keys:?}");
    let cache_key = keys[0].clone();
    assert!(cache_key.ends_with(".zip"));
    let hash_part = cache_key
        .rsplit('_')
        .next()
        .unwrap()
        .trim_end_matches(".zip");
    assert_eq!(hash_part.len(), 64, "export id embeds a sha256 hex digest");

    // ZIP contents: the page image plus meta-data.json.
    let zip_bytes = state
        .storage
        .download_bytes(&cache_key)
        .await
        .expect("cached zip");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).expect("zip opens");
    assert_eq!(archive.len(), 2, "one page entry + meta-data.json");
    let names: Vec<String> = archive
        .file_names()
        .map(|n| n.expect("entry name").into_owned())
        .collect();
    assert!(names.iter().any(|n| n == "meta-data.json"));
    assert!(names.iter().any(|n| n.ends_with(".png")));
    let meta_json = archive.by_name("meta-data.json").expect("meta entry");
    let meta: serde_json::Value =
        serde_json::from_reader(std::io::BufReader::new(meta_json)).expect("meta-data.json parses");
    assert_eq!(meta["chapterNumber"], 3.0);
    assert_eq!(meta["chapterTitle"], "Exported Chapter");
    assert_eq!(
        meta["seriesTitle"], "__export-e2e-series__",
        "series title resolved for the document"
    );
    let pages = meta["pages"].as_array().expect("pages array");
    assert_eq!(pages.len(), 1);
    let layers = pages[0]["layers"].as_array().expect("page layers array");
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["model"], "test-model", "layer model recorded");
    assert_eq!(
        layers[0]["estimated_cost"], 0.05,
        "layer cost accumulated from metadata"
    );
    assert_eq!(
        layers[0]["metadataJson"]["qa"]["status"], "manual_review",
        "qa verdict travels inside metadataJson"
    );

    // The upload was a .jpg; the entry holds the rendered PNG, so it is named .png.
    let mut page_entry = archive.by_name("001.png").expect("rendered page entry");
    let mut archived_page = Vec::new();
    page_entry
        .read_to_end(&mut archived_page)
        .expect("read rendered page entry");
    drop(page_entry);
    let artifact_path: String = sqlx::query_scalar(
        "SELECT rendered_png_storage_path FROM page_render_jobs \
         WHERE page_id IN (SELECT id FROM pages WHERE chapter_id = $1)",
    )
    .bind(chapter_id)
    .fetch_one(&pool)
    .await
    .expect("artifact path");
    let artifact_bytes = state
        .storage
        .download_bytes(&artifact_path)
        .await
        .expect("artifact bytes");
    assert_eq!(
        archived_page, artifact_bytes,
        "exports package the current immutable render, never the original fallback"
    );

    // Success notification queued for the offline user.
    let notes = pending_notifications(&redis, user_id).await;
    assert!(
        notes.iter().any(|n| n["type"] == "EXPORT_SUCCESS"),
        "EXPORT_SUCCESS pending: {notes:?}"
    );
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;

    // --- identical rebuild is a CACHE HIT: same object, no second upload ---
    state
        .storage
        .delete_quietly(&format!("originals/{_image_id}.png"))
        .await;
    manga_backend::export::build_and_upload_export(state.clone(), chapter_id, Some(user_id), false)
        .await;
    let keys_after = state
        .storage
        .list_keys_under_prefix(&format!("exports/{chapter_id}_"))
        .await;
    assert_eq!(
        keys_after,
        vec![cache_key.clone()],
        "cache hit keeps the object"
    );
    let notes = pending_notifications(&redis, user_id).await;
    assert!(
        notes.iter().any(|n| n["type"] == "EXPORT_SUCCESS"),
        "cache hit still notifies"
    );
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;

    // --- failure paths notify with EXPORT_ERROR ---
    let unknown = Uuid::new_v4();
    manga_backend::export::build_and_upload_export(state.clone(), unknown, Some(user_id), false)
        .await;
    let notes = pending_notifications(&redis, user_id).await;
    let error_note = notes
        .iter()
        .find(|n| n["type"] == "EXPORT_ERROR")
        .expect("EXPORT_ERROR for missing chapter");
    assert!(
        error_note["message"]
            .as_str()
            .unwrap()
            .starts_with("Chapter not found"),
        "error message names the problem: {error_note}"
    );
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;

    // Chapter without pages fails too.
    let empty_series = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), '__export-e2e-empty__', 'rightToLeft', 'ja')",
    )
    .bind(empty_series)
    .execute(&pool)
    .await
    .expect("empty series");
    let empty_chapter = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 1, now(), now(), TRUE, $2)",
    )
    .bind(empty_chapter)
    .bind(empty_series)
    .execute(&pool)
    .await
    .expect("empty chapter");
    manga_backend::export::build_and_upload_export(
        state.clone(),
        empty_chapter,
        Some(user_id),
        false,
    )
    .await;
    let notes = pending_notifications(&redis, user_id).await;
    let error_note = notes
        .iter()
        .find(|n| n["type"] == "EXPORT_ERROR")
        .expect("EXPORT_ERROR for empty chapter");
    assert_eq!(error_note["message"], "No pages in chapter");

    // --- clearChapterExports lists under the chapter-embedded prefix ---
    manga_backend::export::clear_chapter_exports(&state, chapter_id).await;
    let keys_after_clear = state
        .storage
        .list_keys_under_prefix(&format!("exports/{chapter_id}_"))
        .await;
    assert!(keys_after_clear.is_empty(), "clear removes the cached zip");

    // A newer scene makes the old success ineligible. Export must report the new revision as
    // pending instead of silently packaging the original or the old immutable artifact.
    let page_id: Uuid = sqlx::query_scalar("SELECT id FROM pages WHERE chapter_id = $1")
        .bind(chapter_id)
        .fetch_one(&pool)
        .await
        .expect("export page");
    sqlx::query("UPDATE pages SET scene_revision = 1 WHERE id = $1")
        .bind(page_id)
        .execute(&pool)
        .await
        .expect("advance scene revision");
    sqlx::query(
        "INSERT INTO page_scene_snapshots \
         (page_id, revision, contract_version, source_sha256, logical_scene_sha256, scene_json) \
         VALUES ($1, 1, 'page-scene/v1', repeat('a', 64), repeat('d', 64), '{}'::jsonb)",
    )
    .bind(page_id)
    .execute(&pool)
    .await
    .expect("pending scene snapshot");
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;
    manga_backend::export::build_and_upload_export(state.clone(), chapter_id, Some(user_id), false)
        .await;
    let notes = pending_notifications(&redis, user_id).await;
    let pending_error = notes
        .iter()
        .find(|n| n["type"] == "EXPORT_ERROR")
        .expect("pending scene export failure");
    assert!(
        pending_error["message"]
            .as_str()
            .unwrap_or_default()
            .contains("has no current rendered artifact"),
        "a pending revision cannot fall back: {pending_error}"
    );

    // --- #205: the project export needs no render, so the pending revision does not stop it ---
    let image_id: Uuid = sqlx::query_scalar("SELECT image_id FROM pages WHERE id = $1")
        .bind(page_id)
        .fetch_one(&pool)
        .await
        .expect("export image");
    state
        .storage
        .upload_bytes(
            &format!("originals/{image_id}.png"),
            png_bytes(),
            "image/png",
        )
        .await
        .expect("re-upload original");
    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;
    manga_backend::export::build_and_upload_export_of(
        state.clone(),
        chapter_id,
        Some(user_id),
        false,
        manga_backend::export::ExportKind::Project,
    )
    .await;
    let notes = pending_notifications(&redis, user_id).await;
    assert!(
        notes.iter().any(|n| n["type"] == "EXPORT_SUCCESS"),
        "project export succeeds without a render: {notes:?}"
    );
    let keys = state
        .storage
        .list_keys_under_prefix(&format!("exports/{chapter_id}_"))
        .await;
    assert_eq!(keys.len(), 1, "one project zip: {keys:?}");
    assert!(keys[0].ends_with("-project.zip"), "{keys:?}");
    let zip_bytes = state
        .storage
        .download_bytes(&keys[0])
        .await
        .expect("project zip");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)).expect("zip opens");
    let mut names: Vec<String> = archive
        .file_names()
        .map(|n| n.expect("entry name").into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec![
            "index.json",
            "pages/001/original.png",
            "pages/001/project.json"
        ],
        "one flat archive, no ZIP inside it"
    );
    let index: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(
        archive.by_name("index.json").expect("index.json"),
    ))
    .expect("index.json parses");
    assert_eq!(index["format"], "manga-tl/chapter-project");
    assert_eq!(index["pages"][0]["project"], "pages/001/project.json");
    let mut original = Vec::new();
    archive
        .by_name("pages/001/original.png")
        .expect("the original, under its own extension")
        .read_to_end(&mut original)
        .expect("read original");
    assert_eq!(original, png_bytes(), "the upload's own bytes");
    let project: serde_json::Value = serde_json::from_reader(std::io::BufReader::new(
        archive
            .by_name("pages/001/project.json")
            .expect("project.json"),
    ))
    .expect("project.json parses");
    assert_eq!(project["schemaVersion"], 3);
    assert_eq!(project["pageNumber"], 1);
    assert_eq!(project["layers"][0]["type"], "translation");
    assert_eq!(project["layers"][0]["elements"][0]["text"], "Hello");
    assert!(project["exportedAt"].is_string());
    manga_backend::export::clear_chapter_exports(&state, chapter_id).await;

    let _ = redis.delete(&format!("notifications:user:{user_id}")).await;
    cleanup_series(&pool, series_id).await;
    cleanup_series(&pool, empty_series).await;
}
