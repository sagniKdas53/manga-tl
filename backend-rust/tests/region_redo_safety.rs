//! A region translation redo that produced nothing must keep the text the region already had.
//!
//! Two bugs met in this route. The write was
//! `translated_text = CASE WHEN $4 THEN $5 …, translation_failed = CASE WHEN $4 THEN FALSE …`
//! with `$4 = contains_key("translatedText")`, and the worker always sent the key -- null on
//! failure -- so a failed redo nulled a good translation *and* cleared the flag that marks it
//! unusable. One click on "Redo TL" against a model that refuses lost the text.
//!
//! The obvious fix, dropping the key on failure, swaps one bug for another: the same
//! `contains_key` also picked the job type for the callback claim, so a payload without the key
//! claimed as `region-redo-ocr`, mismatched the real `region-redo-tl` job, and came back 409 --
//! which sends the worker into an RQ retry. Hence the explicit `redoType`, and hence this test
//! asserting the status as well as the data.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use manga_backend::config::{DatabaseConfig, MinioConfig};
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::state::AppState;
use tower::ServiceExt;
use uuid::Uuid;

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

async fn app() -> Option<(Router, sqlx::PgPool)> {
    let pool = common::connect(&db_config_from_env()?).await.ok()?;
    let minio = MinioConfig {
        endpoint: "http://localhost:9000".into(),
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    };
    let config = manga_backend::config::Config {
        context_path: "/tlhub".into(),
        port: 0,
        development: true,
        database: db_config_from_env()?,
        jwt_secret: None,
        // Set, unlike the other suites' harnesses: this route rejects a request whose
        // X-Internal-Token does not match a configured one, and that includes "none configured".
        internal_api_token: Some(INTERNAL_TOKEN.into()),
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
        pool,
        JwtUtils::new("test-secret".into(), 3_600_000),
        MinioService::new(&minio),
        None,
    );
    let pool = state.pool.clone();
    Some((manga_backend::routes::build_router(state), pool))
}

struct Seeded {
    series_id: Uuid,
    page_id: Uuid,
    region_id: Uuid,
    job_id: String,
    attempt: i32,
    input_generation: i32,
}

async fn seed(pool: &sqlx::PgPool, translated: Option<&str>) -> Seeded {
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, \
         original_language, source_language, target_language) \
         VALUES ($1, now(), now(), 'Region Redo Safety', 'rightToLeft', 'ja', 'ja', 'en')",
    )
    .bind(series_id)
    .execute(pool)
    .await
    .expect("series");

    let chapter_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 1, now(), now(), TRUE, $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .execute(pool)
    .await
    .expect("chapter");

    let image_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO images (id, storage_path, filename, created_at) \
         VALUES ($1, 'originals/p1.png', 'p1.png', now())",
    )
    .bind(image_id)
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

    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, text, translated_text, detected_language, \
         bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
         VALUES (uuid_generate_v4(),'src',$2,'ja',10,20,100,50,$1) RETURNING id",
    )
    .bind(page_id)
    .bind(translated)
    .fetch_one(pool)
    .await
    .expect("region");

    let input_generation: i32 =
        sqlx::query_scalar("SELECT input_generation FROM pages WHERE id = $1")
            .bind(page_id)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
    let job_id = format!("region-redo-tl-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, \
           input_generation, lease_token, started_at, created_at, updated_at) \
         VALUES ($1,'region-redo-tl','PROCESSING',$2,$3,1,3,$4,$1,now(),now(),now())",
    )
    .bind(&job_id)
    .bind(image_id)
    .bind(page_id)
    .bind(input_generation)
    .execute(pool)
    .await
    .expect("job");

    Seeded {
        series_id,
        page_id,
        region_id,
        job_id,
        attempt: 1,
        input_generation,
    }
}

async fn cleanup(pool: &sqlx::PgPool, series_id: Uuid) {
    let _ = sqlx::query(
        "DELETE FROM jobs WHERE page_id IN ( \
           SELECT p.id FROM pages p JOIN chapters c ON c.id = p.chapter_id WHERE c.series_id = $1)",
    )
    .bind(series_id)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(pool)
        .await;
}

/// A second `region-redo-tl` job on the same region, so a follow-up callback is the current
/// attempt rather than a stale one. The claim fences on job id, attempt and input generation, so
/// re-posting under the first job's id would be rejected before any write.
async fn reseed_job(pool: &sqlx::PgPool, seeded: &Seeded) {
    let image_id: Uuid = sqlx::query_scalar("SELECT image_id FROM pages WHERE id = $1")
        .bind(seeded.page_id)
        .fetch_one(pool)
        .await
        .expect("page image");
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, \
           input_generation, lease_token, started_at, created_at, updated_at) \
         VALUES ($1,'region-redo-tl','PROCESSING',$2,$3,1,3,$4,$1,now(),now(),now())",
    )
    .bind(&seeded.job_id)
    .bind(image_id)
    .bind(seeded.page_id)
    .bind(seeded.input_generation)
    .execute(pool)
    .await
    .expect("second job");
}

async fn post_callback(app: Router, seeded: &Seeded, body: serde_json::Value) -> StatusCode {
    let request = Request::builder()
        .method("POST")
        .uri(format!(
            "/tlhub/api/internal/ocr-regions/{}/callback",
            seeded.region_id
        ))
        .header("Content-Type", "application/json")
        .header("X-Internal-Token", INTERNAL_TOKEN)
        .header("X-Job-Id", &seeded.job_id)
        .header("X-Job-Attempt", seeded.attempt.to_string())
        .header("X-Input-Generation", seeded.input_generation.to_string())
        .header("X-Lease-Token", &seeded.job_id)
        .body(Body::from(body.to_string()))
        .unwrap();
    app.oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn a_failed_region_redo_keeps_the_previous_translation_and_answers_ok() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, Some("a good translation")).await;

    let status = post_callback(
        app,
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id,
            // No `translatedText`: the redo produced nothing. `redoType` is what tells the route
            // this is still a translation callback, so the claim looks up the right job type.
            "redoType": "translation",
            "translationFailed": true,
        }),
    )
    .await;

    assert_eq!(
        status,
        StatusCode::OK,
        "a failed redo is a delivered result, not a conflict — a 409 sends the worker into an \
         RQ retry that will refuse again"
    );

    let (text, failed): (Option<String>, Option<bool>) =
        sqlx::query_as("SELECT translated_text, translation_failed FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        text.as_deref(),
        Some("a good translation"),
        "the previous translation must survive a redo that produced nothing"
    );
    assert_ne!(
        failed,
        Some(true),
        "and a region that still carries a good translation must not be marked failed"
    );

    // No overlay layer either: it would sit on top of the stack, visible and textless, covering
    // the reading it was meant to replace.
    let overlay_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(seeded.page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        overlay_count, 0,
        "a refusal is not a reading worth recording"
    );

    cleanup(&pool, seeded.series_id).await;
}

/// A redo flagged failed is not a reading, even when the worker sent text along with the flag
/// (a decline written as prose, a rejected or truncated answer). History is written only for a
/// produced translation, never because a non-empty `translatedText` key is present.
#[tokio::test]
async fn a_failed_redo_that_carries_text_writes_no_history() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, Some("a good translation")).await;
    // A drawn translation element for the region, so an overlay *could* be written: without one
    // the overlay step has nothing to supersede and this test would pass vacuously.
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, page_id, created_at) \
         VALUES ($1, 'translation', 'en', TRUE, 1, $2, now())",
    )
    .bind(layer_id)
    .bind(seeded.page_id)
    .execute(&pool)
    .await
    .expect("layer");
    sqlx::query(
        "INSERT INTO layer_elements (id, text, x, y, visible, layer_id, region_id) \
         VALUES ($1, 'a good translation', 0, 0, TRUE, $2, $3)",
    )
    .bind(Uuid::new_v4())
    .bind(layer_id)
    .bind(seeded.region_id)
    .execute(&pool)
    .await
    .expect("element");

    let status = post_callback(
        app,
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id,
            "redoType": "translation",
            "translatedText": "not a translation",
            "translationFailed": true,
            "failureReason": "refused",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let text: Option<String> =
        sqlx::query_scalar("SELECT translated_text FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(text.as_deref(), Some("a good translation"));
    let overlay_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layers WHERE page_id = $1 AND metadata_json->>'overlay' = 'true'",
    )
    .bind(seeded.page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(overlay_count, 0, "a failed attempt leaves no history layer");

    cleanup(&pool, seeded.series_id).await;
}

#[tokio::test]
async fn a_successful_region_redo_still_writes_its_text() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, Some("the old reading")).await;

    let status = post_callback(
        app,
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id,
            "redoType": "translation",
            "translatedText": "the new reading",
            "translationFailed": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (text, failed): (Option<String>, Option<bool>) =
        sqlx::query_as("SELECT translated_text, translation_failed FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(text.as_deref(), Some("the new reading"));
    assert_ne!(failed, Some(true));

    cleanup(&pool, seeded.series_id).await;
}

#[tokio::test]
async fn a_failed_redo_on_a_region_with_no_translation_records_the_failure() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, None).await;

    let status = post_callback(
        app,
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id,
            "redoType": "translation",
            "translationFailed": true,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let failed: Option<bool> =
        sqlx::query_scalar("SELECT translation_failed FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        failed,
        Some(true),
        "with nothing to preserve, the failure is all there is to record"
    );

    cleanup(&pool, seeded.series_id).await;
}

/// A refused redo has to say it was refused.
///
/// This route writes its own UPDATE -- the page-translation path in `coordinator.rs` is a
/// different statement -- so the reason has to be written here too. Without it a refused redo and
/// a timed-out redo are the same event to the user: the previous text stays, the spinner stops,
/// and nothing says whether to pick another model or just try again.
#[tokio::test]
async fn a_refused_region_redo_records_why_and_a_later_success_clears_it() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, Some("a good translation")).await;

    let status = post_callback(
        app.clone(),
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id,
            "redoType": "translation",
            "translationFailed": true,
            "failureReason": "refused",
            "refusalDetail": "the model said it would rather not",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (reason, detail, text): (Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT translation_failure_reason, translation_refusal_detail, translated_text \
         FROM ocr_regions WHERE id = $1",
    )
    .bind(seeded.region_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        reason.as_deref(),
        Some("refused"),
        "the redo route must store the reason, or the Reader cannot tell the user a model declined"
    );
    assert_eq!(
        detail.as_deref(),
        Some("the model said it would rather not")
    );
    assert_eq!(
        text.as_deref(),
        Some("a good translation"),
        "and recording a refusal must not disturb the text the page already had"
    );

    // A later redo that succeeds must clear it, or the region reports a refusal forever.
    let seeded2 = Seeded {
        job_id: Uuid::new_v4().to_string(),
        ..seeded
    };
    reseed_job(&pool, &seeded2).await;
    let status = post_callback(
        app,
        &seeded2,
        serde_json::json!({
            "jobId": seeded2.job_id,
            "redoType": "translation",
            "translatedText": "Hello at last",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (reason, detail): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT translation_failure_reason, translation_refusal_detail FROM ocr_regions WHERE id = $1",
    )
    .bind(seeded.region_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        reason.is_none() && detail.is_none(),
        "a successful redo must clear the refusal it replaces"
    );

    cleanup(&pool, seeded.series_id).await;
}

/// A redo that fails without stating a reason keeps the reason an earlier redo stated.
#[tokio::test]
async fn a_redo_without_a_stated_reason_keeps_the_last_one() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, None).await;
    let first = post_callback(
        app.clone(),
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id, "redoType": "translation", "translationFailed": true,
            "failureReason": "refused", "refusalDetail": "the model's own words",
        }),
    )
    .await;
    assert_eq!(first, StatusCode::OK);

    let second_job = Seeded {
        job_id: Uuid::new_v4().to_string(),
        ..seeded
    };
    reseed_job(&pool, &second_job).await;
    let second = post_callback(
        app,
        &second_job,
        serde_json::json!({
            "jobId": second_job.job_id, "redoType": "translation", "translationFailed": true,
            "failureReason": "refused",
        }),
    )
    .await;
    assert_eq!(second, StatusCode::OK);

    let detail: Option<String> =
        sqlx::query_scalar("SELECT translation_refusal_detail FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(detail.as_deref(), Some("the model's own words"));
    cleanup(&pool, seeded.series_id).await;
}

/// A redo that produced nothing was still paid for. Its cost is saved with the claim: the early
/// return that skips the overlay used to commit first and drop the cost, and a redelivery could
/// not put it back because the callback was already applied.
#[tokio::test]
async fn a_redo_that_produced_nothing_still_records_its_cost() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let seeded = seed(&pool, Some("a good translation")).await;
    let status = post_callback(
        app,
        &seeded,
        serde_json::json!({
            "jobId": seeded.job_id, "redoType": "translation", "translationFailed": true,
            "failureReason": "refused",
            "cost": {"estimated_cost": 0.0042, "provider": "openrouter", "model": "m/one",
                     "prompt_tokens": 900, "completion_tokens": 40},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let image_id: Uuid = sqlx::query_scalar("SELECT image_id FROM pages WHERE id = $1")
        .bind(seeded.page_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let costs: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM job_costs WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(costs, 1, "the refused attempt's spend is recorded");
    let text: Option<String> =
        sqlx::query_scalar("SELECT translated_text FROM ocr_regions WHERE id = $1")
            .bind(seeded.region_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        text.as_deref(),
        Some("a good translation"),
        "and nothing else changed"
    );
    cleanup(&pool, seeded.series_id).await;
}
