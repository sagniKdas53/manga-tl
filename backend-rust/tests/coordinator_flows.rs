//! JobCoordinatorService flow tests that the endpoint suites cannot reach directly:
//! QA retry-budget exhaustion, hybrid-QA visibility sweep and the reader-mode
//! short-circuit (JobCoordinatorServiceTest additions from the Phase-4 matrix).
//!
//! Requires REAL Postgres + Valkey.

mod common;

use std::sync::Arc;
use uuid::Uuid;

use manga_backend::config::{DatabaseConfig, MinioConfig};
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

async fn app() -> Option<(sqlx::PgPool, Arc<RedisService>, AppState)> {
    let pool = common::connect(&db_config_from_env()?).await.ok()?;
    let addr = std::env::var("REDIS_TEST_ADDR").ok()?;
    let (host, port) = addr.split_once(':')?;
    let redis = Arc::new(
        RedisService::connect(host, port.parse().expect("numeric port"))
            .await
            .expect("redis connect"),
    );
    let minio = MinioConfig {
        endpoint: std::env::var("MINIO_TEST_ENDPOINT")
            .unwrap_or_else(|_| "http://localhost:9000".into()),
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    };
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
        MinioService::new(&minio),
        Some(redis.clone()),
    );
    Some((pool, redis, state))
}

/// Seeds series → chapter → page → image; series languages configurable.
async fn seed_pipeline(
    pool: &sqlx::PgPool,
    source_language: Option<&str>,
    target_language: Option<&str>,
) -> (Uuid, Uuid, Uuid, Uuid) {
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language, source_language, target_language) \
         VALUES ($1, now(), now(), 'Coordinator E2E', 'rightToLeft', $2, $3, $4)",
    )
    .bind(series_id)
    .bind(source_language.unwrap_or("ja"))
    .bind(source_language)
    .bind(target_language)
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
    // A real-looking SHA-256: `prepare_hybrid_qa` ends by snapshotting the page scene, and the
    // scene builder refuses an image whose hash is not 64 hex digits.
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'coord.png', 'originals/coord.png', $2, 64, 64)",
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

/// Seed the PROCESSING job row a stage callback reports on, and return its identity.
///
/// Callbacks are fenced on `(jobId, attempt, input_generation, lease_token)` now, so a test that
/// calls a handler directly has to speak for a real attempt exactly as the internal route does.
/// The lease token is the job id: unique per row, and readable in a failure message.
async fn seed_stage_job(
    pool: &sqlx::PgPool,
    job_type: &str,
    image_id: Uuid,
    page_id: Option<Uuid>,
) -> (String, manga_backend::jobs::coordinator::CallbackIdentity) {
    let job_id = format!("{job_type}-{}", Uuid::new_v4());
    let input_generation: i32 = match page_id {
        Some(page_id) => sqlx::query_scalar("SELECT input_generation FROM pages WHERE id = $1")
            .bind(page_id)
            .fetch_one(pool)
            .await
            .unwrap_or(0),
        None => 0,
    };
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, page_id, attempt, max_attempts, \
           input_generation, lease_token, started_at, created_at, updated_at) \
         VALUES ($1,$2,'PROCESSING',$3,$4,1,3,$5,$1,now(),now(),now())",
    )
    .bind(&job_id)
    .bind(job_type)
    .bind(image_id)
    .bind(page_id)
    .bind(input_generation)
    .execute(pool)
    .await
    .expect("stage job");
    let identity = manga_backend::jobs::coordinator::CallbackIdentity {
        job_id: job_id.clone(),
        attempt: 1,
        input_generation,
        lease_token: job_id.clone(),
    };
    (job_id, identity)
}

/// Bind a QA job to the page's current scene and a render artifact, the way the render callback
/// does, and return the accounting fields a worker sends back for a complete verdict set.
async fn bind_qa(
    pool: &sqlx::PgPool,
    qa_job: &str,
    image_id: Uuid,
    page_id: Uuid,
    targets: &[Uuid],
) -> serde_json::Value {
    let revision: i32 = sqlx::query_scalar("SELECT scene_revision FROM pages WHERE id = $1")
        .bind(page_id)
        .fetch_one(pool)
        .await
        .expect("revision");
    sqlx::query(
        "INSERT INTO page_scene_snapshots \
         (page_id, revision, contract_version, source_sha256, logical_scene_sha256, scene_json) \
         VALUES ($1, $2, 'page-scene/v1', repeat('a', 64), lpad($2::text, 64, 'd'), '{}'::jsonb) \
         ON CONFLICT DO NOTHING",
    )
    .bind(page_id)
    .bind(revision)
    .execute(pool)
    .await
    .expect("snapshot");
    let digest: String = sqlx::query_scalar(
        "SELECT logical_scene_sha256 FROM page_scene_snapshots WHERE page_id=$1 AND revision=$2",
    )
    .bind(page_id)
    .bind(revision)
    .fetch_one(pool)
    .await
    .expect("digest");
    let png = "e".repeat(64);
    let artifact = serde_json::json!({
        "storagePath": format!("rendered/{image_id}/jobs/render-bound/attempts/1/{png}.png"),
        "sha256": png, "byteLength": 10, "contentType": "image/png",
    });
    sqlx::query("UPDATE jobs SET payload = $2 WHERE id = $1")
        .bind(qa_job)
        .bind(
            serde_json::json!({
                "renderArtifact": artifact, "pageRevision": revision, "logicalSceneSha256": digest,
            })
            .to_string(),
        )
        .execute(pool)
        .await
        .expect("bind QA job");
    serde_json::json!({
        "qaTargetIds": targets.iter().map(Uuid::to_string).collect::<Vec<_>>(),
        "qaResponseIntegrity": {"complete": true, "errors": []},
        "judgedArtifact": {
            "artifact": artifact, "pageRevision": revision, "logicalSceneSha256": digest,
        },
    })
}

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

#[tokio::test]
async fn callback_claim_does_not_consume_another_images_job() {
    let Some((pool, _redis, _state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, _page_id, current_image) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let other_image = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'other.png', 'originals/other.png', $2, 64, 64)",
    )
    .bind(other_image)
    .bind(format!("hash-other-{other_image}"))
    .execute(&pool)
    .await
    .expect("other image");
    let job_id = format!("redo-other-{other_image}");
    sqlx::query(
        "INSERT INTO jobs (id, type, status, image_id, attempt, max_attempts, lease_token, \
           started_at, created_at, updated_at) \
         VALUES ($1,'region-redo-tl','PROCESSING',$2,1,3,$1,now(),now(),now())",
    )
    .bind(&job_id)
    .bind(other_image)
    .execute(&pool)
    .await
    .expect("job");

    // Before R3 a mismatched image made the claim fail *open* — it returned "apply anyway", on
    // the reasoning that a lost race must never discard a genuine result. Under the attempt fence
    // that is the wrong default: a caller that cannot prove which attempt it is has no business
    // writing one's results, and the worker's own bounded retry is what recovers a genuine result.
    let identity = manga_backend::jobs::coordinator::CallbackIdentity {
        job_id: job_id.clone(),
        attempt: 1,
        input_generation: 0,
        lease_token: job_id.clone(),
    };
    let mut tx = pool.begin().await.expect("transaction");
    assert_eq!(
        manga_backend::jobs::coordinator::CALLBACK_IDENTITY
            .scope(
                identity.clone(),
                manga_backend::jobs::coordinator::claim_callback_tx(
                    &mut tx,
                    Some(&job_id),
                    current_image,
                    "region-redo-tl",
                ),
            )
            .await
            .expect("mismatched claim"),
        manga_backend::jobs::coordinator::ClaimOutcome::NotCurrent,
        "a callback naming another image's job must be refused, not applied"
    );
    tx.commit().await.expect("commit mismatch");
    let claimed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT callback_applied_at FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .expect("claim state");
    assert!(
        claimed.is_none(),
        "another image's job must remain unclaimed"
    );

    let mut tx = pool.begin().await.expect("transaction");
    assert_eq!(
        manga_backend::jobs::coordinator::CALLBACK_IDENTITY
            .scope(
                identity,
                manga_backend::jobs::coordinator::claim_callback_tx(
                    &mut tx,
                    Some(&job_id),
                    other_image,
                    "region-redo-tl",
                ),
            )
            .await
            .expect("matching claim"),
        manga_backend::jobs::coordinator::ClaimOutcome::Claimed
    );
    tx.commit().await.expect("commit claim");
    let claimed: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT callback_applied_at FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .expect("claim state");
    assert!(
        claimed.is_some(),
        "the owning image must still be able to claim its job"
    );

    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .expect("delete job");
    sqlx::query("DELETE FROM images WHERE id = $1")
        .bind(other_image)
        .execute(&pool)
        .await
        .expect("delete image");
    cleanup_series(&pool, series_id).await;
}

async fn insert_translation_version(
    pool: &sqlx::PgPool,
    page_id: Uuid,
    region_id: Uuid,
    z_order: i32,
    text: &str,
    element_visible: bool,
    predecessor: Option<Uuid>,
) -> (Uuid, Uuid) {
    let layer_id = Uuid::new_v4();
    let element_id = Uuid::new_v4();
    let metadata = match predecessor {
        Some(predecessor) => serde_json::json!({
            "layer_name": format!("redo {z_order}"),
            "overlay": true,
            "region_id": region_id.to_string(),
            "superseded_elements": [predecessor.to_string()],
        }),
        None => serde_json::json!({"layer_name": "Translation"}),
    };
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,'translation','en',TRUE,$2,$3,$4,now())",
    )
    .bind(layer_id)
    .bind(z_order)
    .bind(metadata)
    .bind(page_id)
    .execute(pool)
    .await
    .expect("translation layer");
    sqlx::query(
        "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) \
         VALUES ($1,$2,10,20,100,50,$3,$4,$5)",
    )
    .bind(element_id)
    .bind(text)
    .bind(element_visible)
    .bind(layer_id)
    .bind(region_id)
    .execute(pool)
    .await
    .expect("translation element");
    (layer_id, element_id)
}

#[tokio::test]
async fn full_translation_pass_restores_overlay_predecessors() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
         VALUES (uuid_generate_v4(),'原文','base','ja',10,20,100,50,$1) RETURNING id",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("region");
    let (base_layer, base_element) =
        insert_translation_version(&pool, page_id, region_id, 0, "base", false, None).await;
    let (first_overlay, first_overlay_element) = insert_translation_version(
        &pool,
        page_id,
        region_id,
        1,
        "redo A",
        false,
        Some(base_element),
    )
    .await;
    let (second_overlay, second_overlay_element) = insert_translation_version(
        &pool,
        page_id,
        region_id,
        2,
        "redo B",
        true,
        Some(first_overlay_element),
    )
    .await;

    let (tl_job, tl_identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            tl_identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&tl_job),
                image_id,
                &[serde_json::json!({
                    "regionId": region_id.to_string(),
                    "pageId": page_id.to_string(),
                    "translatedText": "fresh pass",
                    "translationFailed": false,
                })],
                None,
            ),
        )
        .await
        .expect("translation callback");

    let old_layer_visibility: Vec<(Uuid, Option<bool>)> =
        sqlx::query_as("SELECT id, visible FROM layers WHERE id = ANY($1) ORDER BY id")
            .bind([base_layer, first_overlay, second_overlay])
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        old_layer_visibility
            .iter()
            .all(|(_, visible)| *visible == Some(false))
    );
    let old_element_visibility: Vec<(Uuid, Option<bool>)> =
        sqlx::query_as("SELECT id, visible FROM layer_elements WHERE id = ANY($1) ORDER BY id")
            .bind([base_element, first_overlay_element, second_overlay_element])
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(old_element_visibility.contains(&(base_element, Some(true))));
    assert!(old_element_visibility.contains(&(first_overlay_element, Some(true))));
    assert!(old_element_visibility.contains(&(second_overlay_element, Some(true))));

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn qa_direct_fix_edits_only_the_rendered_overlay() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
         VALUES (uuid_generate_v4(),'原文','base','ja',10,20,100,50,$1) RETURNING id",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("region");
    let (_base_layer, base_element) =
        insert_translation_version(&pool, page_id, region_id, 0, "base", false, None).await;
    let (_first_layer, first_element) = insert_translation_version(
        &pool,
        page_id,
        region_id,
        1,
        "redo A",
        false,
        Some(base_element),
    )
    .await;
    let (_second_layer, second_element) = insert_translation_version(
        &pool,
        page_id,
        region_id,
        2,
        "redo B",
        true,
        Some(first_element),
    )
    .await;

    let result = serde_json::json!({
        "regionId": region_id.to_string(),
        "qaStatus": "direct_fix",
        "qaScore": 0.9,
        "directFix": {"correctedText": "normal QA fixed"},
    });
    let (qa_job, qa_identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let accounting = bind_qa(&pool, &qa_job, image_id, page_id, &[region_id]).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            qa_identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&qa_job),
                image_id,
                Some(page_id),
                std::slice::from_ref(&result),
                None,
                &accounting,
            ),
        )
        .await
        .expect("QA callback");

    let texts = |pool: sqlx::PgPool| async move {
        sqlx::query_as::<_, (Uuid, Option<String>)>(
            "SELECT id, text FROM layer_elements WHERE id = ANY($1) ORDER BY id",
        )
        .bind([base_element, first_element, second_element])
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let after_normal = texts(pool.clone()).await;
    assert!(after_normal.contains(&(base_element, Some("base".into()))));
    assert!(after_normal.contains(&(first_element, Some("redo A".into()))));
    assert!(after_normal.contains(&(second_element, Some("normal QA fixed".into()))));

    sqlx::query("UPDATE layer_elements SET text='redo B' WHERE id=$1")
        .bind(second_element)
        .execute(&pool)
        .await
        .unwrap();
    let hybrid_result = serde_json::json!({
        "regionId": region_id.to_string(),
        "qaStatus": "direct_fix",
        "qaScore": 0.9,
        "directFix": {"correctedText": "hybrid QA fixed"},
    });
    manga_backend::jobs::coordinator::prepare_hybrid_qa(
        &state,
        image_id,
        Some(page_id),
        &[hybrid_result],
    )
    .await
    .expect("hybrid QA prepare");
    let after_hybrid = texts(pool.clone()).await;
    assert!(after_hybrid.contains(&(base_element, Some("base".into()))));
    assert!(after_hybrid.contains(&(first_element, Some("redo A".into()))));
    assert!(after_hybrid.contains(&(second_element, Some("hybrid QA fixed".into()))));

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn qa_retry_budget_exhaustion_completes_without_retranslate() {
    let Some((pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    // Budget already spent: two retries on record.
    redis
        .set(&format!("page:qa:retries:{page_id}"), "2")
        .await
        .expect("seed retry counter");

    // A failed QA verdict WITHOUT manual intervention asks for a retry.
    let (qa_job, qa_identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let region = Uuid::new_v4();
    let accounting = bind_qa(&pool, &qa_job, image_id, page_id, &[region]).await;
    let result = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            qa_identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&qa_job),
                image_id,
                Some(page_id),
                &[serde_json::json!({
                    "regionId": region.to_string(),
                    "qaStatus": "failed",
                    "qaScore": 0.2,
                })],
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback handled");

    assert_eq!(
        result, "COMPLETED_WITH_FAILURES",
        "exhausted budget finishes the pipeline without reporting a pass"
    );

    // No retranslation job was enqueued for this image.
    let translations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE image_id=$1 AND type='translation'")
            .bind(image_id)
            .fetch_one(&pool)
            .await
            .unwrap_or(0);
    assert_eq!(translations, 0, "budget exhausted -> no translation retry");

    // Counter cleared with the pipeline.
    let counter = redis
        .get(&format!("page:qa:retries:{page_id}"))
        .await
        .unwrap();
    assert!(counter.is_none(), "retry counter reset after completion");

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn qa_retry_within_budget_retranslates() {
    let Some((pool, redis, state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    // Fresh budget (no key): a plain failure must RETRY via translation.
    let (qa_job, qa_identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let region = Uuid::new_v4();
    let accounting = bind_qa(&pool, &qa_job, image_id, page_id, &[region]).await;
    let result = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            qa_identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&qa_job),
                image_id,
                Some(page_id),
                &[serde_json::json!({
                    "regionId": region.to_string(),
                    "qaStatus": "failed",
                    "qaScore": 0.3,
                })],
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback handled");
    assert_eq!(result, "RETRIED");

    let translations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE image_id=$1 AND type='translation'")
            .bind(image_id)
            .fetch_one(&pool)
            .await
            .unwrap_or(0);
    assert_eq!(
        translations, 1,
        "in-budget failure triggers one translation job"
    );
    let counter: String = redis
        .get(&format!("page:qa:retries:{page_id}"))
        .await
        .unwrap()
        .expect("counter incremented");
    assert_eq!(counter, "1", "retry recorded");

    cleanup_series(&pool, series_id).await;
}

/// A fit-only failure (the worker's `escalation.fitOnly`) is left for a person: re-translating the
/// page lands new text in the same box. A failure with any other cause on the same page still
/// retries (2026-12-15).
#[tokio::test]
async fn a_fit_only_failure_is_left_for_review_without_retranslating() {
    let Some((pool, redis, state)) = app().await else {
        return;
    };
    for (with_other_failure, expected) in [(false, "COMPLETED_WITH_FAILURES"), (true, "RETRIED")] {
        let (series_id, _chapter_id, page_id, image_id) =
            seed_pipeline(&pool, Some("ja"), Some("en")).await;
        let (qa_job, qa_identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
        let fit = Uuid::new_v4();
        let other = Uuid::new_v4();
        let judged: Vec<Uuid> = if with_other_failure {
            vec![fit, other]
        } else {
            vec![fit]
        };
        let accounting = bind_qa(&pool, &qa_job, image_id, page_id, &judged).await;
        let mut verdicts = vec![serde_json::json!({
            "regionId": fit.to_string(),
            "qaStatus": "failed",
            "qaScore": 0.4,
            "qaFeedback": "Too big for the balloon.",
            "escalation": {"fitOnly": true, "needsReOcr": false, "ocrBad": false, "orderBad": false},
        })];
        if with_other_failure {
            verdicts.push(serde_json::json!({
                "regionId": other.to_string(),
                "qaStatus": "failed",
                "qaScore": 0.2,
                "escalation": {"fitOnly": false},
            }));
        }
        let result = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
            .scope(
                qa_identity,
                manga_backend::jobs::coordinator::handle_qa_callback(
                    &state,
                    Some(&qa_job),
                    image_id,
                    Some(page_id),
                    &verdicts,
                    None,
                    &accounting,
                ),
            )
            .await
            .expect("qa callback handled");
        assert_eq!(result, expected, "other failure: {with_other_failure}");

        let translations: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jobs WHERE image_id=$1 AND type='translation'",
        )
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .unwrap_or(0);
        assert_eq!(
            translations,
            i64::from(with_other_failure),
            "only a failure a re-translation can fix retries"
        );
        // Take the retry's payload back off the shared queue: its row is deleted below, and a
        // later suite popping it would find no job behind it.
        let mut put_back = Vec::new();
        while let Some(raw) = redis.pop_from_queue("queue:translation").await.unwrap() {
            if !raw.contains(&page_id.to_string()) {
                put_back.push(raw);
            }
        }
        for raw in put_back {
            redis
                .push_to_queue("queue:translation", &raw)
                .await
                .unwrap();
        }
        let _ = redis.delete(&format!("page:qa:retries:{page_id}")).await;
        cleanup_series(&pool, series_id).await;
    }
}

#[tokio::test]
async fn hybrid_prepare_visibility_sweep() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    async fn insert_layer(
        pool: &sqlx::PgPool,
        z: i32,
        ltype: &str,
        visible: bool,
        page_id: Uuid,
    ) -> Uuid {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO layers (id, created_at, type, visible, z_order, page_id) \
             VALUES (uuid_generate_v4(), now(), $1, $2, $3, $4) RETURNING id",
        )
        .bind(ltype)
        .bind(visible)
        .bind(z)
        .bind(page_id)
        .fetch_one(pool)
        .await
        .expect("layer insert")
    }
    // Older translation (visible), newest translation (visible), OCR (visible), SFX (hidden).
    let old_tl = insert_layer(&pool, 1, "translation", true, page_id).await;
    let new_tl = insert_layer(&pool, 2, "translation", true, page_id).await;
    let ocr_layer = insert_layer(&pool, 1, "ocr", true, page_id).await;
    let sfx = insert_layer(&pool, 1, "sfx", false, page_id).await;

    // One region so reject_sfx has something to act on.
    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, page_id) \
         VALUES (uuid_generate_v4(), 0, 0, 10, 10, 'ja', 'hey', $1) RETURNING id",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("region");
    sqlx::query(
        "INSERT INTO layer_elements (id, text, size, font, font_style, font_weight, x, y, auto_size, word_wrap, overflow, visible, is_manually_edited, box_shape, max_width, max_height, rotation, layer_id, region_id) \
         VALUES (uuid_generate_v4(), '', 16.0, 'f', 'normal', 'normal', 0.0, 0.0, FALSE, FALSE, FALSE, TRUE, FALSE, 'rectangular', 10, 10, 0.0, $1, $2)",
    )
    .bind(new_tl)
    .bind(region_id)
    .execute(&pool)
    .await
    .expect("element in new tl");

    manga_backend::jobs::coordinator::prepare_hybrid_qa(&state, image_id, Some(page_id), &[])
        .await
        .expect("hybrid prepare runs");

    let visibility = |id: Uuid| {
        sqlx::query_scalar::<_, bool>("SELECT COALESCE(visible, TRUE) FROM layers WHERE id=$1")
            .bind(id)
            .fetch_one(&pool)
    };
    // Newest translation stays visible; older ones become history.
    assert!(
        visibility(new_tl).await.unwrap(),
        "newest translation visible"
    );
    assert!(
        !visibility(old_tl).await.unwrap(),
        "older translation hidden"
    );
    assert!(!visibility(ocr_layer).await.unwrap(), "ocr layer hidden");
    assert!(visibility(sfx).await.unwrap(), "sfx forced visible");

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn reader_mode_short_circuits_after_layout() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    // Reader mode == source language equals target language.
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("en"), Some("en")).await;

    let (layout_job, layout_identity) =
        seed_stage_job(&pool, "layout", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            layout_identity,
            manga_backend::jobs::coordinator::handle_layout_callback(
                &state,
                Some(&layout_job),
                image_id,
                Some(page_id),
                &serde_json::json!({ "panels": [] }),
            ),
        )
        .await
        .expect("layout callback handled");

    let downstream: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM jobs WHERE image_id=$1 AND type IN ('translation','render','qa')",
    )
    .bind(image_id)
    .fetch_one(&pool)
    .await
    .unwrap_or(0);
    assert_eq!(
        downstream, 0,
        "reader mode must not enqueue translation/render/qa"
    );

    cleanup_series(&pool, series_id).await;
}

/// A region the worker gave up on must not produce a visible element.
///
/// The worker reports it as translationFailed:true with a null translatedText, having already
/// tried the batch, a retry pass and a per-region fallback. The coordinator read that flag onto
/// ocr_regions but created the layer element with a hardcoded visible=TRUE, so the element kept
/// the region's mask_polygon and no text: it erased the artwork and drew nothing back. That is
/// the "empty bubble" — measured on 40 of 123 corpus pages.
#[tokio::test]
async fn failed_translation_does_not_create_a_visible_masking_element() {
    let Some((pool, _redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL / REDIS not set");
        return;
    };
    let (series_id, _chapter_id, page_id, image_id) = seed_pipeline(&pool, None, Some("en")).await;

    async fn region(pool: &sqlx::PgPool, page_id: Uuid, text: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, \
             mask_polygon, region_type, page_id) \
             VALUES (uuid_generate_v4(), 10, 10, 80, 40, 'ja', $1, '[[10,10],[90,10],[90,50],[10,50]]', 'speech', $2) \
             RETURNING id",
        )
        .bind(text)
        .bind(page_id)
        .fetch_one(pool)
        .await
        .expect("region")
    }
    let ok_region = region(&pool, page_id, "こんにちは").await;
    let failed_region = region(&pool, page_id, "かきくけこ").await;

    let translations = vec![
        serde_json::json!({
            "regionId": ok_region.to_string(),
            "pageId": page_id.to_string(),
            "translatedText": "Hello",
            "translationFailed": false,
        }),
        serde_json::json!({
            "regionId": failed_region.to_string(),
            "pageId": page_id.to_string(),
            "translatedText": null,
            "translationFailed": true,
        }),
    ];

    let (tl_job, tl_identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            tl_identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&tl_job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("translation callback");

    // mask_polygon is JSONB, so it decodes as Value rather than String.
    async fn element(
        pool: &sqlx::PgPool,
        region_id: Uuid,
    ) -> (bool, Option<String>, Option<serde_json::Value>) {
        sqlx::query_as::<_, (bool, Option<String>, Option<serde_json::Value>)>(
            "SELECT e.visible, e.text, e.mask_polygon FROM layer_elements e \
             JOIN layers l ON l.id = e.layer_id \
             WHERE e.region_id = $1 AND l.type = 'translation' LIMIT 1",
        )
        .bind(region_id)
        .fetch_one(pool)
        .await
        .expect("element")
    }

    let (ok_visible, ok_text, _) = element(&pool, ok_region).await;
    assert!(ok_visible, "a translated region stays visible");
    assert_eq!(ok_text.as_deref(), Some("Hello"));

    let (failed_visible, failed_text, failed_mask) = element(&pool, failed_region).await;
    assert!(
        !failed_visible,
        "a region the worker gave up on must be hidden, or its mask erases the artwork \
         and puts nothing back"
    );
    assert!(failed_text.is_none() || failed_text.as_deref() == Some(""));
    assert!(
        failed_mask.is_some(),
        "the element still carries the mask — visibility is the only thing keeping it off the page"
    );

    cleanup_series(&pool, series_id).await;
}

/// OQ-02 / OQ-01: a verdict set is only applied when it covers exactly what the page displays
/// and judges the page's current scene. Missing, duplicate and unsubmitted-region sets are
/// incomplete; a verdict about an older revision is stale. Neither edits the page or passes it.
#[tokio::test]
async fn qa_rejects_incomplete_and_stale_verdicts() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let mut regions = Vec::new();
    for (z, text) in [(0, "first"), (1, "second")] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src',$2,'ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(text)
        .fetch_one(&pool)
        .await
        .expect("region");
        insert_translation_version(&pool, page_id, region, z, text, true, None).await;
        regions.push(region);
    }
    let (r1, r2) = (regions[0], regions[1]);
    let verdict = |id: Uuid, status: &str| {
        serde_json::json!({"regionId": id.to_string(), "qaStatus": status, "qaScore": 0.9,
                           "directFix": {"correctedText": "changed"}})
    };
    let run = |targets: Vec<Uuid>, results: Vec<serde_json::Value>, advance: bool| {
        let pool = pool.clone();
        let state = state.clone();
        async move {
            let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
            let accounting = bind_qa(&pool, &job, image_id, page_id, &targets).await;
            if advance {
                sqlx::query("UPDATE pages SET scene_revision = scene_revision + 1 WHERE id = $1")
                    .bind(page_id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            manga_backend::jobs::coordinator::CALLBACK_IDENTITY
                .scope(
                    identity,
                    manga_backend::jobs::coordinator::handle_qa_callback(
                        &state,
                        Some(&job),
                        image_id,
                        Some(page_id),
                        &results,
                        None,
                        &accounting,
                    ),
                )
                .await
                .expect("qa callback")
        }
    };
    let untouched = |pool: sqlx::PgPool| async move {
        let statuses: Vec<Option<String>> =
            sqlx::query_scalar("SELECT qa_status FROM ocr_regions WHERE page_id=$1")
                .bind(page_id)
                .fetch_all(&pool)
                .await
                .unwrap();
        let changed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM layer_elements e JOIN layers l ON l.id=e.layer_id \
             WHERE l.page_id=$1 AND e.text='changed'",
        )
        .bind(page_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        statuses.iter().all(Option::is_none) && changed == 0
    };

    // Truncated: one of two submitted regions has no verdict.
    let outcome = run(vec![r1, r2], vec![verdict(r1, "direct_fix")], false).await;
    assert_eq!(outcome, "QA_INCOMPLETE");
    assert!(
        untouched(pool.clone()).await,
        "a partial set applies nothing"
    );
    let qa_status: Option<String> = sqlx::query_scalar(
        "SELECT metadata_json->'qa'->>'status' FROM layers WHERE page_id=$1 \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(qa_status.as_deref(), Some("incomplete"));

    // A displayed region was never submitted to QA.
    let outcome = run(vec![r1], vec![verdict(r1, "passed")], false).await;
    assert_eq!(outcome, "QA_INCOMPLETE");

    // Duplicate verdicts for one region.
    let outcome = run(
        vec![r1, r2],
        vec![
            verdict(r1, "passed"),
            verdict(r1, "direct_fix"),
            verdict(r2, "passed"),
        ],
        false,
    )
    .await;
    assert_eq!(outcome, "QA_INCOMPLETE");
    assert!(untouched(pool.clone()).await);

    // Complete, but about a revision the page has moved past.
    let outcome = run(
        vec![r1, r2],
        vec![verdict(r1, "direct_fix"), verdict(r2, "passed")],
        true,
    )
    .await;
    assert_eq!(outcome, "STALE");
    assert!(
        untouched(pool.clone()).await,
        "a stale verdict cannot edit a newer scene"
    );

    // Complete and current: applied.
    let outcome = run(
        vec![r1, r2],
        vec![verdict(r1, "passed"), verdict(r2, "passed")],
        false,
    )
    .await;
    assert_eq!(outcome, "COMPLETED");

    cleanup_series(&pool, series_id).await;
}

#[tokio::test]
async fn cleanup_review_prevents_a_subset_qa_pass() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let uncertain = Uuid::new_v4();
    sqlx::query("INSERT INTO ocr_regions (id, page_id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, qa_status) VALUES ($1,$2,'uncertain','ja',0,0,20,20,'cleanup_review')")
        .bind(uncertain).bind(page_id).execute(&pool).await.unwrap();
    let target = Uuid::new_v4();
    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let accounting = bind_qa(&pool, &job, image_id, page_id, &[target]).await;
    let result = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &[serde_json::json!({"regionId":target,"qaStatus":"passed","qaScore":1.0})],
                None,
                &accounting,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        result, "MANUAL_REVIEW",
        "clean translated subset cannot hide uncertain source regions"
    );
    let status: Option<String> =
        sqlx::query_scalar("SELECT qa_status FROM ocr_regions WHERE id=$1")
            .bind(uncertain)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.as_deref(), Some("cleanup_review"));
    cleanup_series(&pool, series_id).await;
}

async fn insert_region(
    pool: &sqlx::PgPool,
    page_id: Uuid,
    order: i32,
    qa_status: Option<&str>,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, bbox_x, bbox_y, bbox_w, bbox_h, detected_language, text, \
         mask_polygon, region_type, page_id, bubble_reading_order, qa_status) \
         VALUES (uuid_generate_v4(), 10, 10, 20, 20, 'ja', 'テキスト', '[[10,10],[30,10],[30,30],[10,30]]', \
                 'speech', $1, $2, $3) RETURNING id",
    )
    .bind(page_id)
    .bind(order)
    .bind(qa_status)
    .fetch_one(pool)
    .await
    .expect("region")
}

async fn translation_element(
    pool: &sqlx::PgPool,
    region_id: Uuid,
) -> (bool, Option<String>, Option<serde_json::Value>) {
    sqlx::query_as(
        "SELECT COALESCE(e.visible, FALSE), e.text, e.mask_polygon FROM layer_elements e \
         JOIN layers l ON l.id = e.layer_id \
         WHERE e.region_id = $1 AND l.type = 'translation' ORDER BY l.z_order DESC LIMIT 1",
    )
    .bind(region_id)
    .fetch_one(pool)
    .await
    .expect("translation element")
}

/// Uncertain regions (cleanup found no glyphs) are translated but start hidden with no mask, and
/// every OCR region gets a Translation row -- the worker's untranslated ones as hidden rows.
#[tokio::test]
async fn translation_keeps_one_row_per_region_and_hides_uncertain_ones() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let normal = insert_region(&pool, page_id, 1, None).await;
    let uncertain = insert_region(&pool, page_id, 2, Some("cleanup_review")).await;
    let rejected = insert_region(&pool, page_id, 3, Some("rejected")).await;

    let translations = vec![
        serde_json::json!({"regionId": normal, "pageId": page_id, "translatedText": "Hello"}),
        serde_json::json!({"regionId": uncertain, "pageId": page_id, "translatedText": "Sign"}),
    ];
    let (job, identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("translation callback");

    let (visible, text, mask) = translation_element(&pool, normal).await;
    assert!(visible && text.as_deref() == Some("Hello") && mask.is_some());
    let (visible, text, mask) = translation_element(&pool, uncertain).await;
    assert!(!visible, "uncertain text waits for QA");
    assert_eq!(text.as_deref(), Some("Sign"));
    assert!(
        mask.is_none(),
        "no plate may be painted where cleanup found no glyphs"
    );
    let (visible, text, _) = translation_element(&pool, rejected).await;
    assert!(
        !visible && text.is_none(),
        "an untranslated region still has its row"
    );

    cleanup_series(&pool, series_id).await;
}

async fn seed_uncertain_page(pool: &sqlx::PgPool) -> (Uuid, Uuid, Uuid, Uuid, Uuid) {
    let (series_id, _, page_id, image_id) = seed_pipeline(pool, Some("ja"), Some("en")).await;
    let shown = insert_region(pool, page_id, 1, None).await;
    let uncertain = insert_region(pool, page_id, 2, Some("cleanup_review")).await;
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1, 'translation', 'en', TRUE, 2, '{}'::jsonb, $2, now())",
    )
    .bind(layer_id)
    .bind(page_id)
    .execute(pool)
    .await
    .expect("layer");
    for (region, visible, text) in [(shown, true, "Hello"), (uncertain, false, "Sign")] {
        sqlx::query(
            "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, word_wrap, layer_id, region_id) \
             VALUES (uuid_generate_v4(), $1, 10, 10, 20, 20, $2, TRUE, $3, $4)",
        )
        .bind(text)
        .bind(visible)
        .bind(layer_id)
        .bind(region)
        .execute(pool)
        .await
        .expect("element");
    }
    (series_id, page_id, image_id, shown, uncertain)
}

async fn qa_with_checks(
    pool: &sqlx::PgPool,
    state: &manga_backend::state::AppState,
    image_id: Uuid,
    page_id: Uuid,
    shown: Uuid,
    checks: serde_json::Value,
) -> &'static str {
    let (job, identity) = seed_stage_job(pool, "qa", image_id, Some(page_id)).await;
    let mut accounting = bind_qa(pool, &job, image_id, page_id, &[shown]).await;
    accounting["uncertainChecks"] = checks;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                state,
                Some(&job),
                image_id,
                Some(page_id),
                &[serde_json::json!({"regionId": shown, "qaStatus": "passed", "qaScore": 1.0})],
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback")
}

/// QA calls the uncertain region a sign: it is rejected and stops holding the page for review.
#[tokio::test]
async fn qa_rejects_uncertain_background_text_without_asking_the_user() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, page_id, image_id, shown, uncertain) = seed_uncertain_page(&pool).await;
    let checks =
        serde_json::json!([{"regionId": uncertain, "kind": "sfx", "reason": "a drawn slurp"}]);
    let outcome = qa_with_checks(&pool, &state, image_id, page_id, shown, checks).await;

    assert_ne!(outcome, "MANUAL_REVIEW");
    let (status, feedback): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT qa_status, qa_feedback FROM ocr_regions WHERE id = $1")
            .bind(uncertain)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.as_deref(), Some("rejected"));
    assert!(feedback.unwrap_or_default().contains("sound effect"));
    assert!(!translation_element(&pool, uncertain).await.0);
    cleanup_series(&pool, series_id).await;
}

/// QA calls it dialogue: the translation is drawn over the source (no plate) and stays flagged.
#[tokio::test]
async fn qa_shows_uncertain_dialogue_over_the_source_and_keeps_the_flag() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, page_id, image_id, shown, uncertain) = seed_uncertain_page(&pool).await;
    let checks = serde_json::json!([{"regionId": uncertain, "kind": "dialogue", "reason": "speech in a balloon."}]);
    let outcome = qa_with_checks(&pool, &state, image_id, page_id, shown, checks).await;

    assert_eq!(outcome, "MANUAL_REVIEW");
    let status: Option<String> =
        sqlx::query_scalar("SELECT qa_status FROM ocr_regions WHERE id = $1")
            .bind(uncertain)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(status.as_deref(), Some("cleanup_review"));
    let (visible, _, mask) = translation_element(&pool, uncertain).await;
    assert!(visible, "QA-confirmed dialogue is drawn");
    assert!(mask.is_none());
    cleanup_series(&pool, series_id).await;
}

/// The Reader's Reject lifts a manual_review that only the rejected region was holding.
#[tokio::test]
async fn rejecting_the_last_flagged_region_lifts_manual_review() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, page_id, image_id, shown, uncertain) = seed_uncertain_page(&pool).await;
    let outcome = qa_with_checks(
        &pool,
        &state,
        image_id,
        page_id,
        shown,
        serde_json::json!([]),
    )
    .await;
    assert_eq!(
        outcome, "MANUAL_REVIEW",
        "an unanswered uncertain region still needs review"
    );

    sqlx::query("UPDATE ocr_regions SET qa_status = 'rejected' WHERE id = $1")
        .bind(uncertain)
        .execute(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    manga_backend::jobs::coordinator::refresh_review_summary(&mut tx, page_id)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let qa: serde_json::Value = sqlx::query_scalar(
        "SELECT metadata_json->'qa' FROM layers WHERE page_id = $1 AND type = 'translation'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(qa["status"], "passed");
    assert_eq!(qa["cleanup_review"], 0);
    assert_eq!(qa["failed_regions"], serde_json::json!([]));
    cleanup_series(&pool, series_id).await;
}

/// A fresh OCR pass replaces the page's regions (R1: re-runs must not double what translation is
/// charged for) but keeps every earlier layer as hidden history with its text intact. Only the
/// link to the superseded regions is cut.
#[tokio::test]
async fn ocr_redo_replaces_regions_but_keeps_earlier_layers() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, page_id, image_id, _, _) = seed_uncertain_page(&pool).await;
    let (job, identity) = seed_stage_job(&pool, "ocr", image_id, Some(page_id)).await;
    let dto = serde_json::json!({
        "jobId": job,
        "imageId": image_id.to_string(),
        "pageId": page_id.to_string(),
        "regions": [{"text": "新しい", "detectedLanguage": "ja", "confidence": 0.9,
                     "x": 5, "y": 5, "width": 30, "height": 20, "bubbleReadingOrder": 1}],
    });
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_ocr_callback(&state, &dto),
        )
        .await
        .expect("ocr callback");

    let regions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ocr_regions WHERE page_id = $1")
        .bind(page_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(regions, 1, "the new pass replaces the old regions");

    let kept: Vec<(bool, Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT l.visible, e.text, e.region_id FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE l.page_id = $1 AND l.type = 'translation' ORDER BY e.text",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        kept.iter().map(|(_, t, _)| t.clone()).collect::<Vec<_>>(),
        vec![Some("Hello".to_string()), Some("Sign".to_string())],
        "the earlier translation layer survives with its text"
    );
    assert!(
        kept.iter()
            .all(|(visible, _, region)| !visible && region.is_none()),
        "it is hidden and no longer points at a deleted region"
    );
    // OCR layers are created hidden (2026-09-28): the editor would otherwise paint the Japanese
    // over the cleaned page. The editor finds the current pass by z-order, not visibility.
    let ocr_layers: Vec<bool> = sqlx::query_scalar(
        "SELECT visible FROM layers WHERE page_id = $1 AND type = 'ocr' ORDER BY z_order",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert!(
        !ocr_layers.is_empty() && ocr_layers.iter().all(|visible| !visible),
        "the new OCR pass is created hidden, like every OCR layer: {ocr_layers:?}"
    );

    cleanup_series(&pool, series_id).await;
}

/// E2 (#180): a region the worker turned keeps its box along the text, and both its OCR text and
/// its translation start there at its angle. A level region beside it is untouched.
#[tokio::test]
async fn a_turned_region_sets_its_text_at_its_angle() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let (job, identity) = seed_stage_job(&pool, "ocr", image_id, Some(page_id)).await;
    // The level box around 300x40 text at 12° is about 302x101; free text echoes it as its bubble.
    let level_box = |x: i32, y: i32| {
        serde_json::json!({"x": x, "y": y, "width": 302, "height": 101,
            "bubbleX": x, "bubbleY": y, "bubbleWidth": 302, "bubbleHeight": 101,
            "safeTextX": x, "safeTextY": y, "safeTextW": 302, "safeTextH": 101})
    };
    let mut turned = level_box(95, 175);
    for (key, value) in [
        ("text", serde_json::json!("斜め")),
        ("detectedLanguage", serde_json::json!("ja")),
        ("confidence", serde_json::json!(0.9)),
        ("bubbleReadingOrder", serde_json::json!(1)),
        ("rotation", serde_json::json!(12.0)),
        ("textAreaX", serde_json::json!(100.0)),
        ("textAreaY", serde_json::json!(200.0)),
        ("textAreaW", serde_json::json!(300.0)),
        ("textAreaH", serde_json::json!(40.0)),
    ] {
        turned[key] = value;
    }
    let mut level = level_box(800, 175);
    level["text"] = serde_json::json!("水平");
    level["detectedLanguage"] = serde_json::json!("ja");
    level["bubbleReadingOrder"] = serde_json::json!(2);
    level["rotation"] = serde_json::json!(0.0);
    let dto = serde_json::json!({
        "jobId": job, "imageId": image_id.to_string(), "pageId": page_id.to_string(),
        "regions": [turned, level],
    });
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_ocr_callback(&state, &dto),
        )
        .await
        .expect("ocr callback");

    let regions: Vec<(Uuid, String, Option<f64>, Option<f64>)> = sqlx::query_as(
        "SELECT id, text, rotation, text_area_w FROM ocr_regions WHERE page_id = $1 ORDER BY bubble_reading_order",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(regions.len(), 2);
    assert_eq!((regions[0].2, regions[0].3), (Some(12.0), Some(300.0)));
    assert_eq!((regions[1].2, regions[1].3), (Some(0.0), None));

    let element = |layer: &'static str, region: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (f64, f64, Option<i32>, Option<i32>, Option<f64>)>(
                "SELECT e.x, e.y, e.max_width, e.max_height, e.rotation FROM layer_elements e \
                 JOIN layers l ON l.id = e.layer_id WHERE e.region_id = $1 AND l.type = $2 \
                 ORDER BY l.z_order DESC LIMIT 1",
            )
            .bind(region)
            .bind(layer)
            .fetch_one(&pool)
            .await
            .expect("element")
        }
    };
    assert_eq!(
        element("ocr", regions[0].0).await,
        (100.0, 200.0, Some(300), Some(40), Some(12.0)),
        "the source text sits along its text"
    );

    let translations = vec![
        serde_json::json!({"regionId": regions[0].0, "pageId": page_id, "translatedText": "Slanted"}),
        serde_json::json!({"regionId": regions[1].0, "pageId": page_id, "translatedText": "Level"}),
    ];
    let (job, identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("translation callback");
    assert_eq!(
        element("translation", regions[0].0).await,
        (90.0, 190.0, Some(320), Some(60), Some(12.0)),
        "the translation starts on the padded box along the text, at its angle"
    );
    let (.., level_rotation) = element("translation", regions[1].0).await;
    assert_eq!(level_rotation, Some(0.0));

    cleanup_series(&pool, series_id).await;
}

/// A balloon box the detector glued over two balloons (Free ch 2 p27, owner 2026-10-11): the
/// region's translation is laid out in its own balloon, cut from the glued box, not across both
/// balloons into the other region's text. The other balloon keeps its own box.
#[tokio::test]
async fn a_glued_balloon_box_is_cut_down_to_the_regions_own_balloon() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let (job, identity) = seed_stage_job(&pool, "ocr", image_id, Some(page_id)).await;
    let in_balloon = |order: i32, text: &str, bubble: [i32; 4], bbox: [i32; 4]| {
        serde_json::json!({"text": text, "detectedLanguage": "ja", "confidence": 0.9,
            "bubbleReadingOrder": order,
            "x": bbox[0], "y": bbox[1], "width": bbox[2], "height": bbox[3],
            "bubbleX": bubble[0], "bubbleY": bubble[1], "bubbleWidth": bubble[2], "bubbleHeight": bubble[3]})
    };
    let dto = serde_json::json!({
        "jobId": job, "imageId": image_id.to_string(), "pageId": page_id.to_string(),
        "regions": [
            in_balloon(1, "上", [944, 104, 307, 491], [1015, 154, 148, 395]),
            in_balloon(2, "下", [944, 91, 334, 1086], [1025, 686, 186, 358]),
        ],
    });
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_ocr_callback(&state, &dto),
        )
        .await
        .expect("ocr callback");
    let regions: Vec<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM ocr_regions WHERE page_id = $1 ORDER BY bubble_reading_order",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(regions.len(), 2);

    let translations = vec![
        serde_json::json!({"regionId": regions[0].0, "pageId": page_id, "translatedText": "Upper"}),
        serde_json::json!({"regionId": regions[1].0, "pageId": page_id, "translatedText": "Lower"}),
    ];
    let (job, identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("translation callback");
    let element = |region: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (f64, f64, Option<i32>, Option<i32>, Option<String>)>(
                "SELECT e.x, e.y, e.max_width, e.max_height, e.box_shape FROM layer_elements e \
                 JOIN layers l ON l.id = e.layer_id WHERE e.region_id = $1 AND l.type = 'translation'",
            )
            .bind(region)
            .fetch_one(&pool)
            .await
            .expect("element")
        }
    };
    assert_eq!(
        element(regions[0].0).await,
        (
            954.0,
            114.0,
            Some(287),
            Some(471),
            Some("elliptical".into())
        ),
        "the upper balloon keeps its own box"
    );
    assert_eq!(
        element(regions[1].0).await,
        (
            968.0,
            628.0,
            Some(300),
            Some(475),
            Some("elliptical".into())
        ),
        "the lower region is laid out in its own balloon, clear of the upper balloon"
    );

    cleanup_series(&pool, series_id).await;
}

/// A model that will not translate a page must not be able to erase it.
///
/// The page-translation callback wrote `SET translated_text=$2` unconditionally, and the worker
/// sends null for a region it could not translate, so one refused re-translation blanked a good
/// translation. Nothing had to ask for that re-translation either: a QA verdict of `failed` sets
/// needs_retry, which re-runs page translation, so a QA model that overstepped on a correct line
/// was enough to lose it. A refusal is a property of the attempt, not of the region.
#[tokio::test]
async fn a_failed_translation_keeps_the_text_the_page_already_had() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let region_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ocr_regions (id, text, translated_text, translation_score, detected_language, \
         bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
         VALUES (uuid_generate_v4(),'src','a good translation',0.9,'ja',10,20,100,50,$1) RETURNING id",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .expect("region");
    let (_layer, element_id) = insert_translation_version(
        &pool,
        page_id,
        region_id,
        0,
        "a good translation",
        true,
        None,
    )
    .await;

    let (tl_job, tl_identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            tl_identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&tl_job),
                image_id,
                &[serde_json::json!({
                    "regionId": region_id.to_string(),
                    "pageId": page_id.to_string(),
                    "translatedText": serde_json::Value::Null,
                    "translationFailed": true,
                })],
                None,
            ),
        )
        .await
        .expect("translation callback");

    let (text, failed, score): (Option<String>, Option<bool>, Option<f64>) = sqlx::query_as(
        "SELECT translated_text, translation_failed, translation_score FROM ocr_regions WHERE id = $1",
    )
    .bind(region_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        text.as_deref(),
        Some("a good translation"),
        "a refused attempt must not null the translation the page already had"
    );
    assert_eq!(
        score,
        Some(0.9),
        "nor replace its score with the failed attempt's"
    );
    assert_ne!(
        failed,
        Some(true),
        "and it must not mark a region that still carries a good translation as failed — that \
         hides it and sends the scene to review over a model's mood"
    );

    let (element_text, visible): (Option<String>, Option<bool>) =
        sqlx::query_as("SELECT text, visible FROM layer_elements WHERE id = $1")
            .bind(element_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        element_text.as_deref(),
        Some("a good translation"),
        "the old element keeps its text too"
    );
    assert_eq!(visible, Some(true), "and its own visibility");

    // And it is what the page shows. A callback where no region produced anything makes no new
    // layer (it stops at "No translatable text"), so the old one stays on screen; the mixed case,
    // where a new layer is drawn, is
    // `a_refused_region_keeps_its_hand_edited_line_when_the_rest_of_the_page_retranslates`.
    let (shown_text, shown_visible) = shown_element(&pool, region_id).await;
    assert_eq!(
        shown_text.as_deref(),
        Some("a good translation"),
        "the layer on screen carries the kept translation"
    );
    assert_eq!(shown_visible, Some(true), "and draws it");

    cleanup_series(&pool, series_id).await;
}

/// The element the page shows for a region: the one on the newest visible translation layer.
async fn shown_element(pool: &sqlx::PgPool, region_id: Uuid) -> (Option<String>, Option<bool>) {
    sqlx::query_as(
        "SELECT le.text, le.visible FROM layer_elements le JOIN layers l ON l.id = le.layer_id \
         WHERE le.region_id = $1 AND l.type = 'translation' AND l.visible \
         ORDER BY l.z_order DESC LIMIT 1",
    )
    .bind(region_id)
    .fetch_one(pool)
    .await
    .expect("an element on a visible translation layer")
}

/// A re-translation where one region translates and another is refused keeps the refused one
/// exactly as it was drawn: a hand edit included, which lives only on the element.
#[tokio::test]
async fn a_refused_region_keeps_its_hand_edited_line_when_the_rest_of_the_page_retranslates() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let mut regions = Vec::new();
    for (y, text) in [(20, "first model line"), (200, "second model line")] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src',$2,'ja',10,$3,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(text)
        .bind(y)
        .fetch_one(&pool)
        .await
        .expect("region");
        regions.push(region);
    }
    let (layer, _first_element) = insert_translation_version(
        &pool,
        page_id,
        regions[0],
        0,
        "first model line",
        true,
        None,
    )
    .await;
    // The second line was corrected by hand in the editor: new text and font, on the element only.
    sqlx::query(
        "INSERT INTO layer_elements (id, text, font, x, y, max_width, max_height, visible, \
         is_manually_edited, layer_id, region_id) \
         VALUES (uuid_generate_v4(),'second line, hand-edited','Hand Font',10,200,100,50,TRUE,TRUE,$1,$2)",
    )
    .bind(layer)
    .bind(regions[1])
    .execute(&pool)
    .await
    .expect("hand-edited element");

    let (tl_job, tl_identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            tl_identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&tl_job),
                image_id,
                &[
                    serde_json::json!({
                        "regionId": regions[0].to_string(),
                        "pageId": page_id.to_string(),
                        "translatedText": "first line, retranslated",
                    }),
                    serde_json::json!({
                        "regionId": regions[1].to_string(),
                        "pageId": page_id.to_string(),
                        "translatedText": serde_json::Value::Null,
                        "translationFailed": true,
                    }),
                ],
                None,
            ),
        )
        .await
        .expect("translation callback");

    let old_visible: Option<bool> = sqlx::query_scalar("SELECT visible FROM layers WHERE id = $1")
        .bind(layer)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(old_visible, Some(false), "the old layer is stood down");

    let (first_text, first_visible) = shown_element(&pool, regions[0]).await;
    assert_eq!(first_text.as_deref(), Some("first line, retranslated"));
    assert_eq!(first_visible, Some(true));

    let (second_text, second_font, second_edited, second_visible): (
        Option<String>,
        Option<String>,
        Option<bool>,
        Option<bool>,
    ) = sqlx::query_as(
        "SELECT le.text, le.font, le.is_manually_edited, le.visible FROM layer_elements le \
         JOIN layers l ON l.id = le.layer_id \
         WHERE le.region_id = $1 AND l.type = 'translation' AND l.visible \
         ORDER BY l.z_order DESC LIMIT 1",
    )
    .bind(regions[1])
    .fetch_one(&pool)
    .await
    .expect("refused region's element on the new layer");
    assert_eq!(
        second_text.as_deref(),
        Some("second line, hand-edited"),
        "the hand edit is what was on screen, not the region's model text"
    );
    assert_eq!(
        second_font.as_deref(),
        Some("Hand Font"),
        "with its styling"
    );
    assert_eq!(second_edited, Some(true), "and still marked as a hand edit");
    assert_eq!(second_visible, Some(true), "and still drawn");

    cleanup_series(&pool, series_id).await;
}

/// A QA pass that produced no verdict at all is rejected as incomplete, and changes nothing.
///
/// This is the shape the worker now sends when every model on the QA ladder declines the page:
/// `qaResults: []`, deliberately, rather than a fabricated pass for every region (an auto-pass
/// made a failed QA call indistinguishable from a clean page). The refusal is a fact about the
/// model's willingness, not about the page -- another model usually judges the same page without
/// complaint -- so nothing about it may reach the data. If an empty verdict list were allowed to
/// mean "nothing passed", a QA model's mood would blank the translations and hide the elements,
/// and the page would render as empty bubbles over erased artwork.
///
/// The guard that stops it is `check_qa_callback`, which rejects the batch as incomplete before
/// any write is attempted -- so this asserts that outcome and not only the untouched rows. A
/// test that checked the rows alone would pass just as well if the rejection were removed and
/// the write path turned out to be safe by accident, which is not a property worth resting on.
#[tokio::test]
async fn qa_with_no_verdicts_at_all_changes_nothing() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    let mut regions = Vec::new();
    let mut elements = Vec::new();
    for (z, text) in [(0, "kept one"), (1, "kept two")] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src',$2,'ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(text)
        .fetch_one(&pool)
        .await
        .expect("region");
        let (_layer, element) =
            insert_translation_version(&pool, page_id, region, z, text, true, None).await;
        regions.push(region);
        elements.push(element);
    }

    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let accounting = bind_qa(&pool, &job, image_id, page_id, &regions).await;
    let no_verdicts: Vec<serde_json::Value> = Vec::new();
    let outcome = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &no_verdicts,
                None,
                &accounting,
            ),
        )
        .await
        .expect("an empty verdict list is not an error");
    assert_eq!(
        outcome, "QA_INCOMPLETE",
        "an empty verdict list must be refused as incomplete, not applied as 'nothing passed'"
    );

    for (region, expected) in regions.iter().zip(["kept one", "kept two"]) {
        let (translated, failed): (Option<String>, Option<bool>) = sqlx::query_as(
            "SELECT translated_text, translation_failed FROM ocr_regions WHERE id = $1",
        )
        .bind(region)
        .fetch_one(&pool)
        .await
        .expect("region row");
        assert_eq!(
            translated.as_deref(),
            Some(expected),
            "a QA model that judged nothing must not blank a translation it never looked at"
        );
        assert_ne!(
            failed,
            Some(true),
            "nor mark the region failed, which hides it and sends the scene to review"
        );
    }

    for element in &elements {
        let (text, visible): (Option<String>, Option<bool>) =
            sqlx::query_as("SELECT text, visible FROM layer_elements WHERE id = $1")
                .bind(element)
                .fetch_one(&pool)
                .await
                .expect("element row");
        assert!(
            text.as_deref().is_some_and(|t| t.starts_with("kept")),
            "the drawn element keeps its text, or the bubble renders empty over erased artwork"
        );
        assert_eq!(visible, Some(true), "and stays on the page");
    }

    cleanup_series(&pool, series_id).await;
}

/// The case that *does* reach the write path: a complete verdict set in which one region's
/// `directFix` carries nothing usable.
///
/// The worker screens refusal-shaped text out of `correctedText` before it is sent, so this
/// should not arrive -- but "should not arrive" is not a guarantee, and a blank correction is
/// also what a model produces when it declines mid-structure while still filling the schema.
/// Applying it would erase a good translation on the strength of an empty string. The region
/// that was corrected properly must still take its correction, or the screen would be costing
/// real fixes.
#[tokio::test]
async fn a_blank_direct_fix_does_not_erase_the_text_it_was_meant_to_correct() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    // One translation layer holding both elements, as a real page has it. Giving each region its
    // own layer puts the first element outside the layer the callback resolves, so the UPDATE
    // matches no row and a blank correction looks harmless for the wrong reason.
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,'translation','en',TRUE,0,$2,$3,now())",
    )
    .bind(layer_id)
    .bind(serde_json::json!({"layer_name": "Translation"}))
    .bind(page_id)
    .execute(&pool)
    .await
    .expect("translation layer");

    let mut regions = Vec::new();
    let mut elements = Vec::new();
    for (i, text) in [(0, "keep me"), (1, "fix me")] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src',$2,'ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(text)
        .fetch_one(&pool)
        .await
        .expect("region");
        let element = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) \
             VALUES ($1,$2,10,$3,100,50,TRUE,$4,$5)",
        )
        .bind(element)
        .bind(text)
        .bind(20 + i * 60)
        .bind(layer_id)
        .bind(region)
        .execute(&pool)
        .await
        .expect("element");
        regions.push(region);
        elements.push(element);
    }

    let results = vec![
        // A blank correction on the first region.
        serde_json::json!({
            "regionId": regions[0].to_string(),
            "qaStatus": "direct_fix",
            "qaScore": 0.9,
            "directFix": {"correctedText": "   "},
        }),
        // A real correction on the second, so a blanket "ignore directFix" would fail here.
        serde_json::json!({
            "regionId": regions[1].to_string(),
            "qaStatus": "direct_fix",
            "qaScore": 0.9,
            "directFix": {"correctedText": "properly corrected"},
        }),
    ];

    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let accounting = bind_qa(&pool, &job, image_id, page_id, &regions).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &results,
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback");

    let kept: Option<String> = sqlx::query_scalar("SELECT text FROM layer_elements WHERE id = $1")
        .bind(elements[0])
        .fetch_one(&pool)
        .await
        .expect("first element");
    let corrected: Option<String> =
        sqlx::query_scalar("SELECT text FROM layer_elements WHERE id = $1")
            .bind(elements[1])
            .fetch_one(&pool)
            .await
            .expect("second element");
    // Asserted first: if the real correction did not land either, nothing reached the write path
    // and the blank-text assertion below would pass for the wrong reason.
    assert_eq!(
        corrected.as_deref(),
        Some("properly corrected"),
        "the usable correction did not land, so this test never exercised the write path"
    );
    assert_eq!(
        kept.as_deref(),
        Some("keep me"),
        "a blank correction erased a good translation; the bubble now renders empty over \
         artwork the mask already removed (got {kept:?})"
    );
    let (region_text, status): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT translated_text, qa_status FROM ocr_regions WHERE id = $1")
            .bind(regions[0])
            .fetch_one(&pool)
            .await
            .expect("region row");
    assert_eq!(
        region_text.as_deref(),
        Some("keep me"),
        "the blank reached ocr_regions too, so even a re-render cannot recover the text"
    );
    // And it must not be stamped `failed`. That status feeds the page's open-region set, which is
    // what sends a page to manual review -- so a model that sent nothing would still be standing
    // as a verdict on artwork it declined to look at.
    assert_ne!(
        status.as_deref(),
        Some("failed"),
        "a verdict carrying nothing to apply marked the region failed, sending the page to \
         review on the strength of an empty string"
    );

    cleanup_series(&pool, series_id).await;
}

/// QA may call a region's OCR bad and send replacement source text. A blank replacement must be
/// refused.
///
/// This write had no COALESCE and its guard was `is_some()`, which a JSON null and an empty
/// string both satisfy -- so either erased `ocr_regions.text`. That is the source every later
/// retranslation reads, so losing it is worse than losing a translation: the region cannot be
/// translated again at all, and no re-render recovers it. A model that declines a region while
/// still filling the schema it was handed sends exactly this.
#[tokio::test]
async fn a_blank_corrected_source_text_does_not_erase_the_ocr_source() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    let mut regions = Vec::new();
    for source in ["\u{3042}\u{3044}\u{3046}", "\u{304b}\u{304d}\u{304f}"] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),$2,'tl','ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(source)
        .fetch_one(&pool)
        .await
        .expect("region");
        insert_translation_version(&pool, page_id, region, 0, "tl", true, None).await;
        regions.push(region);
    }

    let results = vec![
        // Blank replacement.
        serde_json::json!({
            "regionId": regions[0].to_string(),
            "qaStatus": "failed",
            "qaScore": 0.4,
            "escalation": {"ocrBad": true, "correctedSourceText": "  "},
        }),
        // A real replacement, so a blanket "ignore correctedSourceText" would fail here.
        serde_json::json!({
            "regionId": regions[1].to_string(),
            "qaStatus": "failed",
            "qaScore": 0.4,
            "escalation": {"ocrBad": true, "correctedSourceText": "\u{3055}\u{3057}\u{3059}"},
        }),
    ];

    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let accounting = bind_qa(&pool, &job, image_id, page_id, &regions).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &results,
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback");

    let replaced: Option<String> = sqlx::query_scalar("SELECT text FROM ocr_regions WHERE id = $1")
        .bind(regions[1])
        .fetch_one(&pool)
        .await
        .expect("second region");
    // Asserted first: if the real replacement did not land, nothing reached this write path and
    // the assertion below would pass for the wrong reason.
    assert_eq!(
        replaced.as_deref(),
        Some("\u{3055}\u{3057}\u{3059}"),
        "the usable replacement did not land, so this test never exercised the write path"
    );

    let kept: Option<String> = sqlx::query_scalar("SELECT text FROM ocr_regions WHERE id = $1")
        .bind(regions[0])
        .fetch_one(&pool)
        .await
        .expect("first region");
    assert_eq!(
        kept.as_deref(),
        Some("\u{3042}\u{3044}\u{3046}"),
        "a blank replacement erased the source text; this region can never be translated again"
    );

    cleanup_series(&pool, series_id).await;
}

/// A re-OCR that read nothing must leave the first pass's reading alone.
///
/// `COALESCE($2,text)` guards NULL but not "", so an empty reading replaced the source text and
/// stamped the region `re_ocr_completed` over the hole.
#[tokio::test]
async fn a_blank_re_ocr_reading_keeps_what_the_first_pass_read() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;

    let mut regions = Vec::new();
    for source in ["\u{3042}\u{3044}\u{3046}", "\u{304b}\u{304d}\u{304f}"] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),$2,'ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(source)
        .fetch_one(&pool)
        .await
        .expect("region");
        regions.push(region);
    }

    let results = vec![
        serde_json::json!({"regionId": regions[0].to_string(), "text": "   ", "confidence": 0.1}),
        serde_json::json!({"regionId": regions[1].to_string(), "text": "\u{3055}\u{3057}\u{3059}", "confidence": 0.9}),
    ];
    let (job, identity) = seed_stage_job(&pool, "qa-re-ocr", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_re_ocr_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &results,
                None,
            ),
        )
        .await
        .expect("re-ocr callback");

    let replaced: Option<String> = sqlx::query_scalar("SELECT text FROM ocr_regions WHERE id = $1")
        .bind(regions[1])
        .fetch_one(&pool)
        .await
        .expect("second region");
    assert_eq!(
        replaced.as_deref(),
        Some("\u{3055}\u{3057}\u{3059}"),
        "the usable reading did not land, so this test never exercised the write path"
    );

    let kept: Option<String> = sqlx::query_scalar("SELECT text FROM ocr_regions WHERE id = $1")
        .bind(regions[0])
        .fetch_one(&pool)
        .await
        .expect("first region");
    assert_eq!(
        kept.as_deref(),
        Some("\u{3042}\u{3044}\u{3046}"),
        "an empty re-OCR reading erased the text the first pass had read"
    );

    cleanup_series(&pool, series_id).await;
}

/// The other half of the rule: with nothing to fall back on, a failure must still be recorded.
/// Otherwise a region that genuinely has no translation looks finished, and its mask erases the
/// artwork while drawing nothing back -- the empty bubble.
///
/// Two regions, because a page where *every* region fails returns earlier and deliberately writes
/// no region rows at all (the "all failed" warning path). A partly refused page is the case that
/// reaches this write, and the common one: a refusal is per-region.
#[tokio::test]
async fn a_failed_translation_with_no_previous_text_is_still_marked_failed() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let region_id: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src','ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .fetch_one(&pool)
        .await
        .expect("region");
        ids.push(region_id);
    }
    let (ok_region, failed_region) = (ids[0], ids[1]);

    let (tl_job, tl_identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            tl_identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&tl_job),
                image_id,
                &[
                    serde_json::json!({
                        "regionId": ok_region.to_string(),
                        "pageId": page_id.to_string(),
                        "translatedText": "translated fine",
                        "translationFailed": false,
                    }),
                    serde_json::json!({
                        "regionId": failed_region.to_string(),
                        "pageId": page_id.to_string(),
                        "translatedText": serde_json::Value::Null,
                        "translationFailed": true,
                    }),
                ],
                None,
            ),
        )
        .await
        .expect("translation callback");

    let (text, failed): (Option<String>, Option<bool>) =
        sqlx::query_as("SELECT translated_text, translation_failed FROM ocr_regions WHERE id = $1")
            .bind(failed_region)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(text.is_none() || text.as_deref() == Some(""));
    assert_eq!(
        failed,
        Some(true),
        "with no earlier translation to keep, the failure is all there is to record"
    );

    let elements: Vec<(Uuid, Option<String>, Option<bool>)> = sqlx::query_as(
        "SELECT e.id, e.text, e.visible FROM layer_elements e WHERE e.region_id = $1",
    )
    .bind(failed_region)
    .fetch_all(&pool)
    .await
    .unwrap();
    for (id, element_text, visible) in &elements {
        if element_text.as_deref().unwrap_or("").trim().is_empty() {
            assert_ne!(
                *visible,
                Some(true),
                "textless element {id} must not be drawn: its mask erases the artwork and puts \
                 nothing back"
            );
        }
    }

    // And the region that did translate is unaffected by its neighbour's failure.
    let ok_text: Option<String> =
        sqlx::query_scalar("SELECT translated_text FROM ocr_regions WHERE id = $1")
            .bind(ok_region)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(ok_text.as_deref(), Some("translated fine"));

    cleanup_series(&pool, series_id).await;
}

/// A model's refusal has to reach the user as a refusal.
///
/// A refused region, an unreadable one and one the provider never answered all look identical on
/// the page -- the original shows through, and nothing says why. The user is then left guessing
/// whether the app, the provider or the model is at fault, and the three need different things
/// from them: another model, a re-OCR, or simply another go.
///
/// The reason describes the last attempt and nothing else. It must be cleared the moment an
/// attempt produces text, or a region that was successfully redone still reports that a model
/// refused it.
#[tokio::test]
async fn a_refusal_is_recorded_as_a_reason_and_cleared_by_a_later_success() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (_series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let refused = insert_region(&pool, page_id, 1, None).await;
    let unreadable = insert_region(&pool, page_id, 2, None).await;
    let fine = insert_region(&pool, page_id, 3, None).await;

    let translations = vec![
        serde_json::json!({
            "regionId": refused, "pageId": page_id, "translatedText": null,
            "translationFailed": true, "failureReason": "refused",
            "refusalDetail": "the model said it would rather not",
        }),
        serde_json::json!({
            "regionId": unreadable, "pageId": page_id, "translatedText": null,
            "translationFailed": true, "failureReason": "unreadable",
        }),
        serde_json::json!({"regionId": fine, "pageId": page_id, "translatedText": "Hello"}),
    ];
    let (job, identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("translation callback");

    let reason_of = |id: uuid::Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "SELECT translation_failure_reason, translation_refusal_detail \
                 FROM ocr_regions WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("region row")
        }
    };

    let (reason, detail) = reason_of(refused).await;
    assert_eq!(reason.as_deref(), Some("refused"));
    assert_eq!(
        detail.as_deref(),
        Some("the model said it would rather not")
    );

    let (reason, detail) = reason_of(unreadable).await;
    assert_eq!(reason.as_deref(), Some("unreadable"));
    assert!(
        detail.is_none(),
        "no detail was sent, so none may be stored"
    );

    let (reason, _) = reason_of(fine).await;
    assert!(
        reason.is_none(),
        "a region that translated has no failure to report"
    );

    // Now the refused region is redone and succeeds. The stale reason must not survive it.
    let redo = vec![serde_json::json!({
        "regionId": refused, "pageId": page_id, "translatedText": "Hello at last",
        "translationFailed": false,
    })];
    let (job2, identity2) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity2,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job2),
                image_id,
                &redo,
                None,
            ),
        )
        .await
        .expect("redo callback");

    let (reason, detail) = reason_of(refused).await;
    assert!(
        reason.is_none() && detail.is_none(),
        "a successful attempt must clear the previous refusal, or the Reader keeps reporting it"
    );
    let (_, text, _) = translation_element(&pool, refused).await;
    assert_eq!(text.as_deref(), Some("Hello at last"));
}

/// A page where *every* region was refused.
///
/// This is the shape the operator actually hits when a model objects to a plate: not a mix, but
/// all of it. The worker warns and posts the callback anyway rather than raising, because none of
/// these is worth another attempt. The backend answers an all-failed translation callback by
/// completing the job ("no translatable text"), and that early exit must not skip the per-region
/// writes -- a page that reports no reason for any region is the exact ambiguity this change
/// exists to remove.
#[tokio::test]
async fn a_page_where_every_region_was_refused_still_reports_a_reason_for_each() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (_series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let a = insert_region(&pool, page_id, 1, None).await;
    let b = insert_region(&pool, page_id, 2, None).await;

    let translations = vec![
        serde_json::json!({
            "regionId": a, "pageId": page_id, "translatedText": null,
            "translationFailed": true, "failureReason": "refused",
            "refusalDetail": "the model said it would rather not",
        }),
        serde_json::json!({
            "regionId": b, "pageId": page_id, "translatedText": null,
            "translationFailed": true, "failureReason": "refused",
        }),
    ];
    let (job, identity) = seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
    manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_translation_callback(
                &state,
                Some(&job),
                image_id,
                &translations,
                None,
            ),
        )
        .await
        .expect("an all-refused callback is a delivered result, not an error");

    for (region, expect_detail) in [(a, true), (b, false)] {
        let (reason, detail): (Option<String>, Option<String>) = sqlx::query_as(
            "SELECT translation_failure_reason, translation_refusal_detail \
             FROM ocr_regions WHERE id = $1",
        )
        .bind(region)
        .fetch_one(&pool)
        .await
        .expect("region row");
        assert_eq!(
            reason.as_deref(),
            Some("refused"),
            "every refused region must carry its reason, even when the whole page was refused"
        );
        assert_eq!(
            detail.is_some(),
            expect_detail,
            "a detail is stored only when the model actually gave one"
        );
    }
}

/// With region crops on and `qaSkipUncroppable` set, a region the worker could not crop is left
/// out of vision QA instead of the whole page being sent. The callback says so (`qaSkipped`), the
/// rest of the page is judged as usual, and the skipped region is flagged for a person -- never
/// silently passed.
#[tokio::test]
async fn a_region_vision_qa_skipped_is_flagged_for_review_and_the_rest_is_judged() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (_series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let layer_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,'translation','en',TRUE,0,$2,$3,now())",
    )
    .bind(layer_id)
    .bind(serde_json::json!({"layer_name": "Translation"}))
    .bind(page_id)
    .execute(&pool)
    .await
    .expect("translation layer");
    let mut regions = Vec::new();
    for (i, text) in [(0, "judged"), (1, "not cropped")] {
        let region: Uuid = sqlx::query_scalar(
            "INSERT INTO ocr_regions (id, text, translated_text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id) \
             VALUES (uuid_generate_v4(),'src',$2,'ja',10,20,100,50,$1) RETURNING id",
        )
        .bind(page_id)
        .bind(text)
        .fetch_one(&pool)
        .await
        .expect("region");
        sqlx::query(
            "INSERT INTO layer_elements (id, text, x, y, max_width, max_height, visible, layer_id, region_id) \
             VALUES (uuid_generate_v4(),$1,10,$2,100,50,TRUE,$3,$4)",
        )
        .bind(text)
        .bind(20 + i * 60)
        .bind(layer_id)
        .bind(region)
        .execute(&pool)
        .await
        .expect("element");
        regions.push(region);
    }
    let (judged, skipped) = (regions[0], regions[1]);
    let results = vec![serde_json::json!({
        "regionId": judged.to_string(), "qaStatus": "passed", "qaScore": 0.9,
    })];

    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let mut accounting = bind_qa(&pool, &job, image_id, page_id, &[judged]).await;
    accounting["qaSkipped"] = serde_json::json!([
        {"regionId": skipped.to_string(), "reason": "its box lies outside the page"}
    ]);
    let outcome = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &results,
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback");
    assert_ne!(
        outcome, "QA_INCOMPLETE",
        "a reported skip is accounted for, not a gap"
    );

    let status_of = |id: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "SELECT qa_status, qa_feedback FROM ocr_regions WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .expect("region row")
        }
    };
    let (status, _) = status_of(judged).await;
    assert_eq!(
        status.as_deref(),
        Some("passed"),
        "the rest of the page is judged"
    );
    let (status, feedback) = status_of(skipped).await;
    assert_eq!(
        status.as_deref(),
        Some("manual_review"),
        "skipped means a person looks"
    );
    assert!(
        feedback
            .as_deref()
            .unwrap_or_default()
            .contains("outside the page"),
        "the review says why: {feedback:?}"
    );
}

/// A skip report may only name regions on the page being judged.
#[tokio::test]
async fn a_skip_report_naming_another_page_is_rejected() {
    let Some((pool, _redis, state)) = app().await else {
        panic!("coordinator_flows requires SPRING_DATASOURCE_URL and REDIS_TEST_ADDR");
    };
    let (_series_id, _chapter_id, page_id, image_id) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let (_other_series, _other_chapter, other_page, _other_image) =
        seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let elsewhere = insert_region(&pool, other_page, 1, None).await;

    let (job, identity) = seed_stage_job(&pool, "qa", image_id, Some(page_id)).await;
    let mut accounting = bind_qa(&pool, &job, image_id, page_id, &[]).await;
    accounting["qaSkipped"] =
        serde_json::json!([{"regionId": elsewhere.to_string(), "reason": "no box"}]);
    let outcome = manga_backend::jobs::coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            manga_backend::jobs::coordinator::handle_qa_callback(
                &state,
                Some(&job),
                image_id,
                Some(page_id),
                &[],
                None,
                &accounting,
            ),
        )
        .await
        .expect("qa callback");
    assert_eq!(outcome, "QA_INCOMPLETE");
    let status: Option<String> =
        sqlx::query_scalar("SELECT qa_status FROM ocr_regions WHERE id = $1")
            .bind(elsewhere)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(
        status.as_deref(),
        Some("manual_review"),
        "a region on another page is left alone"
    );
}

/// The model's stated reason outlives an attempt that states none -- the refusal fields switched
/// off between attempts, say -- and is cleared only when the region is translated.
#[tokio::test]
async fn a_stated_refusal_reason_survives_a_later_attempt_without_one() {
    let Some((pool, _redis, state)) = app().await else {
        return;
    };
    let (_series_id, _, page_id, image_id) = seed_pipeline(&pool, Some("ja"), Some("en")).await;
    let region = insert_region(&pool, page_id, 1, None).await;
    let run = |translation: serde_json::Value| {
        let (pool, state) = (pool.clone(), state.clone());
        async move {
            let (job, identity) =
                seed_stage_job(&pool, "translation", image_id, Some(page_id)).await;
            manga_backend::jobs::coordinator::CALLBACK_IDENTITY
                .scope(
                    identity,
                    manga_backend::jobs::coordinator::handle_translation_callback(
                        &state,
                        Some(&job),
                        image_id,
                        &[translation],
                        None,
                    ),
                )
                .await
                .expect("translation callback");
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                "SELECT translation_failure_reason, translation_refusal_detail \
                 FROM ocr_regions WHERE id = $1",
            )
            .bind(region)
            .fetch_one(&pool)
            .await
            .expect("region row")
        }
    };

    let stated = run(serde_json::json!({
        "regionId": region, "pageId": page_id, "translatedText": null, "translationFailed": true,
        "failureReason": "refused", "refusalDetail": "the model's own words",
    }))
    .await;
    assert_eq!(
        stated,
        (Some("refused".into()), Some("the model's own words".into()))
    );

    let unstated = run(serde_json::json!({
        "regionId": region, "pageId": page_id, "translatedText": null, "translationFailed": true,
        "failureReason": "refused",
    }))
    .await;
    assert_eq!(
        unstated.1.as_deref(),
        Some("the model's own words"),
        "an attempt that states no reason keeps the last one stated"
    );

    let translated = run(serde_json::json!({
        "regionId": region, "pageId": page_id, "translatedText": "Hello",
    }))
    .await;
    assert_eq!(
        translated,
        (None, None),
        "translated: nothing left to explain"
    );
}
