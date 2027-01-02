//! End-to-end pipeline tests: drive the internal worker API exactly like the real
//! Python worker — startPipeline → panel → ocr → layout → translation → render → qa —
//! plus the token guard, job status PATCH and duplicate-callback idempotency.
//!
//! Requires a REAL Postgres + Valkey (env-gated like every integration suite).

mod common;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use manga_backend::config::Config;
use manga_backend::config::{DatabaseConfig, MinioConfig, RedisConfig};
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::redis_service::RedisService;
use manga_backend::state::AppState;

const SECRET: &str = "test-secret-long-enough-for-hmac-signing-1234567890";
const INTERNAL_TOKEN: &str = "test-internal-token";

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

async fn app() -> Option<(
    Router,
    sqlx::PgPool,
    Arc<RedisService>,
    manga_backend::state::AppState,
)> {
    let database = db_config_from_env()?;
    let pool = match common::connect(&database).await {
        Ok(pool) => pool,
        Err(err) => {
            eprintln!("skipping internal endpoint tests: database connection failed: {err}");
            return None;
        }
    };
    let addr = std::env::var("REDIS_TEST_ADDR").ok()?;
    let (host, port) = addr.split_once(':')?;
    let redis = Arc::new(
        RedisService::connect(host, port.parse().expect("numeric port"))
            .await
            .expect("redis connect"),
    );

    // The throwaway stack publishes MinIO on a deliberately disjoint port (scripts/test-env.sh);
    // the hardcoded 9000 here only ever worked when the serving stack happened to be up.
    let minio = MinioConfig {
        endpoint: std::env::var("MINIO_TEST_ENDPOINT")
            .unwrap_or_else(|_| "http://localhost:9000".into()),
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    };
    let mut config = Config {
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
        internal_api_token: Some(INTERNAL_TOKEN.into()),
        jwt_expiration_ms: 3_600_000,
        self_hosted_admin: false,
        minio: minio.clone(),
        redis: RedisConfig {
            host: "localhost".into(),
            port: 6379,
        },
    };
    let _ = &mut config;

    // The disposable MinIO container starts empty. Match the production startup and the other
    // HTTP suites so callbacks can stage their attempt-scoped render artifact.
    let storage = MinioService::new(&minio);
    storage.ensure_bucket().await;
    let state = AppState::new(
        config,
        pool.clone(),
        JwtUtils::new(SECRET.into(), 3_600_000),
        storage,
        Some(redis.clone()),
    );
    let router = manga_backend::routes::build_router(state.clone());
    Some((router, pool, redis, state))
}

async fn request(
    app: &Router,
    method: &str,
    uri: &str,
    token_header: Option<(&str, &str)>,
    body: Option<String>,
) -> (StatusCode, String, String) {
    let headers: Vec<(String, String)> = token_header
        .into_iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    request_with_headers(app, method, uri, &headers, body).await
}

async fn request_with_headers(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(String, String)],
    body: Option<String>,
) -> (StatusCode, String, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if body.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.unwrap_or_default())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).to_string(),
    )
}

fn internal(
    token_header: Option<(&'static str, &'static str)>,
) -> Option<(&'static str, &'static str)> {
    token_header.or(Some(("X-Internal-Token", INTERNAL_TOKEN)))
}

/// Everything `rq_tasks.process_job_rq` puts on the wire for a job it is running: the internal
/// token plus the four attempt-identity headers, read out of the job row so a test speaks as the
/// attempt the backend actually dispatched.
///
/// Reading them rather than inventing them is the point. A test that made up an attempt number or
/// a lease token would be testing a fiction; a test that copies the row is a superseded-attempt
/// test the moment the row moves on underneath it.
async fn worker_headers(pool: &sqlx::PgPool, job_id: &str) -> Vec<(String, String)> {
    let (attempt, input_generation, lease_token): (Option<i32>, i32, Option<String>) =
        sqlx::query_as("SELECT attempt, input_generation, lease_token FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(pool)
            .await
            .expect("job row for worker headers");
    vec![
        ("X-Internal-Token".into(), INTERNAL_TOKEN.into()),
        ("X-Job-Id".into(), job_id.into()),
        ("X-Job-Attempt".into(), attempt.unwrap_or(1).to_string()),
        ("X-Input-Generation".into(), input_generation.to_string()),
        ("X-Lease-Token".into(), lease_token.unwrap_or_default()),
    ]
}

/// POST a result callback the way the worker does: the body, plus the identity of the job the
/// body names.
async fn worker_post(
    app: &Router,
    pool: &sqlx::PgPool,
    uri: &str,
    body: &serde_json::Value,
) -> (StatusCode, String, String) {
    let job_id = body["jobId"]
        .as_str()
        .expect("a callback body names the job it reports on")
        .to_string();
    let headers = worker_headers(pool, &job_id).await;
    request_with_headers(app, "POST", uri, &headers, Some(body.to_string())).await
}

/// PATCH a job's status the way the worker does.
async fn worker_status(
    app: &Router,
    pool: &sqlx::PgPool,
    job_id: &str,
    body: serde_json::Value,
) -> (StatusCode, String, String) {
    let headers = worker_headers(pool, job_id).await;
    request_with_headers(
        app,
        "PATCH",
        &format!("/tlhub/api/internal/jobs/{job_id}/status"),
        &headers,
        Some(body.to_string()),
    )
    .await
}

/// Pop the entry for one page off a shared stage queue, putting any neighbour's entries back.
///
/// `queue:*` keys are global Redis lists. `QUEUE_GUARD` stops two tests in this binary racing on
/// them, but it cannot clear what an aborted run left behind, and a stale payload popped here
/// reads as this page's job and fails the assertions in a thoroughly confusing way.
async fn pop_for_page(
    redis: &RedisService,
    queue: &str,
    page_id: Uuid,
) -> Option<serde_json::Value> {
    let mut put_back = Vec::new();
    let mut found = None;
    while let Some(raw) = redis.pop_from_queue(queue).await.unwrap() {
        let job: serde_json::Value = serde_json::from_str(&raw).unwrap();
        if job["pageId"] == page_id.to_string() {
            found = Some(job);
            break;
        }
        put_back.push(raw);
    }
    for raw in put_back {
        redis.push_to_queue(queue, &raw).await.unwrap();
    }
    found
}

/// Run a stage end to end the way a worker does: win the start compare-and-swap on the PENDING
/// row, then post the result callback for it. Tests that are about the CAS or about a *duplicate*
/// delivery call `worker_starts` / `worker_post` separately, because a duplicate delivery does
/// not get to start the job again.
async fn worker_runs(
    app: &Router,
    pool: &sqlx::PgPool,
    uri: &str,
    body: &serde_json::Value,
) -> (StatusCode, String, String) {
    let job_id = body["jobId"]
        .as_str()
        .expect("a callback body names the job it reports on")
        .to_string();
    worker_starts(app, pool, &job_id).await;
    worker_post(app, pool, uri, body).await
}

/// Take a job from PENDING to PROCESSING, as the worker's start compare-and-swap does, so the
/// row is in the state a result callback is allowed to complete.
async fn worker_starts(app: &Router, pool: &sqlx::PgPool, job_id: &str) {
    let (status, _, body) = worker_status(
        app,
        pool,
        job_id,
        serde_json::json!({"status": "PROCESSING"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "worker start CAS: {body}");
}

/// Seeds series → chapter → page → image; returns their ids.
/// Serialises the tests that touch a job queue.
///
/// `queue:panel-detection`, `queue:ocr` and friends are global Redis lists, and cargo runs
/// the tests in this binary concurrently. Without this, one test pops a sibling's payload
/// (CI run 33264451712 failed exactly that way: the popped `pageId` was another test's
/// page), and `duplicate_callbacks_are_dropped` — which asserts a queue is EMPTY — can see
/// a neighbour's enqueue and fail the opposite way. Every test that pushes or pops holds
/// this for its whole body; the two that never touch a queue stay parallel.
static QUEUE_GUARD: std::sync::LazyLock<tokio::sync::Mutex<()>> =
    std::sync::LazyLock::new(|| tokio::sync::Mutex::new(()));

async fn seed_pipeline(pool: &sqlx::PgPool) -> (Uuid, Uuid, Uuid, Uuid) {
    use uuid::Uuid;
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), 'Pipeline E2E', 'rightToLeft', 'ja')",
    )
    .bind(series_id)
    .execute(pool)
    .await
    .expect("series");

    let chapter_id = Uuid::new_v4();
    sqlx::query("INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 1, now(), now(), TRUE, $2)")
        .bind(chapter_id)
        .bind(series_id)
        .execute(pool)
        .await
        .expect("chapter");

    let image_id = Uuid::new_v4();
    // A real-looking SHA-256: the translation callback snapshots the page scene before it queues
    // the render, and the scene builder refuses an image whose hash is not 64 hex digits.
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'probe.png', 'originals/probe.png', $2, 64, 64)",
    )
    .bind(image_id)
    .bind(format!("{:0>64}", image_id.simple().to_string()))
    .execute(pool)
    .await
    .expect("image");

    let page_id = Uuid::new_v4();
    sqlx::query("INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)")
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(pool)
        .await
        .expect("page");

    (series_id, chapter_id, page_id, image_id)
}

/// Cascade delete the seeded series and its dependents.
async fn cleanup_series(pool: &sqlx::PgPool, series_id: Uuid) {
    let _ = sqlx::query(
        "DELETE FROM layer_elements WHERE layer_id IN (SELECT l.id FROM layers l JOIN pages p ON p.id=l.page_id WHERE p.chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM layers WHERE page_id IN (SELECT id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM conversation_regions WHERE conversation_id IN (SELECT id FROM conversations WHERE page_id IN (SELECT id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1)))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM conversations WHERE page_id IN (SELECT id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM ocr_regions WHERE page_id IN (SELECT id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM panels WHERE image_id IN (SELECT image_id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM job_costs WHERE image_id IN (SELECT image_id FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id=$1))",
    ).bind(series_id).execute(pool).await;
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

use uuid::Uuid;

/// An uncertain cleanup result preserves the source region for review while the other regions
/// still make progress.  Its callback is complete and idempotent, but it must not silently lose
/// the detector evidence or leave an obsolete patch attached to the source pixels.
#[tokio::test]
async fn cleanup_uncertain_preserves_diagnostics_and_continues_other_regions() {
    let Some((app, pool, redis, _state)) = app().await else {
        return;
    };
    let _guard = QUEUE_GUARD.lock().await;
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    let uncertain_id = Uuid::new_v4();
    let complete_id = Uuid::new_v4();
    for (region_id, x) in [(uncertain_id, 2), (complete_id, 24)] {
        sqlx::query(
            "INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES ($1, '文字', 'ja', $2, 2, 12, 12, $3)",
        )
        .bind(region_id)
        .bind(x)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    }

    let job_id = format!("cleanup-{}", Uuid::new_v4());
    let cleanup_regions = serde_json::json!([
        {"regionId": uncertain_id, "inputDigest": "uncertain-input"},
        {"regionId": complete_id, "inputDigest": "complete-input"},
    ]);
    let payload = serde_json::json!({
        "jobId": job_id,
        "type": "cleanup",
        "imageId": image_id,
        "pageId": page_id,
        "attempt": 1,
        "maxAttempts": 3,
        "inputGeneration": 0,
        "leaseToken": job_id,
        "cleanupInputDigest": "whole-input",
        "cleanupRegions": cleanup_regions,
    });
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, payload, \
           input_generation, lease_token, lease_expires_at, heartbeat_at, started_at, created_at, updated_at) \
         VALUES ($1, 'cleanup', 'PENDING', $2, $3, 1, 3, $4, 0, $1, \
                 now() + interval '120 seconds', now(), NULL, now(), now())",
    )
    .bind(&job_id)
    .bind(image_id)
    .bind(page_id)
    .bind(payload.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let response = serde_json::json!({
        "jobId": job_id,
        "imageId": image_id,
        "pageId": page_id,
        "cleanupInputDigest": "whole-input",
        "regions": [
            {"regionId": uncertain_id, "inputDigest": "uncertain-input", "status": "uncertain", "diagnostics": ["ctd:no-glyphs", "cleanup-review-required"]},
            {"regionId": complete_id, "inputDigest": "complete-input", "status": "complete", "diagnostics": ["telea"]},
        ],
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/cleanup",
        &response,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (review, feedback, diagnostics, patch): (
        Option<String>,
        Option<String>,
        Option<serde_json::Value>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT qa_status, qa_feedback, cleanup_diagnostics, cleanup_patch_asset_id \
             FROM ocr_regions WHERE id = $1",
    )
    .bind(uncertain_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(review.as_deref(), Some("cleanup_review"));
    assert!(
        feedback
            .unwrap_or_default()
            .contains("source pixels preserved")
    );
    assert_eq!(
        diagnostics,
        Some(serde_json::json!([
            "ctd:no-glyphs",
            "cleanup-review-required"
        ]))
    );
    assert!(
        patch.is_none(),
        "uncertain cleanup must not leave an old patch active"
    );

    assert!(
        pop_for_page(&redis, "queue:translation", page_id)
            .await
            .is_some(),
        "the complete region still advances to translation"
    );
    let (duplicate, _, duplicate_body) = worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/cleanup",
        &response,
    )
    .await;
    assert_eq!(duplicate, StatusCode::OK, "{duplicate_body}");
    let translations: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE image_id = $1 AND type = 'translation'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        translations, 1,
        "duplicate review callback must not enqueue a second translation"
    );

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn internal_token_guard_rejects_with_exact_bytes() {
    let Some((app, _pool, _redis, _state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    // Missing header.
    let (status, content_type, body) =
        request(&app, "GET", "/tlhub/api/internal/jobs/some-id", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(content_type, "application/json");
    assert_eq!(body, r#"{"error": "Unauthorized: Invalid internal token"}"#);

    // Wrong header.
    let (status, _, body) = request(
        &app,
        "GET",
        "/tlhub/api/internal/jobs/some-id",
        Some(("X-Internal-Token", "wrong")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body, r#"{"error": "Unauthorized: Invalid internal token"}"#);
}

#[tokio::test]
async fn full_pipeline_walks_every_stage() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _queue_guard = QUEUE_GUARD.lock().await;
    let (series_id, chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    // --- startPipeline: panel-detection job lands in DB and Redis ---
    manga_backend::jobs::coordinator::start_pipeline(
        &state,
        image_id,
        Some(page_id),
        Some(chapter_id),
    )
    .await;
    let queue_item = redis
        .pop_from_queue("queue:panel-detection")
        .await
        .unwrap()
        .expect("queued payload");
    let payload: serde_json::Value = serde_json::from_str(&queue_item).unwrap();
    assert_eq!(payload["type"], "panel-detection");
    assert_eq!(payload["pageId"], page_id.to_string());
    assert_eq!(payload["attempt"], 1);
    assert!(payload["traceId"].as_str().is_some());
    let job_id = payload["jobId"].as_str().unwrap().to_string();

    // Job row exists with PENDING + attempt 1 + trace.
    let row: (String, String) = sqlx::query_as("SELECT status, trace_id FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.0, "PENDING");

    // --- worker PATCHes PROCESSING, then posts the panel callback ---
    worker_starts(&app, &pool, &job_id).await;

    let panel_callback = serde_json::json!({
        "jobId": job_id,
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "panels": [
            {"x": 0, "y": 0, "width": 40, "height": 60, "gridRow": 1, "gridCol": 1, "readingOrder": 1},
            {"x": 40, "y": 0, "width": 24, "height": 64, "gridRow": 1, "gridCol": 2, "readingOrder": 2}
        ]
    });
    let (status, _, body) = worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/panel",
        &panel_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let panels: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM panels WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(panels, 2);

    // OCR job enqueued onto its queue with resolved model fields.
    let ocr_payload_raw = redis
        .pop_from_queue("queue:ocr")
        .await
        .unwrap()
        .expect("ocr queued");
    let ocr_payload: serde_json::Value = serde_json::from_str(&ocr_payload_raw).unwrap();
    assert_eq!(ocr_payload["type"], "ocr");
    assert!(ocr_payload["ocrProvider"].is_string());
    assert!(ocr_payload["qaMode"].is_string());

    // --- OCR callback writes regions + layer + elements, enqueues layout ---
    let ocr_callback = serde_json::json!({
        "jobId": ocr_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "modelIdentifier": "local/PP-OCRv6",
        "confidence": 0.97,
        "cost": {"breakdown": [{"provider": "local", "model": "PP-OCRv6", "prompt_tokens": 10, "completion_tokens": 5, "estimated_cost": 0.0001}]},
        "regions": [
            {"text": "こんにちは", "detectedLanguage": "ja", "confidence": 0.98, "rotation": null,
             "x": 5, "y": 5, "width": 30, "height": 20, "bubbleReadingOrder": 1,
             "backgroundColor": "#ffffff", "bubbleId": "b1", "detectionConfidence": 0.9,
             "maskPolygon": "[[0,0],[1,1]]", "safeTextX": 8, "safeTextY": 8, "safeTextW": 24, "safeTextH": 14,
             "ownershipProvenance": {
                 "id": "fragment-worker-style",
                 "sourceQuad": [[5,5],[35,5],[35,25],[5,25]],
                 "sourceStyle": null,
                 "styleProvenance": "unknown",
                 "geometry": {
                     "bbox": {"x": 5.0, "y": 5.0, "width": 30.0, "height": 20.0},
                     "majorAxisDegrees": 0.0
                 }
             }},
            {"text": "さようなら", "detectedLanguage": "ja", "confidence": 0.91, "rotation": 0.0,
             "x": 42, "y": 5, "width": 20, "height": 18, "bubbleReadingOrder": 2,
             "backgroundColor": "#ffffff"}
        ]
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/ocr",
        &ocr_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let region_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ocr_regions WHERE page_id = $1")
            .bind(page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(region_count, 2);

    let provenance: serde_json::Value = sqlx::query_scalar(
        "SELECT ownership_provenance FROM ocr_regions WHERE page_id = $1 AND text = 'こんにちは'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("worker ownership provenance persisted");
    assert_eq!(provenance["id"], "fragment-worker-style");
    assert_eq!(provenance["sourceQuad"][2], serde_json::json!([35, 25]));
    assert!(provenance["sourceStyle"].is_null());
    assert_eq!(provenance["styleProvenance"], "unknown");

    // Cost recorded.
    let cost_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job_costs WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(cost_count, 1);

    // Layout job queued.
    let layout_raw = redis
        .pop_from_queue("queue:layout")
        .await
        .unwrap()
        .expect("layout queued");
    let layout_payload: serde_json::Value = serde_json::from_str(&layout_raw).unwrap();

    // --- layout callback creates conversations and hands off to translation ---
    // Fetch a real regionId first so the update hits something.
    let region_id: (Uuid,) =
        sqlx::query_as("SELECT id FROM ocr_regions WHERE page_id = $1 LIMIT 1")
            .bind(page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let layout_callback = serde_json::json!({
        "jobId": layout_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "regionTypes": [{"regionId": region_id.0.to_string(), "regionType": "sfx"}],
        "conversations": [{"sceneType": "dialogue", "regionIds": [region_id.0.to_string()]}]
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/layout",
        &layout_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let conv_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM conversations WHERE page_id = $1")
            .bind(page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(conv_count, 1);

    // --- cleanup is the stage between layout and translation now ---
    // Layout dispatches it in the same transaction that wrote the classifications, so translation
    // is NOT on its queue yet: nothing translates a page whose Japanese is still on it.
    // Asserted against this image's own rows rather than the shared queue: the stage queues are
    // global Redis lists that sibling tests and aborted runs also write to.
    let translation_jobs = |pool: sqlx::PgPool| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM jobs WHERE image_id = $1 AND type = 'translation'",
        )
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(
        translation_jobs(pool.clone()).await,
        0,
        "layout hands off to cleanup, not straight to translation"
    );
    let cleanup_payload = pop_for_page(&redis, "queue:cleanup", page_id)
        .await
        .expect("cleanup queued");
    assert_eq!(cleanup_payload["type"], "cleanup");
    assert_eq!(
        cleanup_payload["inputGeneration"], 1,
        "OCR advanced the page's input generation"
    );
    let dispatched_regions = cleanup_payload["cleanupRegions"]
        .as_array()
        .expect("cleanup carries its immutable region list");
    assert_eq!(
        dispatched_regions.len(),
        2,
        "both OCR regions are dispatched"
    );
    // The region layout classified as SFX is excluded rather than dropped: SFX are never
    // typeset, so their source lettering stays on the page.
    let excluded: Vec<&serde_json::Value> = dispatched_regions
        .iter()
        .filter(|entry| entry["policyAction"] == "exclude")
        .collect();
    assert_eq!(excluded.len(), 1, "the SFX region is excluded from cleanup");
    assert_eq!(excluded[0]["regionId"], region_id.0.to_string());
    // The dialogue region: cleaned, so it is the one translated and drawn below. An SFX without a
    // patch is not drawn at all (2026-10-02), so it cannot carry the translation under test.
    let dialogue_id = dispatched_regions
        .iter()
        .find(|entry| entry["policyAction"] == "replace")
        .and_then(|entry| entry["regionId"].as_str())
        .expect("the other region is cleaned")
        .to_string();

    // A response that reports only some of the dispatched regions is an incomplete cleanup, and
    // an incomplete cleanup withholds translation rather than translating an uncleaned page.
    let short_response = serde_json::json!({
        "jobId": cleanup_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "cleanupInputDigest": cleanup_payload["cleanupInputDigest"],
        "regions": [{
            "regionId": dispatched_regions[0]["regionId"],
            "inputDigest": dispatched_regions[0]["inputDigest"],
            "status": if dispatched_regions[0]["policyAction"] == "exclude" { "excluded" } else { "complete" },
            "diagnostics": [],
        }],
    });
    let cleanup_job_id = cleanup_payload["jobId"].as_str().unwrap().to_string();
    worker_starts(&app, &pool, &cleanup_job_id).await;
    let (status, _, body) = worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/cleanup",
        &short_response,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        translation_jobs(pool.clone()).await,
        0,
        "an under-reported cleanup must not dispatch translation"
    );
    let (cleanup_status, cleanup_error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM jobs WHERE id = $1")
            .bind(&cleanup_job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(cleanup_status, "FAILED", "an incomplete cleanup says so");
    assert!(
        cleanup_error.unwrap_or_default().contains("never reported"),
        "the failure names the regions that went missing"
    );

    // The worker's bounded retry re-arms the job, and the complete answer dispatches translation.
    let (status, ..) = worker_status(
        &app,
        &pool,
        &cleanup_job_id,
        serde_json::json!({"status": "PENDING", "attempt": "2"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a failed cleanup is retryable");
    let _ = pop_for_page(&redis, "queue:cleanup", page_id).await;
    let full_response = serde_json::json!({
        "jobId": cleanup_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "cleanupInputDigest": cleanup_payload["cleanupInputDigest"],
        "regions": dispatched_regions.iter().map(|entry| serde_json::json!({
            "regionId": entry["regionId"],
            "inputDigest": entry["inputDigest"],
            "status": if entry["policyAction"] == "exclude" { "excluded" } else { "complete" },
            "cleanupPatchAssetId": "patch-abc",
            "cleanupPatchSha256": format!("{:0>64}", "ab"),
            "cleanupPatchByteLength": 1234,
            "cleanupBounds": {"x": 0, "y": 0, "width": 10, "height": 10},
            "cleanupGeneratorSha256": format!("{:0>64}", "cd"),
            "diagnostics": ["reconstruction method: telea"],
        })).collect::<Vec<_>>(),
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/cleanup",
        &full_response,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The non-excluded region carries its patch; the excluded one deliberately carries none.
    let patched: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ocr_regions WHERE page_id = $1 AND cleanup_patch_asset_id IS NOT NULL",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        patched, 1,
        "one replace region patched, the SFX exclusion untouched"
    );

    let tl_payload = pop_for_page(&redis, "queue:translation", page_id)
        .await
        .expect("translation queued once cleanup is complete");

    // --- translation callback builds the translation layer + elements, queues render ---
    let translation_callback = serde_json::json!({
        "jobId": tl_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "translations": [
            {"regionId": dialogue_id, "translatedText": "Hello", "translationFailed": false, "translationScore": 0.95, "modelIdentifier": "openai/gpt-4o", "confidence": 0.9}
        ],
        "cost": {"estimated_cost": 0.002, "provider": "openai", "model": "gpt-4o"},
        "refusalAb": {
            "channel": "required", "tlProvider": "openrouter", "tlModel": "m/one",
            "useFallbackModels": false, "responseFormat": "strict", "regions": 1,
            "outcomes": {"translated": 1, "refused": 0, "unreadable": 0, "unavailable": 0, "rejected": 0,
                         "provider_blocked": 0},
            "refusals": [{"provider": "openrouter", "model": "m/two", "outcome": "refused",
                          "reason": "declared_refusal", "stage": "batch_item", "count": 1}],
            "refusalAlternates": ["m/two"],
            "recovery": {"initialDeclines": 1, "batchDeclines": 0, "batchBlocks": 0,
                         "dispatches": {"initial": 1, "alternate_context": 1}, "skippedRungs": {},
                         "recoveries": {"alternate_context": 1, "same_alternate_bare": 0,
                                        "original_bare": 0, "other_recovery": 0, "not_recovered": 0},
                         "notRecoveredCauses": {}, "regions": []}
        }
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/translation",
        &translation_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The refusal-channel A/B keeps one row per applied run.
    let tl_job_id = tl_payload["jobId"].as_str().expect("job id").to_string();
    let run: (
        String,
        Option<String>,
        Option<String>,
        i32,
        i32,
        i32,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT channel, tl_model, response_format, regions, translated, refused, refusals \
         FROM translation_refusal_runs WHERE job_id = $1",
    )
    .bind(&tl_job_id)
    .fetch_one(&pool)
    .await
    .expect("a run row for the applied translation callback");
    assert_eq!(
        (run.0.as_str(), run.1.as_deref(), run.2.as_deref()),
        ("required", Some("m/one"), Some("strict"))
    );
    assert_eq!((run.3, run.4, run.5), (1, 1, 0));
    assert_eq!(run.6[0]["reason"], "declared_refusal");
    // The ladder's record rides along whole (ids and codes only), and the block count has a column.
    let (blocked, alternates, recovery): (
        i32,
        Option<serde_json::Value>,
        Option<serde_json::Value>,
    ) = sqlx::query_as(
        "SELECT provider_blocked, refusal_alternates, recovery \
             FROM translation_refusal_runs WHERE job_id = $1",
    )
    .bind(&tl_job_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(blocked, 0);
    assert_eq!(alternates, Some(serde_json::json!(["m/two"])));
    let recovery = recovery.expect("recovery recorded");
    assert_eq!(recovery["initialDeclines"], 1);
    assert_eq!(recovery["recoveries"]["alternate_context"], 1);

    // A repeated delivery is acknowledged but applies nothing, and must not rewrite the record.
    let mut replay = translation_callback.clone();
    replay["refusalAb"]["channel"] = serde_json::json!("off");
    worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/translation",
        &replay,
    )
    .await;
    // Nor may an attempt other than the applied one: the handler answers it Ok as well.
    let mut stale_headers = worker_headers(&pool, &tl_job_id).await;
    for (name, value) in &mut stale_headers {
        if name == "X-Job-Attempt" {
            *value = "99".into();
        }
    }
    request_with_headers(
        &app,
        "POST",
        "/tlhub/api/internal/jobs/callback/translation",
        &stale_headers,
        Some(replay.to_string()),
    )
    .await;
    // A stale attempt's all-failed result must not settle the applied run's outcome either: its
    // claim is refused, and the stage verdict is fenced by the attempt that was applied.
    let status_of = |pool: sqlx::PgPool, id: String| async move {
        sqlx::query_scalar::<_, String>("SELECT status FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let settled = status_of(pool.clone(), tl_job_id.clone()).await;
    let mut stale_failure = translation_callback.clone();
    stale_failure["translations"][0]["translatedText"] = serde_json::Value::Null;
    stale_failure["translations"][0]["translationFailed"] = serde_json::json!(true);
    stale_failure["translations"][0]["failureReason"] = serde_json::json!("unavailable");
    request_with_headers(
        &app,
        "POST",
        "/tlhub/api/internal/jobs/callback/translation",
        &stale_headers,
        Some(stale_failure.to_string()),
    )
    .await;
    assert_eq!(
        status_of(pool.clone(), tl_job_id.clone()).await,
        settled,
        "a refused stale callback leaves the applied outcome alone"
    );

    let (rows, channel): (i64, Option<String>) = sqlx::query_as(
        "SELECT COUNT(*), MIN(channel) FROM translation_refusal_runs WHERE job_id = $1",
    )
    .bind(&tl_job_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (rows, channel.as_deref()),
        (1, Some("required")),
        "only the applied run is recorded"
    );
    sqlx::query("DELETE FROM translation_refusal_runs WHERE job_id = $1")
        .bind(&tl_job_id)
        .execute(&pool)
        .await
        .unwrap();

    let layer_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM layers WHERE page_id=$1 AND type='translation'")
            .bind(page_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(layer_count, 1);

    // One Translation row per OCR region: the translated dialogue is drawn, the excluded SFX keeps
    // a hidden, textless row so the layer still lists every region.
    let (element_count, drawn): (i64, i64) = sqlx::query_as(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE COALESCE(le.visible, FALSE)) \
         FROM layer_elements le JOIN layers l ON l.id=le.layer_id WHERE l.page_id=$1 AND l.type='translation'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((element_count, drawn), (2, 1));

    // `queue:render` outlives this binary: the coordinator_flows suite snapshots and queues
    // renders it never pops, so the head of the queue may be another page's job. Search for
    // ours and put back whatever is not (same rule as the region-redo test below).
    let mut render_payload = None;
    let mut put_back: Vec<String> = Vec::new();
    while let Some(raw) = redis.pop_from_queue("queue:render").await.unwrap() {
        let job: serde_json::Value = serde_json::from_str(&raw).unwrap();
        if job["pageId"] == page_id.to_string() {
            render_payload = Some(job);
            break;
        }
        put_back.push(raw);
    }
    for raw in put_back {
        redis.push_to_queue("queue:render", &raw).await.unwrap();
    }
    let render_payload = render_payload.expect("render queued");

    // --- render callback stamps rendered, queues QA ---
    // The worker stores its output under the render attempt's own immutable key and names it in
    // the callback; the backend verifies bytes, digest and length before filing the artifact.
    let rendered = b"rendered page".to_vec();
    let rendered_sha = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(&rendered))
    };
    let render_job = render_payload["jobId"].as_str().unwrap().to_string();
    let artifact_path =
        format!("rendered/{image_id}/jobs/{render_job}/attempts/1/{rendered_sha}.png");
    state
        .storage
        .upload_bytes(&artifact_path, rendered.clone(), "image/png")
        .await
        .expect("stage render output");
    let artifact = serde_json::json!({
        "storagePath": artifact_path, "sha256": rendered_sha,
        "byteLength": rendered.len(), "contentType": "image/png",
    });
    let render_callback = serde_json::json!({
        "jobId": render_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "pageRevision": render_payload["pageRevision"],
        "logicalSceneSha256": render_payload["logicalSceneSha256"],
        "renderedPngSha256": rendered_sha,
        "artifact": artifact,
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/render",
        &render_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let qa_raw = redis
        .pop_from_queue("queue:qa")
        .await
        .unwrap()
        .expect("qa queued");
    let qa_payload: serde_json::Value = serde_json::from_str(&qa_raw).unwrap();
    assert_eq!(qa_payload["qaPass"], 1);
    // The QA a render queues -- the path real pages take -- carries the global crop switches, so
    // the worker never has to guess them. Off until switched on.
    assert_eq!(qa_payload["qaVisionCrops"], false, "{qa_payload}");
    assert_eq!(qa_payload["qaSkipUncroppable"], false, "{qa_payload}");
    // QA is bound to the ledger's immutable copy of exactly these bytes, not the staging key.
    assert_eq!(qa_payload["renderArtifact"]["sha256"], rendered_sha);
    assert_eq!(qa_payload["renderArtifact"]["byteLength"], rendered.len());
    assert!(
        qa_payload["renderArtifact"]["storagePath"]
            .as_str()
            .unwrap()
            .starts_with(&format!("rendered/revisions/{page_id}/")),
        "QA judges the revision-addressed artifact"
    );

    // --- Initial QA fails, so the HTTP path retries translation and renders a new snapshot ---
    // Every region the page shows text for gets a verdict, and the callback names what it judged.
    let displayed: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT e.region_id FROM layer_elements e JOIN layers l ON l.id=e.layer_id \
         WHERE l.page_id=$1 AND l.type ILIKE 'translation' AND e.region_id IS NOT NULL \
           AND COALESCE(l.visible,TRUE) AND COALESCE(e.visible,TRUE) AND btrim(COALESCE(e.text,''))<>''",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        !displayed.is_empty(),
        "the pipeline typeset at least one region"
    );
    let failed_verdicts: Vec<serde_json::Value> = displayed
        .iter()
        .map(|id| serde_json::json!({"regionId": id.to_string(), "qaStatus": "failed", "qaScore": 0.20, "qaFeedback": "retry this synthetic text"}))
        .collect();
    let initial_qa_callback = serde_json::json!({
        "jobId": qa_payload["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "qaResults": failed_verdicts,
        "qaTargetIds": displayed.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "qaResponseIntegrity": {"complete": true, "errors": []},
        "judgedArtifact": {
            "artifact": qa_payload["renderArtifact"],
            "pageRevision": qa_payload["pageRevision"],
            "logicalSceneSha256": qa_payload["logicalSceneSha256"],
        },
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/qa",
        &initial_qa_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let retry_translation = pop_for_page(&redis, "queue:translation", page_id)
        .await
        .expect("failed QA queued a bounded translation retry");
    assert_ne!(retry_translation["jobId"], tl_payload["jobId"]);
    let retry_translation_callback = serde_json::json!({
        "jobId": retry_translation["jobId"],
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "translations": [
            {"regionId": dialogue_id, "translatedText": "Hello after retry", "translationFailed": false, "translationScore": 0.99, "modelIdentifier": "openai/gpt-4o", "confidence": 0.95}
        ],
        "cost": {"estimated_cost": 0.002, "provider": "openai", "model": "gpt-4o"}
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/translation",
        &retry_translation_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let retry_render = pop_for_page(&redis, "queue:render", page_id)
        .await
        .expect("retry translation queued a new render");
    assert_ne!(retry_render["jobId"], render_payload["jobId"]);
    assert!(
        retry_render["pageRevision"].as_i64() > render_payload["pageRevision"].as_i64(),
        "the retry must render a newer page revision"
    );
    assert_ne!(
        retry_render["logicalSceneSha256"], render_payload["logicalSceneSha256"],
        "the retry must render the retranslation snapshot, not the initial scene"
    );
    let retry_scene: serde_json::Value = sqlx::query_scalar(
        "SELECT scene_json FROM page_scene_snapshots WHERE page_id=$1 AND revision=$2",
    )
    .bind(page_id)
    .bind(retry_render["pageRevision"].as_i64().unwrap() as i32)
    .fetch_one(&pool)
    .await
    .expect("snapshot for retry render");
    assert!(
        retry_scene.to_string().contains("Hello after retry"),
        "the retry snapshot carries the retried translation text"
    );
    let retry_rendered = b"rendered page after retry".to_vec();
    let retry_rendered_sha = {
        use sha2::{Digest, Sha256};
        hex::encode(Sha256::digest(&retry_rendered))
    };
    let retry_render_job = retry_render["jobId"].as_str().unwrap().to_string();
    let retry_artifact_path =
        format!("rendered/{image_id}/jobs/{retry_render_job}/attempts/1/{retry_rendered_sha}.png");
    state
        .storage
        .upload_bytes(&retry_artifact_path, retry_rendered.clone(), "image/png")
        .await
        .expect("stage retried render output");
    let retry_render_callback = serde_json::json!({
        "jobId": retry_render["jobId"], "imageId": image_id.to_string(),
        "pageId": page_id.to_string(), "pageRevision": retry_render["pageRevision"],
        "logicalSceneSha256": retry_render["logicalSceneSha256"],
        "renderedPngSha256": retry_rendered_sha,
        "artifact": {"storagePath": retry_artifact_path, "sha256": retry_rendered_sha,
                      "byteLength": retry_rendered.len(), "contentType": "image/png"},
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/render",
        &retry_render_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let retry_qa = pop_for_page(&redis, "queue:qa", page_id)
        .await
        .expect("retried render queued QA for its own artifact");
    assert_eq!(retry_qa["renderArtifact"]["sha256"], retry_rendered_sha);

    // --- Retried QA passes, and its accepted render is the final export ---
    let passed_verdicts: Vec<serde_json::Value> = displayed
        .iter()
        .map(|id| serde_json::json!({"regionId": id.to_string(), "qaStatus": "passed", "qaScore": 0.99, "qaFeedback": ""}))
        .collect();
    let retry_qa_callback = serde_json::json!({
        "jobId": retry_qa["jobId"], "imageId": image_id.to_string(), "pageId": page_id.to_string(),
        "qaResults": passed_verdicts,
        "qaTargetIds": displayed.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "qaResponseIntegrity": {"complete": true, "errors": []},
        "judgedArtifact": {"artifact": retry_qa["renderArtifact"],
            "pageRevision": retry_qa["pageRevision"], "logicalSceneSha256": retry_qa["logicalSceneSha256"]},
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/qa",
        &retry_qa_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let qa_status: (Option<String>,) = sqlx::query_as(
        "SELECT metadata_json->'qa'->>'status' FROM layers \
         WHERE page_id=$1 AND type='translation' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(qa_status.0.as_deref(), Some("passed"));
    let (status, _, exported) = request(
        &app,
        "GET",
        &format!("/tlhub/api/pages/{page_id}/rendered"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(exported.as_bytes(), retry_rendered.as_slice());

    // --- hybrid prepare is fenced to the current QA attempt ---
    // Prepare edits layers and advances the revision, so the finished QA job may not call it.
    let prepare_uri = format!("/tlhub/api/internal/images/{image_id}/qa-hybrid-prepare");
    let prepare_body = serde_json::json!({
        "jobId": qa_payload["jobId"], "pageId": page_id.to_string(), "qaResults": [],
    });
    let (status, _, body) = worker_post(&app, &pool, &prepare_uri, &prepare_body).await;
    assert_eq!(status, StatusCode::CONFLICT, "finished QA attempt: {body}");
    let (status, _, _) = request_with_headers(
        &app,
        "POST",
        &prepare_uri,
        &[],
        Some(prepare_body.to_string()),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "no attempt identity, no prepare");
    let live_qa = format!("qa-live-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, \
           input_generation, lease_token, started_at, created_at, updated_at) \
         SELECT $1, 'qa', 'PROCESSING', $2, $3, 1, 3, p.input_generation, $1, now(), now(), now() \
         FROM pages p WHERE p.id = $3",
    )
    .bind(&live_qa)
    .bind(image_id)
    .bind(page_id)
    .execute(&pool)
    .await
    .expect("live QA attempt");
    let live_body = serde_json::json!({
        "jobId": live_qa, "pageId": page_id.to_string(), "qaResults": [],
    });
    let (status, _, body) = worker_post(&app, &pool, &prepare_uri, &live_body).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "current QA attempt may prepare: {body}"
    );

    cleanup_series(&pool, series_id).await;
}

/// AUDIT-P4: a second callback for an already-applied job must be dropped entirely.
#[tokio::test]
async fn duplicate_callbacks_are_dropped() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _queue_guard = QUEUE_GUARD.lock().await;
    let (series_id, chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    manga_backend::jobs::coordinator::start_pipeline(
        &state,
        image_id,
        Some(page_id),
        Some(chapter_id),
    )
    .await;
    let raw = redis
        .pop_from_queue("queue:panel-detection")
        .await
        .unwrap()
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let job_id = payload["jobId"].as_str().unwrap().to_string();

    let panel_callback = serde_json::json!({
        "jobId": job_id,
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "panels": [{"x": 1, "y": 1, "width": 10, "height": 10}]
    });

    // First application inserts one panel and enqueues OCR...
    let (status, ..) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/panel",
        &panel_callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        redis.pop_from_queue("queue:ocr").await.unwrap().is_some(),
        "first callback enqueues ocr"
    );

    // ...the duplicate is dropped: no second panel, no second OCR enqueue.
    let (status, ..) = worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/panel",
        &panel_callback,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "duplicate is acknowledged but not reapplied"
    );
    assert!(
        redis.pop_from_queue("queue:ocr").await.unwrap().is_none(),
        "duplicate must NOT enqueue another OCR job"
    );
    let panels: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM panels WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(panels, 1);

    let applied_at: (Option<chrono::DateTime<chrono::Utc>>,) =
        sqlx::query_as("SELECT callback_applied_at FROM jobs WHERE id=$1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(applied_at.0.is_some(), "claim stamped exactly once");

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn job_status_patch_validates_and_updates() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _queue_guard = QUEUE_GUARD.lock().await;
    let (series_id, chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    manga_backend::jobs::coordinator::start_pipeline(
        &state,
        image_id,
        Some(page_id),
        Some(chapter_id),
    )
    .await;
    let raw = redis
        .pop_from_queue("queue:panel-detection")
        .await
        .unwrap()
        .unwrap();
    let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let job_id = payload["jobId"].as_str().unwrap().to_string();

    // A heartbeat renews the lease and records progress, and does NOT need a status change to
    // mean something: `progress_count` is what separates "the worker is answering" from "the job
    // is advancing" when an inference hangs.
    worker_starts(&app, &pool, &job_id).await;
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PROCESSING", "heartbeat": "true", "progress": "7"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (progress, heartbeat_at, progress_at): (
        i32,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
    ) = sqlx::query_as("SELECT progress_count, heartbeat_at, progress_at FROM jobs WHERE id=$1")
        .bind(&job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(progress, 7);
    assert!(heartbeat_at.is_some() && progress_at.is_some());

    // A heartbeat that reports no new work keeps the job alive without pretending it advanced.
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PROCESSING", "heartbeat": "true", "progress": "7"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (progress, later_progress_at): (i32, Option<chrono::DateTime<chrono::Utc>>) =
        sqlx::query_as("SELECT progress_count, progress_at FROM jobs WHERE id=$1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(progress, 7);
    assert_eq!(
        later_progress_at, progress_at,
        "a heartbeat with no new work must not look like progress"
    );

    // Put the row back to PENDING for the rest of this test's walk through the table.
    sqlx::query("UPDATE jobs SET status='PENDING', started_at=NULL WHERE id=$1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();

    // Unknown status → 400 JSON with allowed vocabulary. Vocabulary is checked before the row is
    // even looked up, so this stays a 400 rather than becoming a transition 409.
    let (status, content_type, body) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "RUNNING"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(content_type.starts_with("application/json"));
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["error"], "Unknown job status: RUNNING");
    assert_eq!(
        parsed["allowed"],
        "[PENDING, PROCESSING, COMPLETED, FAILED, PAUSED]"
    );

    // A PENDING job cannot go straight to FAILED: only a started attempt can fail. This is the
    // transition table, not the vocabulary check, so it is a 409.
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "FAILED", "error": "boom"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a job that never started cannot report a failure"
    );

    // The start CAS, then FAILED with an error message persists both.
    worker_starts(&app, &pool, &job_id).await;
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "FAILED", "error": "boom"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (db_status, db_error): (String, Option<String>) =
        sqlx::query_as("SELECT status, error FROM jobs WHERE id=$1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        (db_status.as_str(), db_error.as_deref()),
        ("FAILED", Some("boom"))
    );

    // A retry that does not advance the attempt is refused: it would re-arm the row under the
    // same identity the failed attempt still holds, and that attempt could then claim a callback.
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PENDING"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a retry must name the attempt it is advancing to"
    );

    // PENDING re-pushes the payload onto the stage queue and clears started_at.
    sqlx::query("UPDATE jobs SET started_at = now() WHERE id=$1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let stale_headers = worker_headers(&pool, &job_id).await;
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PENDING", "attempt": "2"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // The re-armed row carries a NEW lease, and the attempt that just failed cannot touch it
    // again with the credentials it still has.
    let (attempt, lease): (Option<i32>, Option<String>) =
        sqlx::query_as("SELECT attempt, lease_token FROM jobs WHERE id=$1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(attempt, Some(2));
    let stale_lease = stale_headers
        .iter()
        .find(|(name, _)| name == "X-Lease-Token")
        .map(|(_, value)| value.clone())
        .unwrap();
    assert_ne!(
        lease.as_deref(),
        Some(stale_lease.as_str()),
        "retry rotates the lease"
    );
    let (status, ..) = request_with_headers(
        &app,
        "PATCH",
        &format!("/tlhub/api/internal/jobs/{job_id}/status"),
        &stale_headers,
        Some(serde_json::json!({"status": "PROCESSING"}).to_string()),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "the superseded attempt cannot start the re-armed job"
    );
    assert!(
        redis
            .pop_from_queue("queue:panel-detection")
            .await
            .unwrap()
            .is_some(),
        "PENDING re-enqueues"
    );
    let started_at: (Option<chrono::DateTime<chrono::Utc>>,) =
        sqlx::query_as("SELECT started_at FROM jobs WHERE id=$1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        started_at.0.is_none(),
        "retry clears the stale attempt's start timestamp"
    );

    // GET unknown job → bare 404.
    let (status, _, body) = request(
        &app,
        "GET",
        "/tlhub/api/internal/jobs/no-such-job",
        internal(None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.is_empty());

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn redo_endpoints_enqueue_and_validate() {
    let Some((app, pool, redis, _state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _queue_guard = QUEUE_GUARD.lock().await;
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    // Translator JWT for the ADMIN/TRANSLATOR gate.
    let email = "__pipeline-redo@example.invalid";
    sqlx::query("DELETE FROM users WHERE email=$1")
        .bind(email)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (id, created_at, display_name, email, password_hash, role) VALUES (uuid_generate_v4(), now(), 'R', $1, 'x', 'translator')")
        .bind(email)
        .execute(&pool)
        .await
        .unwrap();
    let token = JwtUtils::new(SECRET.into(), 3_600_000)
        .generate_token(email)
        .unwrap();

    // Invalid type → 400 text/plain.
    let (status, content_type, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/images/{image_id}/redo?type=render"),
        Some(("Authorization", &format!("Bearer {token}"))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(content_type.starts_with("text/plain"), "{content_type}");
    assert_eq!(body, "Invalid redo type");

    // Valid OCR redo: enqueues + sets the manual-re-ocr reason key.
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/images/{image_id}/redo?type=ocr"),
        Some(("Authorization", &format!("Bearer {token}"))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["status"], "enqueued");
    assert_eq!(
        redis
            .get(&format!("image:ocr:reason:{image_id}"))
            .await
            .unwrap()
            .as_deref(),
        Some("manual-re-ocr")
    );
    let raw = redis
        .pop_from_queue("queue:ocr")
        .await
        .unwrap()
        .expect("redo queued");
    let redone: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(redone["priority"], "normal");

    // Region redo requires an existing region.
    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'ja',0,0,1,1,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/ocr-regions/{region_id}/redo?type=translation"),
        Some(("Authorization", &format!("Bearer {token}"))),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Search the queue for this region rather than assuming the head belongs to us. The queues are
    // shared across the suite and a re-read now requeues its own translation, so this test is no
    // longer the only producer here; popping blind both failed spuriously and ate the other test's
    // job. Anything drained that is not ours goes back.
    let mut redone = None;
    let mut put_back: Vec<String> = Vec::new();
    while let Some(raw) = redis.pop_from_queue("queue:region-redo-tl").await.unwrap() {
        let job: serde_json::Value = serde_json::from_str(&raw).unwrap();
        if job["regionId"] == region_id.to_string() {
            redone = Some(job);
            break;
        }
        put_back.push(raw);
    }
    for raw in put_back {
        redis
            .push_to_queue("queue:region-redo-tl", &raw)
            .await
            .unwrap();
    }
    let redone = redone.expect("region redo queued");
    assert_eq!(redone["priority"], "high");
    assert_eq!(redone["regionId"], region_id.to_string());
    assert_eq!(redone["redoType"], "translation");

    sqlx::query("DELETE FROM users WHERE email=$1")
        .bind(email)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_series(&pool, series_id).await;
}

/// InternalJobControllerTest additions: GET image-info must serve regions from the
/// LATEST ocr layer only (all of them when no ocr layer exists) and carry the
/// context-memory fields the translator assembles its prompt from.
#[tokio::test]
async fn image_info_filters_regions_by_latest_ocr_layer_and_carries_context() {
    let Some((app, pool, _redis, _state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let (series_id, chapter_id, page1_id, image_id) = seed_pipeline(&pool).await;

    // Two pages: page 2 is the one whose info request carries previous-page text.
    let page2_id = Uuid::new_v4();
    sqlx::query("INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 2, $2, $3)")
        .bind(page2_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .expect("page 2");

    // Regions on page 1 (previous page for context) and page 2.
    let _prev_region: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, translated_text, page_id) \
         VALUES (uuid_generate_v4(), 0, 0, 10, 10, 'ja', 'previous page words', 'previous page words', $1) RETURNING id",
    )
    .bind(page1_id)
    .fetch_one(&pool)
    .await
    .expect("prev region");
    let r_old: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, translated_text, page_id) \
         VALUES (uuid_generate_v4(), 0, 0, 10, 10, 'ja', 'old layer text', 'old layer text', $1) RETURNING id",
    )
    .bind(page2_id)
    .fetch_one(&pool)
    .await
    .expect("r_old");
    let r_new: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, translated_text, page_id) \
         VALUES (uuid_generate_v4(), 0, 0, 10, 10, 'ja', 'new layer text', 'new layer text', $1) RETURNING id",
    )
    .bind(page2_id)
    .fetch_one(&pool)
    .await
    .expect("r_new");

    // Two OCR layers; the z_order=2 one references only r_new.
    let ocr1: Uuid =
        sqlx::query_scalar("INSERT INTO layers (id, created_at, type, visible, z_order, page_id) VALUES (uuid_generate_v4(), now(), 'ocr', TRUE, 1, $1) RETURNING id")
            .bind(page2_id)
            .fetch_one(&pool)
            .await
            .expect("ocr layer 1");
    let ocr2: Uuid =
        sqlx::query_scalar("INSERT INTO layers (id, created_at, type, visible, z_order, page_id) VALUES (uuid_generate_v4(), now(), 'ocr', TRUE, 2, $1) RETURNING id")
            .bind(page2_id)
            .fetch_one(&pool)
            .await
            .expect("ocr layer 2");
    for (layer, region_id) in [(ocr1, r_old), (ocr2, r_new)] {
        sqlx::query(
            "INSERT INTO layer_elements (id, text, size, font, font_style, font_weight, x, y, auto_size, word_wrap, overflow, visible, is_manually_edited, box_shape, max_width, max_height, rotation, layer_id, region_id) \
             VALUES (uuid_generate_v4(), '', 16.0, 'f', 'normal', 'normal', 0.0, 0.0, FALSE, FALSE, FALSE, TRUE, FALSE, 'rectangular', 10, 10, 0.0, $1, $2)",
        )
        .bind(layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .expect("element link");
    }

    // --- latest-layer filtering ---
    let (status, _, body) = request(
        &app,
        "GET",
        &format!("/tlhub/api/internal/images/{image_id}?chapterId={chapter_id}&pageId={page2_id}"),
        internal(None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let info: serde_json::Value = serde_json::from_str(&body).unwrap();
    let region_ids: Vec<&str> = info["ocrRegions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        region_ids,
        vec![r_new.to_string().as_str()],
        "only the newest ocr layer's regions are served"
    );

    // Without any OCR layer, ALL regions fall through (backwards-compat branch).
    sqlx::query("DELETE FROM layers WHERE id = ANY($1)")
        .bind(vec![ocr1, ocr2])
        .execute(&pool)
        .await
        .expect("drop ocr layers");
    let (_, _, body) = request(
        &app,
        "GET",
        &format!("/tlhub/api/internal/images/{image_id}?chapterId={chapter_id}&pageId={page2_id}"),
        internal(None),
        None,
    )
    .await;
    let info: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        info["ocrRegions"].as_array().unwrap().len(),
        2,
        "no ocr layer -> every region"
    );

    // --- context memory fields ---
    assert!(
        info.get("seriesMetadata").is_some(),
        "series metadata present"
    );
    assert_eq!(info["seriesMetadata"]["title"], "Pipeline E2E");
    assert_eq!(
        info["previousPageText"], "previous page words",
        "page>1 with context memory carries prior text"
    );

    cleanup_series(&pool, series_id).await;
}

/// Redo callbacks used to drop their spend on the floor. A region redo goes out to a paid cloud
/// model whenever the OCR provider is not local (perform_redo_ocr), and the worker attaches what it
/// spent — but this route only ever wrote the text, so four paid redos on 2026-08-31 left no rows.
/// The qa-re-ocr handler had the matching hole: it took `cost` and never persisted it.
#[tokio::test]
async fn redo_callbacks_persist_their_spend() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'ja',0,0,1,1,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    let cost = serde_json::json!({
        "currency": "USD",
        "estimated_cost": 0.00011,
        "prompt_tokens": 800,
        "completion_tokens": 20,
        "cached_tokens": 0,
        "unknown_calls": 0,
        "priced_calls": 1,
        "breakdown": [{
            "model": "qwen/qwen3-vl-32b-instruct",
            "provider": "openrouter",
            "estimated_cost": 0.00011,
            "prompt_tokens": 800,
            "completion_tokens": 20,
            "cached_tokens": 0,
            "generation_id": "gen-redo-1",
            "upstream_provider": "Alibaba",
            "cost_source": "authoritative",
            "stage": "region-redo-ocr",
            "duration_ms": 4200
        }]
    });

    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        internal(None),
        Some(
            serde_json::json!({
                "text": "あいうえおかきくけこ…",
                "confidence": 1.0,
                "detectedLanguage": "ja",
                "cost": cost,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (stage, spend): (Option<String>, Option<f64>) = sqlx::query_as(
        "SELECT stage, estimated_cost FROM job_costs WHERE image_id = $1 AND generation_id = 'gen-redo-1'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .expect("region redo cost row");
    assert_eq!(stage.as_deref(), Some("region-redo-ocr"));
    assert_eq!(spend, Some(0.00011));

    // Same hole on the qa-re-ocr callback, which does carry an imageId of its own.
    let qa_cost = serde_json::json!({
        "currency": "USD",
        "estimated_cost": 0.00022,
        "prompt_tokens": 900,
        "completion_tokens": 30,
        "cached_tokens": 0,
        "unknown_calls": 0,
        "priced_calls": 1,
        "breakdown": [{
            "model": "qwen/qwen3-vl-32b-instruct",
            "provider": "openrouter",
            "estimated_cost": 0.00022,
            "prompt_tokens": 900,
            "completion_tokens": 30,
            "cached_tokens": 0,
            "generation_id": "gen-qa-reocr-1",
            "upstream_provider": "Alibaba",
            "cost_source": "authoritative",
            "stage": "qa-re-ocr",
            "duration_ms": 1700
        }]
    });
    // A QA re-OCR result comes from a real job, so it needs a real job row to report on.
    let qa_job_id = format!("qa-re-ocr-{region_id}");
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, lease_token, created_at, updated_at) \
         VALUES ($1,'qa-re-ocr','PROCESSING',$2,$3,1,3,$1,now(),now())",
    )
    .bind(&qa_job_id)
    .bind(image_id)
    .bind(page_id)
    .execute(&pool)
    .await
    .expect("qa-re-ocr job");
    let (status, _, body) = worker_post(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/qa-re-ocr",
        &serde_json::json!({
            "jobId": qa_job_id,
            "imageId": image_id.to_string(),
            "pageId": page_id.to_string(),
            "results": [{"regionId": region_id.to_string(), "text": "再OCR", "confidence": 0.9, "detectedLanguage": "ja"}],
            "cost": qa_cost,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (stage, spend): (Option<String>, Option<f64>) = sqlx::query_as(
        "SELECT stage, estimated_cost FROM job_costs WHERE image_id = $1 AND generation_id = 'gen-qa-reocr-1'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .expect("qa-re-ocr cost row");
    assert_eq!(stage.as_deref(), Some("qa-re-ocr"));
    assert_eq!(spend, Some(0.00022));

    cleanup_series(&pool, series_id).await;
}

/// Region redo used to be the one destructive step in an editor that versions everything else by
/// layer: a full re-run inserts a fresh layer and keeps the old one, but a redo overwrote the
/// element in place and the previous reading was gone. Now it lands as a one-element layer stacked
/// on top, and the element it replaces is hidden rather than overwritten.
#[tokio::test]
async fn region_redo_lands_as_an_overlay_instead_of_overwriting() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'あいうえ','A plain line, ok','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    // A full translation pass: one layer, one element, both visible.
    let base_layer = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'translation','en',TRUE,0,$2,$3,now())")
        .bind(base_layer)
        .bind(serde_json::json!({"layer_name": "Translation", "qa": {"status": "completed"}}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    let base_element = Uuid::new_v4();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, font, text_color, layer_id, region_id) VALUES ($1,'A plain line, ok',10,20,100,50,TRUE,'Comic Neue','#000000',$2,$3)")
        .bind(base_element)
        .bind(base_layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .unwrap();

    // Another visible target language may be stacked above English, but an English redo must not
    // hide or inherit from it.
    let spanish_layer = Uuid::new_v4();
    let spanish_element = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'translation','es',TRUE,1,$2,$3,now())")
        .bind(spanish_layer)
        .bind(serde_json::json!({"layer_name": "Translation (Spanish)"}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, font, text_color, layer_id, region_id) VALUES ($1,'¿Era tan grande?',10,20,100,50,TRUE,'Comic Neue','#000000',$2,$3)")
        .bind(spanish_element)
        .bind(spanish_layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .unwrap();

    let job_id = format!("redo-en-{region_id}");
    sqlx::query("INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, payload, lease_token, created_at, updated_at) VALUES ($1,'region-redo-tl','PROCESSING',$2,1,3,$3,$1,now(),now())")
        .bind(&job_id)
        .bind(image_id)
        .bind(serde_json::json!({"targetLanguage": "en"}).to_string())
        .execute(&pool)
        .await
        .unwrap();

    let (status, _, body) = worker_post(
        &app,
        &pool,
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        &serde_json::json!({
            "jobId": job_id,
            "translatedText": "Is it really that late...?"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // The original element survives, hidden rather than rewritten — this is the whole point.
    let (base_text, base_visible): (Option<String>, Option<bool>) =
        sqlx::query_as("SELECT text, visible FROM layer_elements WHERE id = $1")
            .bind(base_element)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        base_text.as_deref(),
        Some("A plain line, ok"),
        "original text was overwritten"
    );
    assert_eq!(
        base_visible,
        Some(false),
        "superseded element must be hidden or it draws twice"
    );
    let spanish_visible: Option<bool> =
        sqlx::query_scalar("SELECT visible FROM layer_elements WHERE id = $1")
            .bind(spanish_element)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        spanish_visible,
        Some(true),
        "redoing English must not suppress the Spanish translation"
    );

    // The redo is a new visible layer carrying exactly one element.
    let (overlay_id, overlay_meta, overlay_z, overlay_visible): (
        Uuid,
        Option<serde_json::Value>,
        i32,
        Option<bool>,
    ) = sqlx::query_as(
        "SELECT id, metadata_json, z_order, visible FROM layers \
         WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("overlay layer");
    assert_eq!(overlay_visible, Some(true));
    assert!(
        overlay_z > 0,
        "overlay must stack above the layer it patches"
    );
    let meta = overlay_meta.expect("overlay metadata");
    let overlay_language: Option<String> =
        sqlx::query_scalar("SELECT target_language FROM layers WHERE id = $1")
            .bind(overlay_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(overlay_language.as_deref(), Some("en"));
    assert_eq!(
        meta.get("overlay").and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        meta.get("region_id").and_then(serde_json::Value::as_str),
        Some(region_id.to_string().as_str())
    );

    let overlay_elements: Vec<(Option<String>, Option<bool>, Option<String>)> =
        sqlx::query_as("SELECT text, visible, font FROM layer_elements WHERE layer_id = $1")
            .bind(overlay_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        overlay_elements.len(),
        1,
        "an overlay carries only the redone element"
    );
    assert_eq!(
        overlay_elements[0].0.as_deref(),
        Some("Is it really that late...?")
    );
    assert_eq!(overlay_elements[0].1, Some(true));
    // Styling is inherited, or the redone bubble would typeset unlike the one it replaces.
    assert_eq!(overlay_elements[0].2.as_deref(), Some("Comic Neue"));

    // And the canonical region still carries the current value for whatever reads it next.
    let current: Option<String> =
        sqlx::query_scalar("SELECT translated_text FROM ocr_regions WHERE id = $1")
            .bind(region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(current.as_deref(), Some("Is it really that late...?"));

    cleanup_series(&pool, series_id).await;
}

/// Re-reading a bubble invalidates the translation made from the old text, so a redo of the OCR
/// carries on into a redo of that bubble's translation — one new OCR layer, then one new
/// translation layer. Redoing a translation on its own must NOT come back the other way: asking
/// for a different wording is not a claim that the source was misread.
///
/// Asserted against the jobs table rather than the Redis queue: the queues are shared across the
/// suite, so draining one to read it steals another test's work.
/// "Keep as is" (`layout_accepted`) was about the text it was given for: a translation redo that
/// produces new text clears it so the Reader judges the new layout, and one that produces nothing
/// keeps it with the reading it was about.
#[tokio::test]
async fn a_translation_redo_with_new_text_clears_keep_as_is() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id, qa_status) VALUES ($1,'あいうえ','Some line','ja',10,20,30,300,$2,'layout_accepted')")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    let redo = |n: u32, body: serde_json::Value| {
        let (app, pool) = (app.clone(), pool.clone());
        async move {
            let job_id = format!("redo-keep-{n}-{region_id}");
            sqlx::query("INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, payload, lease_token, created_at, updated_at) VALUES ($1,'region-redo-tl','PROCESSING',$2,1,3,$3,$1,now(),now())")
                .bind(&job_id)
                .bind(image_id)
                .bind(serde_json::json!({"targetLanguage": "en"}).to_string())
                .execute(&pool)
                .await
                .unwrap();
            let mut body = body;
            body["jobId"] = serde_json::json!(job_id);
            let (status, _, text) = worker_post(
                &app,
                &pool,
                &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
                &body,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{text}");
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT qa_status FROM ocr_regions WHERE id = $1",
            )
            .bind(region_id)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    let nothing = redo(
        1,
        serde_json::json!({"translatedText": null, "translationFailed": true, "failureReason": "refused"}),
    )
    .await;
    assert_eq!(nothing.as_deref(), Some("layout_accepted"));

    let produced = redo(2, serde_json::json!({"translatedText": "A new line"})).await;
    assert_eq!(produced, None, "new text is judged again");

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn redo_ocr_requeues_the_translation_but_redo_translation_stands_alone() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'あいうえ','A plain line, ok','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    for (idx, kind) in [(0, "ocr"), (1, "translation")] {
        let layer = Uuid::new_v4();
        sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,$2,TRUE,$3,$4,$5,now())")
            .bind(layer)
            .bind(kind)
            .bind(idx)
            .bind(serde_json::json!({"layer_name": kind}))
            .bind(page_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) VALUES ($1,$2,10,20,100,50,TRUE,$3,$4)")
            .bind(Uuid::new_v4())
            .bind(if kind == "ocr" { "あいうえ" } else { "A plain line, ok" })
            .bind(layer)
            .bind(region_id)
            .execute(&pool)
            .await
            .unwrap();
    }

    // --- redo OCR: lands an OCR overlay AND requeues the translation ---
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        internal(None),
        Some(
            serde_json::json!({"text": "あいうえおかきくけこ…", "detectedLanguage": "ja"})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let ocr_overlays: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND type = 'ocr' AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        ocr_overlays, 1,
        "re-reading a region must leave an OCR overlay behind"
    );

    let tl_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE image_id = $1 AND type = 'region-redo-tl'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        tl_jobs, 1,
        "redo OCR must requeue the translation for that bubble"
    );

    // --- redo translation: one layer, and no OCR job comes back ---
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        internal(None),
        Some(serde_json::json!({"translatedText": "Is it really that late...?"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let tl_overlays: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND type = 'translation' AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(tl_overlays, 1, "a translation redo adds exactly one layer");

    let ocr_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE image_id = $1 AND type = 'region-redo-ocr'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        ocr_jobs, 0,
        "a translation redo must not re-run the OCR the user was working from"
    );

    sqlx::query("DELETE FROM jobs WHERE image_id = $1")
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_series(&pool, series_id).await;
}

/// A bubble is resolved through the region it belongs to, so which layers happen to be hidden or
/// stacked over one another cannot change where a redo lands. The first version required
/// `visible = TRUE`, which meant a redo silently did nothing once the user had toggled the layer
/// off — and, worse, on the second redo of the same bubble, because the first had hidden what it
/// replaced.
#[tokio::test]
async fn redo_targets_the_region_even_when_its_layers_are_hidden() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, _image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'あいうえ','first','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    // Both the layer and its element are hidden, as they would be after a manual toggle.
    let hidden_layer = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'translation',FALSE,0,$2,$3,now())")
        .bind(hidden_layer)
        .bind(serde_json::json!({"layer_name": "Translation"}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, font, layer_id, region_id) VALUES ($1,'first',10,20,100,50,FALSE,'Comic Neue',$2,$3)")
        .bind(Uuid::new_v4())
        .bind(hidden_layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .unwrap();

    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        internal(None),
        Some(serde_json::json!({"translatedText": "second"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (overlay_text, overlay_font): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT e.text, e.font FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE l.page_id = $1 AND l.metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("overlay must be created even though every layer for the region was hidden");
    assert_eq!(overlay_text.as_deref(), Some("second"));
    // Styling still comes from the element it supersedes, hidden or not.
    assert_eq!(overlay_font.as_deref(), Some("Comic Neue"));

    cleanup_series(&pool, series_id).await;
}

/// QA does not follow a redo the person asked for in the Reader, so a translation redo that
/// produced text clears the QA verdict on the wording it replaced; otherwise the region stayed on
/// Needs review for good. A redo that said nothing keeps it, and a settled verdict always stays.
#[tokio::test]
async fn a_translation_redo_clears_the_old_qa_verdict() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let cases = [
        ("failed", true, None),
        ("manual_review", true, None),
        ("failed", false, Some("failed")),
        ("reject_sfx", true, Some("reject_sfx")),
    ];
    for (before, produced, after) in cases {
        let region_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, \
               bbox_w, bbox_h, page_id, qa_status, qa_feedback) \
             VALUES ($1,'あいうえ','Old line','ja',10,20,100,50,$2,$3,'old note')",
        )
        .bind(region_id)
        .bind(page_id)
        .bind(before)
        .execute(&pool)
        .await
        .unwrap();
        let job_id = format!("redo-verdict-{region_id}");
        sqlx::query("INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, lease_token, created_at, updated_at) VALUES ($1,'region-redo-tl','PROCESSING',$2,1,3,$1,now(),now())")
            .bind(&job_id)
            .bind(image_id)
            .execute(&pool)
            .await
            .unwrap();
        let body = serde_json::json!({
            "jobId": job_id,
            "redoType": "translation",
            "translatedText": if produced { "New line" } else { "" },
            "translationFailed": !produced,
        })
        .to_string();
        let headers = worker_headers(&pool, &job_id).await;
        let (status, _, response) = request_with_headers(
            &app,
            "POST",
            &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
            &headers,
            Some(body),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{response}");
        let (qa_status, feedback): (Option<String>, Option<String>) =
            sqlx::query_as("SELECT qa_status, qa_feedback FROM ocr_regions WHERE id = $1")
                .bind(region_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(qa_status.as_deref(), after, "{before}, produced={produced}");
        assert_eq!(
            feedback.is_some(),
            after.is_some(),
            "{before}, produced={produced}"
        );
    }

    cleanup_series(&pool, series_id).await;
}

/// Codex P1. Every other callback in this pipeline claims its delivery before applying anything;
/// this one did not, which was survivable while it only wrote text. Once a repeat delivery could
/// stack a second history layer, double-write the cost, and queue a second *paid* translation, it
/// stopped being survivable.
#[tokio::test]
async fn a_repeated_region_callback_is_applied_once() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'あいうえ','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    let base_layer = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'ocr',TRUE,0,$2,$3,now())")
        .bind(base_layer)
        .bind(serde_json::json!({"layer_name": "OCR"}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) VALUES ($1,'あいうえ',10,20,100,50,TRUE,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(base_layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .unwrap();

    // The job the worker is reporting on, so claim_callback has a row to claim.
    let job_id = format!("redo-dup-{region_id}");
    sqlx::query("INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, lease_token, created_at, updated_at) VALUES ($1,'region-redo-ocr','PROCESSING',$2,1,3,$1,now(),now())")
        .bind(&job_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();

    let body_json = serde_json::json!({
        "jobId": job_id,
        "text": "あいうえおかきくけこ…",
        "detectedLanguage": "ja",
        "cost": {
            "currency": "USD", "estimated_cost": 0.00004, "prompt_tokens": 400,
            "completion_tokens": 10, "cached_tokens": 0, "unknown_calls": 0, "priced_calls": 1,
            "breakdown": [{
                "model": "qwen/qwen3-vl-32b-instruct", "provider": "openrouter",
                "estimated_cost": 0.00004, "prompt_tokens": 400, "completion_tokens": 10,
                "cached_tokens": 0, "generation_id": "gen-dup-1", "upstream_provider": "Alibaba",
                "cost_source": "authoritative", "stage": "region-redo-ocr", "duration_ms": 900
            }]
        }
    })
    .to_string();

    // Deliver it twice, exactly as a worker retry or a lost response would — same job, same
    // attempt, same lease, so both deliveries are equally entitled and only the claim separates
    // them.
    let headers = worker_headers(&pool, &job_id).await;
    for _ in 0..2 {
        let (status, _, body) = request_with_headers(
            &app,
            "POST",
            &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
            &headers,
            Some(body_json.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let overlays: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        overlays, 1,
        "a repeat delivery must not stack a second history layer"
    );

    let cost_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_costs WHERE image_id = $1 AND generation_id = 'gen-dup-1'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap_or(0);
    assert_eq!(cost_rows, 1, "the same call must not be billed twice");

    let tl_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE image_id = $1 AND type = 'region-redo-tl'",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        tl_jobs, 1,
        "a repeat delivery must not queue a second paid translation"
    );

    sqlx::query("DELETE FROM job_costs WHERE image_id = $1")
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM jobs WHERE image_id = $1")
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn region_callback_rolls_back_claim_when_cost_persistence_fails() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'before','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    let base_layer = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'ocr',TRUE,0,$2,$3,now())")
        .bind(base_layer)
        .bind(serde_json::json!({"layer_name": "OCR"}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) VALUES ($1,'before',10,20,100,50,TRUE,$2,$3)")
        .bind(Uuid::new_v4())
        .bind(base_layer)
        .bind(region_id)
        .execute(&pool)
        .await
        .unwrap();

    let job_id = format!("redo-cost-rollback-{region_id}");
    sqlx::query("INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, lease_token, created_at, updated_at) VALUES ($1,'region-redo-ocr','PROCESSING',$2,1,3,$1,now(),now())")
        .bind(&job_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();

    sqlx::query(
        "CREATE OR REPLACE FUNCTION public.fail_region_redo_cost_for_test() \
         RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN \
           IF NEW.generation_id = 'gen-cost-rollback' THEN \
             RAISE EXCEPTION 'forced job cost failure'; \
           END IF; \
           RETURN NEW; \
         END; \
         $$",
    )
    .execute(&pool)
    .await
    .expect("failure function");
    sqlx::query("DROP TRIGGER IF EXISTS fail_region_redo_cost_for_test ON job_costs")
        .execute(&pool)
        .await
        .expect("drop stale trigger");
    sqlx::query(
        "CREATE TRIGGER fail_region_redo_cost_for_test \
         BEFORE INSERT ON job_costs FOR EACH ROW \
         EXECUTE FUNCTION public.fail_region_redo_cost_for_test()",
    )
    .execute(&pool)
    .await
    .expect("failure trigger");

    let payload = serde_json::json!({
        "jobId": job_id,
        "text": "after",
        "detectedLanguage": "ja",
        "cost": {
            "breakdown": [{
                "provider": "openrouter", "model": "test/model",
                "estimated_cost": 0.001, "generation_id": "gen-cost-rollback",
                "stage": "region-redo-ocr"
            }]
        }
    })
    .to_string();
    let headers = worker_headers(&pool, &job_id).await;
    let (failed_status, _, failed_body) = request_with_headers(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        &headers,
        Some(payload.clone()),
    )
    .await;

    let text_after_failure: Option<String> =
        sqlx::query_scalar("SELECT text FROM ocr_regions WHERE id = $1")
            .bind(region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let overlays_after_failure: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let claim_after_failure: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT callback_applied_at FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    sqlx::query("DROP TRIGGER fail_region_redo_cost_for_test ON job_costs")
        .execute(&pool)
        .await
        .expect("drop failure trigger");
    sqlx::query("DROP FUNCTION public.fail_region_redo_cost_for_test()")
        .execute(&pool)
        .await
        .expect("drop failure function");

    let rolled_back = failed_status == StatusCode::INTERNAL_SERVER_ERROR
        && text_after_failure.as_deref() == Some("before")
        && overlays_after_failure == 0
        && claim_after_failure.is_none();
    if !rolled_back {
        cleanup_series(&pool, series_id).await;
        panic!(
            "cost failure must roll back callback and claim: status={failed_status}, body={failed_body}, text={text_after_failure:?}, overlays={overlays_after_failure}, claim={claim_after_failure:?}"
        );
    }

    let (retry_status, _, retry_body) = request_with_headers(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        &headers,
        Some(payload),
    )
    .await;
    assert_eq!(retry_status, StatusCode::OK, "{retry_body}");
    let (current_text, claimed, cost_rows): (Option<String>, bool, i64) = sqlx::query_as(
        "SELECT r.text, j.callback_applied_at IS NOT NULL, \
           (SELECT COUNT(*) FROM job_costs c WHERE c.job_id = j.id) \
         FROM ocr_regions r CROSS JOIN jobs j WHERE r.id = $1 AND j.id = $2",
    )
    .bind(region_id)
    .bind(&job_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(current_text.as_deref(), Some("after"));
    assert!(claimed);
    assert_eq!(cost_rows, 1);

    cleanup_series(&pool, series_id).await;
}

/// Codex P2. Ordering by z_order alone can pick a hidden element sitting above a visible one — the
/// update then hides what was already invisible, and the visible stale text stays underneath the
/// new overlay, compositing old and new together. What is rendering wins the tie.
#[tokio::test]
async fn redo_supersedes_the_element_that_is_actually_rendering() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, _image_id) = seed_pipeline(&pool).await;

    let region_id = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,'あいうえ','visible one','ja',10,20,100,50,$2)")
        .bind(region_id)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    // Lower layer is the one on screen; a hidden layer sits above it.
    let visible_layer = Uuid::new_v4();
    let visible_element = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'translation',TRUE,0,$2,$3,now())")
        .bind(visible_layer)
        .bind(serde_json::json!({"layer_name": "Translation"}))
        .bind(page_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, font, layer_id, region_id) VALUES ($1,'visible one',10,20,100,50,TRUE,'Comic Neue',$2,$3)")
        .bind(visible_element)
        .bind(visible_layer)
        .bind(region_id)
        .execute(&pool).await.unwrap();

    let hidden_layer = Uuid::new_v4();
    let hidden_element = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'translation',FALSE,5,$2,$3,now())")
        .bind(hidden_layer)
        .bind(serde_json::json!({"layer_name": "Translation (hidden)"}))
        .bind(page_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, font, layer_id, region_id) VALUES ($1,'hidden one',99,99,10,10,TRUE,'Arial',$2,$3)")
        .bind(hidden_element)
        .bind(hidden_layer)
        .bind(region_id)
        .execute(&pool).await.unwrap();

    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{region_id}/callback"),
        internal(None),
        Some(serde_json::json!({"translatedText": "redone"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Geometry comes from the element that was on screen, not the hidden one above it.
    let (_, overlay_font, overlay_x): (Option<String>, Option<String>, f64) = sqlx::query_as(
        "SELECT e.text, e.font, e.x FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE l.page_id = $1 AND l.metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("overlay");
    assert_eq!(
        overlay_font.as_deref(),
        Some("Comic Neue"),
        "took geometry from the hidden element"
    );
    assert_eq!(overlay_x, 10.0);

    // The visible stale element steps aside, but the hidden historical layer keeps its own element
    // available for a future toggle.
    let element_visibility: Vec<(Uuid, Option<bool>)> =
        sqlx::query_as("SELECT id, visible FROM layer_elements WHERE id = ANY($1) ORDER BY id")
            .bind([visible_element, hidden_element])
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(element_visibility.contains(&(visible_element, Some(false))));
    assert!(element_visibility.contains(&(hidden_element, Some(true))));

    // Nothing stale on a rendered layer is left showing through the new text.
    let still_visible: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE e.region_id = $1 AND e.visible = TRUE AND l.visible = TRUE \
           AND l.metadata_json->>'overlay' IS DISTINCT FROM 'true'",
    )
    .bind(region_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        still_visible, 0,
        "a stale element left visible composites under the new one"
    );

    cleanup_series(&pool, series_id).await;
}

/// Codex P1 on the second pass, and the most damaging bug in this branch. get_image_info treats
/// the highest-z OCR layer as the definitive set of regions for the page. A region-redo overlay is
/// a one-element layer that sits at the top of that stack, so counting it collapsed `ocrRegions`
/// to the single redone bubble — for the reader and for the worker's own redo handler, which reads
/// this endpoint to find the region it was asked to redo.
#[tokio::test]
async fn an_ocr_overlay_does_not_shrink_the_page_to_one_region() {
    let Some((app, pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;

    // A full OCR pass over three bubbles.
    let full_layer = Uuid::new_v4();
    sqlx::query("INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) VALUES ($1,'ocr',TRUE,0,$2,$3,now())")
        .bind(full_layer)
        .bind(serde_json::json!({"layer_name": "OCR"}))
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();

    let mut region_ids = Vec::new();
    for i in 0..3 {
        let region_id = Uuid::new_v4();
        sqlx::query("INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) VALUES ($1,$2,'ja',$3,20,100,50,$4)")
            .bind(region_id)
            .bind(format!("bubble {i}"))
            .bind(i * 10)
            .bind(page_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) VALUES ($1,$2,$3,20,100,50,TRUE,$4,$5)")
            .bind(Uuid::new_v4())
            .bind(format!("bubble {i}"))
            .bind(f64::from(i * 10))
            .bind(full_layer)
            .bind(region_id)
            .execute(&pool)
            .await
            .unwrap();
        region_ids.push(region_id);
    }

    // Redo one of them, which lands a one-element OCR overlay above the full pass.
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/tlhub/api/internal/ocr-regions/{}/callback", region_ids[1]),
        internal(None),
        Some(serde_json::json!({"text": "re-read", "detectedLanguage": "ja"}).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let overlay_z: Option<i32> = sqlx::query_scalar(
        "SELECT MAX(z_order) FROM layers WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        overlay_z.unwrap() > 0,
        "overlay must sit above the full pass for this to be a real test"
    );

    let (status, _, body) = request(
        &app,
        "GET",
        &format!("/tlhub/api/internal/images/{image_id}?pageId={page_id}"),
        internal(None),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let info: serde_json::Value = serde_json::from_str(&body).unwrap();
    let returned = info["ocrRegions"].as_array().expect("ocrRegions");
    assert_eq!(
        returned.len(),
        3,
        "the page still has three bubbles; an overlay is a patch, not a complete pass"
    );

    // And the redone one carries its new text.
    let redone = returned
        .iter()
        .find(|r| r["id"] == region_ids[1].to_string())
        .expect("redone region still present");
    assert_eq!(redone["text"], "re-read");

    sqlx::query("DELETE FROM jobs WHERE image_id = $1")
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_series(&pool, series_id).await;
}

/// Refusal plan §5: a job whose routes are all parked is deferred, not failed and not retried. It
/// goes back to PENDING with the same attempt and a new lease, is not queued again until it is due,
/// cannot be started early by any delivery, and a run that already finished answers a late
/// heartbeat or COMPLETED with its stored outcome instead of a conflict.
#[tokio::test]
async fn a_parked_job_defers_without_spending_an_attempt_and_finishes_once() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _queue_guard = QUEUE_GUARD.lock().await;
    let (series_id, chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    manga_backend::jobs::coordinator::start_pipeline(
        &state,
        image_id,
        Some(page_id),
        Some(chapter_id),
    )
    .await;
    let payload = pop_for_page(&redis, "queue:panel-detection", page_id)
        .await
        .expect("the first stage was queued");
    let job_id = payload["jobId"].as_str().unwrap().to_string();
    worker_starts(&app, &pool, &job_id).await;
    let (attempt_before, lease_before): (Option<i32>, Option<String>) =
        sqlx::query_as("SELECT attempt, lease_token FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    // Out-of-range waits and a deferral that advances the attempt are refused.
    for seconds in ["0", "901", "soon"] {
        let (status, ..) = worker_status(
            &app,
            &pool,
            &job_id,
            serde_json::json!({"status": "PENDING", "retryAfterSeconds": seconds}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{seconds}");
    }
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({
            "status": "PENDING",
            "retryAfterSeconds": "120",
            "attempt": (attempt_before.unwrap_or(1) + 1).to_string(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "a deferral keeps its attempt");

    let (status, _, body) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({
            "status": "PENDING",
            "retryAfterSeconds": "120",
            "error": "provider parked",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (state_now, attempt, lease, payload_raw, seconds_left): (
        String,
        Option<i32>,
        Option<String>,
        String,
        f64,
    ) = sqlx::query_as(
        "SELECT status, attempt, lease_token, payload, \
                EXTRACT(EPOCH FROM (not_before - now()))::float8 FROM jobs WHERE id = $1",
    )
    .bind(&job_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state_now, "PENDING");
    assert_eq!(attempt, attempt_before, "no attempt is spent");
    assert_ne!(lease, lease_before, "a new lease for the deferral");
    assert!((100.0..=121.0).contains(&seconds_left), "{seconds_left}");
    let stored: serde_json::Value = serde_json::from_str(&payload_raw).unwrap();
    assert_eq!(stored["deferrals"], 1);
    assert_eq!(stored["leaseToken"].as_str(), lease.as_deref());
    assert!(
        pop_for_page(&redis, "queue:panel-detection", page_id)
            .await
            .is_none(),
        "a deferred job is not queued before it is due"
    );

    // No delivery starts it early, and a release before it is due does nothing.
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PROCESSING"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    manga_backend::jobs::coordinator::release_due_deferrals(&state).await;
    assert!(
        pop_for_page(&redis, "queue:panel-detection", page_id)
            .await
            .is_none()
    );

    // Once due, it is queued exactly once and can start.
    sqlx::query("UPDATE jobs SET not_before = now() - interval '1 second' WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(manga_backend::jobs::coordinator::release_due_deferrals(&state).await >= 1);
    let released = pop_for_page(&redis, "queue:panel-detection", page_id)
        .await
        .expect("released when due");
    assert_eq!(released["deferrals"], 1);
    manga_backend::jobs::coordinator::release_due_deferrals(&state).await;
    assert!(
        pop_for_page(&redis, "queue:panel-detection", page_id)
            .await
            .is_none(),
        "released once"
    );
    worker_starts(&app, &pool, &job_id).await;

    // The deferral budget is bounded.
    sqlx::query(
        "UPDATE jobs SET payload = jsonb_set(payload::jsonb, '{deferrals}', '12')::text WHERE id = $1",
    )
    .bind(&job_id)
    .execute(&pool)
    .await
    .unwrap();
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PENDING", "retryAfterSeconds": "60"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // One terminal writer: a late heartbeat of the same identity is told the stored outcome.
    sqlx::query("UPDATE jobs SET status = 'COMPLETED', callback_applied_at = now() WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, body) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "PROCESSING", "heartbeat": "true"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["status"], "COMPLETED");
    assert_eq!(answer["terminal"], true);

    // A run that finished with review work keeps that outcome through a trailing COMPLETED. Only
    // the attempt whose callback was applied may relabel it.
    let (attempt, input_generation, lease_token): (i32, i32, String) =
        sqlx::query_as("SELECT attempt, input_generation, lease_token FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let applied = manga_backend::jobs::coordinator::CallbackIdentity {
        job_id: job_id.clone(),
        attempt,
        input_generation,
        lease_token,
    };
    let superseded = manga_backend::jobs::coordinator::CallbackIdentity {
        attempt: attempt - 1,
        ..applied.clone()
    };
    assert!(!manga_backend::jobs::coordinator::mark_needs_review(&state, &superseded).await);
    assert!(manga_backend::jobs::coordinator::mark_needs_review(&state, &applied).await);
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "COMPLETED"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let stored: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, "NEEDS_REVIEW");

    // FAILED never becomes COMPLETED or NEEDS_REVIEW.
    sqlx::query("UPDATE jobs SET status = 'FAILED' WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, ..) = worker_status(
        &app,
        &pool,
        &job_id,
        serde_json::json!({"status": "COMPLETED"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(!manga_backend::jobs::coordinator::mark_needs_review(&state, &applied).await);

    let _ = sqlx::query("DELETE FROM jobs WHERE page_id = $1")
        .bind(page_id)
        .execute(&pool)
        .await;
    cleanup_series(&pool, series_id).await;
}

/// A first translation run where every region declines leaves the regions flagged, so the job
/// ends as NEEDS_REVIEW and the page is listed for review, instead of a quiet COMPLETED.
#[tokio::test]
async fn an_all_declined_first_translation_needs_review() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _guard = QUEUE_GUARD.lock().await;
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    let region_ids = [Uuid::new_v4(), Uuid::new_v4()];
    for (region_id, x) in region_ids.iter().zip([2, 24]) {
        sqlx::query(
            "INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES ($1, 'あいう', 'ja', $2, 2, 12, 12, $3)",
        )
        .bind(region_id)
        .bind(x)
        .bind(page_id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let job_id = manga_backend::jobs::coordinator::enqueue_job_returning_id(
        &state,
        "translation",
        image_id,
        Some(page_id),
        None,
        "normal",
        |_| {},
        None,
    )
    .await
    .expect("job persisted");
    let _ = pop_for_page(&redis, "queue:translation", page_id).await;

    // Declined with a stated reason: review work, not an exhausted stage.
    let callback = serde_json::json!({
        "jobId": job_id,
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "translations": region_ids.iter().map(|id| serde_json::json!({
            "regionId": id.to_string(), "translatedText": null, "translationFailed": true,
            "failureReason": "refused", "pageId": page_id.to_string()
        })).collect::<Vec<_>>(),
    });
    let (status, _, body) = worker_runs(
        &app,
        &pool,
        "/tlhub/api/internal/jobs/callback/translation",
        &callback,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let flagged: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ocr_regions WHERE page_id = $1 AND translation_failed IS TRUE \
           AND translation_failure_reason = 'refused'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        flagged, 2,
        "every declined region is flagged with its reason"
    );
    let stored: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, "NEEDS_REVIEW");

    let _ = sqlx::query("DELETE FROM jobs WHERE page_id = $1")
        .bind(page_id)
        .execute(&pool)
        .await;
    cleanup_series(&pool, series_id).await;
}

/// Refusal plan §6: a call abandoned at its deadline reports its usage late. The row is bound to
/// the issued job, image and attempt, recorded once per call ID (shared with the on-time
/// breakdown), accepted after the job has finished, and never changes the job.
#[tokio::test]
async fn late_usage_is_recorded_once_and_never_touches_the_job() {
    let Some((app, pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let _guard = QUEUE_GUARD.lock().await;
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool).await;
    let job_id = manga_backend::jobs::coordinator::enqueue_job_returning_id(
        &state,
        "qa",
        image_id,
        Some(page_id),
        None,
        "normal",
        |_| {},
        None,
    )
    .await
    .expect("job persisted");
    let _ = pop_for_page(&redis, "queue:qa", page_id).await;
    worker_starts(&app, &pool, &job_id).await;
    // The job finishes first; the late call reports after that.
    sqlx::query("UPDATE jobs SET status = 'COMPLETED' WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let job_before: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(j) - 'updated_at' FROM jobs j WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();

    let uri = format!("/tlhub/api/internal/jobs/{job_id}/late-usage");
    let post = |body: serde_json::Value| {
        let app = app.clone();
        let uri = uri.clone();
        async move { request(&app, "POST", &uri, internal(None), Some(body.to_string())).await }
    };
    let usage = serde_json::json!({
        "provider": "openrouter", "model": "m/vlm", "prompt_tokens": 1200,
        "completion_tokens": 300, "estimated_cost": 0.0042, "cost_source": "authoritative",
        "generation_id": "gen-late-1", "stage": "qa"
    });
    let body = |call_id: &str, attempt: i64, image: Uuid| {
        serde_json::json!({
            "imageId": image.to_string(), "attempt": attempt, "callId": call_id, "usage": usage
        })
    };

    let (status, _, answer) = post(body("call-1", 1, image_id)).await;
    assert_eq!(status, StatusCode::CREATED, "{answer}");
    let (status, _, answer) = post(body("call-1", 1, image_id)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer, r#"{"recorded":false}"#,
        "a repeated delivery is recorded once"
    );

    // Bound to what was issued.
    let (status, ..) = post(body("call-2", 99, image_id)).await;
    assert_eq!(status, StatusCode::CONFLICT, "an attempt never issued");
    let (status, ..) = post(body("call-2", 1, Uuid::new_v4())).await;
    assert_eq!(status, StatusCode::CONFLICT, "another image");
    for malformed in [
        serde_json::json!({"imageId": image_id.to_string(), "attempt": 1, "usage": usage}),
        serde_json::json!({"imageId": image_id.to_string(), "attempt": 0, "callId": "c", "usage": usage}),
        serde_json::json!({"imageId": image_id.to_string(), "attempt": 1, "callId": "x".repeat(129), "usage": usage}),
        serde_json::json!({"imageId": image_id.to_string(), "attempt": 1, "callId": "c"}),
    ] {
        let (status, ..) = post(malformed).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, ..) = request(
        &app,
        "POST",
        &uri,
        None,
        Some(body("call-2", 1, image_id).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The on-time breakdown shares the key: the same call is not counted twice, another one is.
    manga_backend::jobs::coordinator::save_job_costs(
        &state,
        image_id,
        Some(&job_id),
        &serde_json::json!({"breakdown": [
            {"model": "m/vlm", "estimated_cost": 0.0042, "call_id": "call-1"},
            {"model": "m/vlm", "estimated_cost": 0.001, "call_id": "call-3"},
            {"model": "m/old", "estimated_cost": 0.002},
            {"model": "m/old", "estimated_cost": 0.002},
        ]}),
    )
    .await;
    let rows: Vec<(Option<String>, bool, Option<String>)> = sqlx::query_as(
        "SELECT call_id, late, generation_id FROM job_costs WHERE origin_job_id = $1 \
         ORDER BY call_id NULLS LAST",
    )
    .bind(&job_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (Some("call-1".into()), true, Some("gen-late-1".into())),
            (Some("call-3".into()), false, None),
            (None, false, None),
            (None, false, None),
        ],
        "calls without an ID are never merged"
    );

    let job_after: serde_json::Value =
        sqlx::query_scalar("SELECT to_jsonb(j) - 'updated_at' FROM jobs j WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(job_before, job_after, "late usage writes cost only");

    // A cleared job: nothing to bind to, so the worker stops; the rows keep the job's ID.
    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let (status, ..) = post(body("call-4", 1, image_id)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM job_costs WHERE origin_job_id = $1 AND job_id IS NULL",
    )
    .bind(&job_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(kept, 4);

    cleanup_series(&pool, series_id).await;
}
