//! Refusal plan §4 and §7: the ordered alternate lists in Settings (per provider, unset vs saved
//! empty, catalog-checked, snapshotted into each job) and the region redo receipt
//! (`POST /api/ocr-regions/{id}/redo` answers with the persisted `jobId`; `GET /api/jobs/{id}`
//! returns a minimal receipt).
//!
//! Runs against REAL Postgres + Valkey. `system_settings` and the worker catalog key are global:
//! this suite touches only its own provider names' list keys plus the keys it snapshots, and
//! puts every one of them back.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;
use uuid::Uuid;

use manga_backend::config::{DatabaseConfig, MinioConfig};
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::settings::{
    QA_VLM_FALLBACK_MODELS, TL_REFUSAL_FALLBACK_MODELS, model_list_key, model_list_setting,
    save_model_list,
};
use manga_backend::state::AppState;

const SECRET: &str = "test-secret-long-enough-for-hmac-signing-1234567890";
const CATALOG_KEY: &str = "system:providers:config";
/// Global keys a PUT writes; snapshotted and restored.
const PUT_KEYS: [&str; 12] = [
    "ocrProvider",
    "ocrModel",
    "tlProvider",
    "tlModel",
    "qaProvider",
    "qaLlmModel",
    "qaVlmModel",
    "qaMode",
    "routingStrategy",
    "useFallbackModels",
    "tlReasoningEffort",
    "qaReasoningEffort",
];
/// Provider names no deployment uses, so their list keys are this suite's alone.
const TL: &str = "__alt-e2e-tl";
const QA: &str = "__alt-e2e-qa";
const OTHER: &str = "__alt-e2e-other";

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
    JwtUtils,
    manga_backend::redis_service::RedisService,
    AppState,
)> {
    let pool = common::connect(&db_config_from_env()?).await.ok()?;
    let redis_addr = std::env::var("REDIS_TEST_ADDR").ok()?;
    let (r_host, r_port) = redis_addr.split_once(':')?;
    let redis = manga_backend::redis_service::RedisService::connect(
        r_host,
        r_port.parse().expect("numeric port"),
    )
    .await
    .expect("redis connect");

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
    let jwt = JwtUtils::new(SECRET.into(), 3_600_000);
    let state = AppState::new(
        config,
        pool.clone(),
        jwt.clone(),
        MinioService::new(&minio),
        None,
    );
    Some((
        manga_backend::routes::build_router(state.clone()),
        pool,
        jwt,
        redis,
        state,
    ))
}

/// A throwaway user of `role`: its token and email (each test deletes only its own).
async fn probe_user(pool: &sqlx::PgPool, jwt: &JwtUtils, role: &str) -> (String, String) {
    let email = format!("__alt-e2e-{}@example.invalid", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO users (id, created_at, display_name, email, password_hash, role) \
         VALUES (uuid_generate_v4(), now(), 'Probe', $1, 'x', $2)",
    )
    .bind(&email)
    .bind(role)
    .execute(pool)
    .await
    .expect("probe user insert");
    (jwt.generate_token(&email).expect("token"), email)
}

async fn send(
    app: Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    json: Option<String>,
) -> (StatusCode, String, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("Authorization", format!("Bearer {token}"));
    }
    if json.is_some() {
        builder = builder.header("Content-Type", "application/json");
    }
    let response = app
        .oneshot(builder.body(Body::from(json.unwrap_or_default())).unwrap())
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
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

async fn snapshot(pool: &sqlx::PgPool, keys: &[String]) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for key in keys {
        let value: Option<String> =
            sqlx::query_scalar("SELECT setting_value FROM system_settings WHERE setting_key = $1")
                .bind(key)
                .fetch_optional(pool)
                .await
                .expect("snapshot");
        out.push((key.clone(), value));
    }
    out
}

async fn restore(pool: &sqlx::PgPool, rows: &[(String, Option<String>)]) {
    for (key, value) in rows {
        match value {
            Some(value) => manga_backend::settings::save_setting(pool, key, value)
                .await
                .expect("restore"),
            None => {
                sqlx::query("DELETE FROM system_settings WHERE setting_key = $1")
                    .bind(key)
                    .execute(pool)
                    .await
                    .expect("restore delete");
            }
        }
    }
}

fn put_body(lists: serde_json::Value) -> String {
    let mut body = json!({
        "ocrVlmModelList": [], "tlLlmModelList": [], "qaLlmModelList": [], "qaVlmModelList": [],
        "routingStrategy": "lowest-cost",
        "ocrProvider": "openrouter", "ocrModel": "",
        "tlProvider": TL, "tlModel": "tl-primary",
        "qaProvider": QA, "qaLlmModel": "", "qaVlmModel": "qa-primary",
        "disableLocalOcr": false, "localOcrModel": "", "disableLocalLlm": false,
        "qaMode": "auto", "useFallbackModels": true,
        "activeProviders": [], "activeOcrProviders": [], "providerModelsMap": {},
    });
    for (key, value) in lists.as_object().unwrap() {
        body[key] = value.clone();
    }
    body.to_string()
}

#[tokio::test]
async fn alternate_lists_round_trip_per_provider_and_snapshot_into_jobs() {
    let Some((app, pool, jwt, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let mut keys: Vec<String> = PUT_KEYS.iter().map(|k| k.to_string()).collect();
    for provider in [TL, QA, OTHER] {
        keys.push(model_list_key(TL_REFUSAL_FALLBACK_MODELS, provider));
        keys.push(model_list_key(QA_VLM_FALLBACK_MODELS, provider));
    }
    // Heal a crashed run's list rows first; everything else is restored to what it was.
    for key in &keys[PUT_KEYS.len()..] {
        sqlx::query("DELETE FROM system_settings WHERE setting_key = $1")
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
    }
    let saved = snapshot(&pool, &keys).await;
    let catalog_snapshot: Option<String> = redis.get(CATALOG_KEY).await.ok().flatten();
    let (token, email) = probe_user(&pool, &jwt, "admin").await;

    // --- unset vs saved empty, and the environment seed only for the deployment's provider ---
    let seed = vec![
        "seed-a".to_string(),
        " seed-a ".to_string(),
        "seed-b".to_string(),
    ];
    assert_eq!(
        model_list_setting(&pool, TL_REFUSAL_FALLBACK_MODELS, TL, TL, &seed).await,
        vec!["seed-a", "seed-b"],
        "an unset list is seeded from the environment, normalized"
    );
    assert!(
        model_list_setting(&pool, TL_REFUSAL_FALLBACK_MODELS, OTHER, TL, &seed)
            .await
            .is_empty(),
        "another provider never gets the deployment provider's IDs"
    );
    save_model_list(&pool, TL_REFUSAL_FALLBACK_MODELS, TL, &[])
        .await
        .unwrap();
    assert!(
        model_list_setting(&pool, TL_REFUSAL_FALLBACK_MODELS, TL, TL, &seed)
            .await
            .is_empty(),
        "a saved empty list is not refilled from the environment"
    );

    // --- with a catalog: exact IDs only, order kept, duplicates dropped ---
    let catalog = format!(
        r#"{{"version":1,"providers":{{
        "{TL}":{{"displayName":"TL","type":"openai-compatible","freeTier":false,"priority":1,
          "models":{{"tl":[{{"id":"tl-primary","name":"P"}},{{"id":"tl-alt-a","name":"A"}},{{"id":"tl-alt-b","name":"B"}}]}},
          "defaults":{{"tl":"tl-primary"}},"capabilities":["tl"]}},
        "{QA}":{{"displayName":"QA","type":"openai-compatible","freeTier":false,"priority":2,
          "models":{{"qaVLM":[{{"id":"qa-primary","name":"Q"}},{{"id":"qa-alt","name":"QA"}}]}},
          "defaults":{{"qaVLM":"qa-primary"}},"capabilities":["qaVLM"]}}}}}}"#
    );
    redis
        .set(CATALOG_KEY, &catalog)
        .await
        .expect("seed catalog");
    state.providers.reload(&redis).await;

    for key in ["tlProvider", "qaProvider"] {
        manga_backend::settings::save_setting(&pool, key, OTHER)
            .await
            .unwrap();
    }
    // Switch the providers first: a list sent in the same save that switches its provider was read
    // for the old provider, so it is ignored rather than checked against (or saved under) the new.
    let (status, _, switched) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(
            json!({ "tlRefusalFallbackModels": ["not-for-this-provider"] }),
        )),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a provider switch is not refused over a carried list"
    );
    assert_eq!(switched["tlProvider"], TL);
    assert_eq!(
        switched["tlRefusalFallbackModels"],
        json!([]),
        "the carried list was not saved under the new provider"
    );

    let (status, _, body) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({
            "tlRefusalFallbackModels": ["tl-alt-b", "tl-alt-a", "tl-alt-b"],
            "qaVlmFallbackModels": ["qa-alt"],
        }))),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );
    assert_eq!(body["qaVlmFallbackModels"], json!(["qa-alt"]));
    let (_, _, reloaded) = send(
        app.clone(),
        "GET",
        "/tlhub/api/settings",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(
        reloaded["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );

    // An ID the catalog does not offer is refused, naming it, and nothing is written.
    let (status, _, body) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({
            "tlModel": "changed",
            "tlRefusalFallbackModels": ["tl-alt-a", "made-up-model"],
            "qaVlmFallbackModels": ["tl-alt-a"],
        }))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let errors = &body["errors"];
    assert!(
        errors["tlRefusalFallbackModels"]
            .as_str()
            .unwrap()
            .contains("made-up-model")
    );
    assert!(
        errors["qaVlmFallbackModels"]
            .as_str()
            .unwrap()
            .contains("tl-alt-a"),
        "a translation model is not a vision QA model"
    );
    let (_, _, unchanged) = send(
        app.clone(),
        "GET",
        "/tlhub/api/settings",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(
        unchanged["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );
    assert_eq!(
        unchanged["tlModel"], "tl-primary",
        "a refused PUT writes nothing"
    );

    // Omitted leaves the list alone; an explicit empty array saves "none".
    let (_, _, kept) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({}))),
    )
    .await;
    assert_eq!(
        kept["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );
    let (_, _, emptied) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({ "qaVlmFallbackModels": [] }))),
    )
    .await;
    assert_eq!(emptied["qaVlmFallbackModels"], json!([]));

    // --- reasoning efforts: normalized on save, "" for anything unknown, snapshotted per job ---
    let (status, _, efforts) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(
            json!({ "tlReasoningEffort": " HIGH ", "qaReasoningEffort": "extreme" }),
        )),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(efforts["tlReasoningEffort"], "high");
    assert_eq!(
        efforts["qaReasoningEffort"], "",
        "unknown effort saves as model default"
    );
    let (_, _, kept) = send(
        app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({}))),
    )
    .await;
    assert_eq!(
        kept["tlReasoningEffort"], "high",
        "an absent effort is left as it was"
    );

    // --- jobs carry the list of their own resolved provider, as queued ---
    save_model_list(
        &pool,
        TL_REFUSAL_FALLBACK_MODELS,
        OTHER,
        &["other-alt".to_string()],
    )
    .await
    .unwrap();
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), $2, 'rightToLeft', 'ja')",
    )
    .bind(series_id)
    .bind(format!("__alt-e2e-{series_id}"))
    .execute(&pool)
    .await
    .unwrap();
    let mut page_ids = Vec::new();
    let mut chapter_ids = Vec::new();
    for (number, tl_provider) in [(1.0, None), (2.0, Some(OTHER))] {
        let chapter_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id, tl_provider) \
             VALUES ($1, $2, now(), now(), TRUE, $3, $4)",
        )
        .bind(chapter_id)
        .bind(number)
        .bind(series_id)
        .bind(tl_provider)
        .execute(&pool)
        .await
        .unwrap();
        let image_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
             VALUES ($1, now(), 'alt.png', $2, $3, 64, 64)",
        )
        .bind(image_id)
        .bind(format!("originals/alt-{image_id}.png"))
        .bind(format!("alt-{image_id}"))
        .execute(&pool)
        .await
        .unwrap();
        let page_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)",
        )
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
        page_ids.push((page_id, image_id));
        chapter_ids.push(chapter_id);
    }
    let mut payloads = Vec::new();
    for (page_id, image_id) in &page_ids {
        let job_id = manga_backend::jobs::coordinator::enqueue_job_returning_id(
            &state,
            "translation",
            *image_id,
            Some(*page_id),
            None,
            "normal",
            |_| {},
            None,
        )
        .await
        .expect("job persisted");
        let raw: String = sqlx::query_scalar("SELECT payload FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        payloads.push(serde_json::from_str::<serde_json::Value>(&raw).unwrap());
    }
    assert_eq!(payloads[0]["tlProvider"], TL);
    assert_eq!(
        payloads[0]["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );
    assert_eq!(
        payloads[0]["qaVlmFallbackModels"],
        json!([]),
        "saved empty is sent as empty"
    );
    assert_eq!(payloads[0]["tlReasoningEffort"], "high");
    assert_eq!(payloads[0]["qaReasoningEffort"], "");
    assert_eq!(payloads[1]["tlProvider"], OTHER);
    assert_eq!(payloads[1]["tlRefusalFallbackModels"], json!(["other-alt"]));

    // The inspectors read the same list off the chapter, so "Try another model" is offered
    // exactly when the redo's job will carry an alternate.
    for (chapter_id, expected) in chapter_ids
        .iter()
        .zip([json!(["tl-alt-b", "tl-alt-a"]), json!(["other-alt"])])
    {
        let (status, _, chapter) = send(
            app.clone(),
            "GET",
            &format!("/tlhub/api/series/chapters/{chapter_id}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chapter}");
        assert_eq!(chapter["resolvedTlRefusalFallbackModels"], expected);
    }

    // A Settings edit after the enqueue does not reach the job already queued.
    save_model_list(
        &pool,
        TL_REFUSAL_FALLBACK_MODELS,
        TL,
        &["tl-alt-a".to_string()],
    )
    .await
    .unwrap();
    let raw: String = sqlx::query_scalar(
        "SELECT payload FROM jobs WHERE page_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(page_ids[0].0)
    .fetch_one(&pool)
    .await
    .unwrap();
    let still: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(
        still["tlRefusalFallbackModels"],
        json!(["tl-alt-b", "tl-alt-a"])
    );

    // --- catalog outage: saved choices survive a save, new ones cannot be added ---
    // A backend that has never seen the catalog (a reload keeps the last good one, so the
    // outage case is a fresh process with the worker's key missing).
    let (outage_app, ..) = crate::app().await.expect("second app");
    let (status, _, _) = send(
        outage_app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(json!({ "tlRefusalFallbackModels": ["tl-alt-a"] }))),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a saved choice is kept during an outage"
    );
    let (status, _, _) = send(
        outage_app.clone(),
        "PUT",
        "/tlhub/api/settings",
        Some(&token),
        Some(put_body(
            json!({ "tlRefusalFallbackModels": ["tl-alt-a", "tl-alt-b"] }),
        )),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an unvalidated addition is refused"
    );

    // --- cleanup ---
    for (page_id, image_id) in &page_ids {
        let _ = sqlx::query("DELETE FROM jobs WHERE page_id = $1")
            .bind(page_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM pages WHERE id = $1")
            .bind(page_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM images WHERE id = $1")
            .bind(image_id)
            .execute(&pool)
            .await;
    }
    let _ = sqlx::query("DELETE FROM chapters WHERE series_id = $1")
        .bind(series_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
    restore(&pool, &saved).await;
    match &catalog_snapshot {
        Some(blob) => redis.set(CATALOG_KEY, blob).await.expect("restore catalog"),
        None => {
            redis.delete(CATALOG_KEY).await.expect("clear catalog");
        }
    }
}

#[tokio::test]
async fn a_region_redo_answers_with_its_persisted_job_and_the_receipt_reads_it_back() {
    let Some((app, pool, jwt, _redis, _state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let (token, email) = probe_user(&pool, &jwt, "translator").await;
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), $2, 'rightToLeft', 'ja')",
    )
    .bind(series_id)
    .bind(format!("__alt-e2e-{series_id}"))
    .execute(&pool)
    .await
    .unwrap();
    let chapter_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 1, now(), now(), TRUE, $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .execute(&pool)
    .await
    .unwrap();
    let image_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'receipt.png', $2, $3, 64, 64)",
    )
    .bind(image_id)
    .bind(format!("originals/receipt-{image_id}.png"))
    .bind(format!("receipt-{image_id}"))
    .execute(&pool)
    .await
    .unwrap();
    let page_id = Uuid::new_v4();
    sqlx::query("INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)")
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
    let region_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO ocr_regions (id, bbox_h, bbox_w, bbox_x, bbox_y, detected_language, text, page_id) \
         VALUES ($1, 10, 10, 0, 0, 'ja', 'あいうえお', $2)",
    )
    .bind(region_id)
    .bind(page_id)
    .execute(&pool)
    .await
    .unwrap();

    let (status, _, body) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/ocr-regions/{region_id}/redo?type=translation&startAtFallback=true"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "enqueued");
    let job_id = body["jobId"]
        .as_str()
        .expect("jobId in the receipt")
        .to_string();
    let (job_type, persisted_page): (String, Option<Uuid>) =
        sqlx::query_as("SELECT type, page_id FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .expect("the receipt names a persisted job");
    assert_eq!(job_type, "region-redo-tl");
    assert_eq!(persisted_page, Some(page_id));

    let (status, _, receipt) = send(
        app.clone(),
        "GET",
        &format!("/tlhub/api/jobs/{job_id}"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receipt["id"], job_id.as_str());
    assert_eq!(receipt["type"], "region-redo-tl");
    assert_eq!(receipt["status"], "PENDING");
    assert_eq!(receipt["pageId"], page_id.to_string());
    assert_eq!(receipt["regionId"], region_id.to_string());
    for hidden in [
        "payload",
        "leaseToken",
        "leaseExpiresAt",
        "heartbeatAt",
        "traceId",
    ] {
        assert!(
            receipt.get(hidden).is_none(),
            "{hidden} is not part of a receipt"
        );
    }

    // A terminal job is still readable; an unknown one is a 404; no token, no receipt.
    sqlx::query("UPDATE jobs SET status = 'COMPLETED' WHERE id = $1")
        .bind(&job_id)
        .execute(&pool)
        .await
        .unwrap();
    let (_, _, done) = send(
        app.clone(),
        "GET",
        &format!("/tlhub/api/jobs/{job_id}"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(done["status"], "COMPLETED");
    let (status, _, _) = send(
        app.clone(),
        "GET",
        &format!("/tlhub/api/jobs/{}", Uuid::new_v4()),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = send(
        app.clone(),
        "GET",
        &format!("/tlhub/api/jobs/{job_id}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let _ = sqlx::query("DELETE FROM jobs WHERE page_id = $1")
        .bind(page_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM ocr_regions WHERE id = $1")
        .bind(region_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM pages WHERE id = $1")
        .bind(page_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM images WHERE id = $1")
        .bind(image_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE id = $1")
        .bind(chapter_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}

#[tokio::test]
async fn review_pages_count_open_regions_per_page_until_the_last_is_settled() {
    let Some((app, pool, jwt, _redis, _state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let (token, email) = probe_user(&pool, &jwt, "viewer").await;
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), $2, 'rightToLeft', 'ja')",
    )
    .bind(series_id)
    .bind(format!("__alt-e2e-{series_id}"))
    .execute(&pool)
    .await
    .unwrap();
    let chapter_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 3, now(), now(), TRUE, $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .execute(&pool)
    .await
    .unwrap();
    // Two pages share one image: review rows are keyed by page.
    let image_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'review.png', $2, $3, 64, 64)",
    )
    .bind(image_id)
    .bind(format!("originals/review-{image_id}.png"))
    .bind(format!("review-{image_id}"))
    .execute(&pool)
    .await
    .unwrap();
    let mut pages = Vec::new();
    for number in [1, 2, 3] {
        let page_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, $2, $3, $4)",
        )
        .bind(page_id)
        .bind(number)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
        pages.push(page_id);
    }
    // (page index, qa_status, translation_failed)
    let regions = [
        (0, Some("failed"), true), // two causes, one region
        (0, Some("cleanup_review"), false),
        (0, Some("rejected"), true), // settled: keep original
        (0, None, false),            // fine
        (1, None, true),             // a declined region with no QA verdict
        (2, Some("reject_sfx"), false),
    ];
    let mut region_ids = Vec::new();
    for (page, qa_status, failed) in regions {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO ocr_regions (id, bbox_h, bbox_w, bbox_x, bbox_y, detected_language, text, \
               page_id, qa_status, translation_failed) \
             VALUES ($1, 10, 10, 0, 0, 'ja', 'あいうえお', $2, $3, $4)",
        )
        .bind(id)
        .bind(pages[page])
        .bind(qa_status)
        .bind(failed)
        .execute(&pool)
        .await
        .unwrap();
        region_ids.push(id);
    }

    let ours = |body: &serde_json::Value| -> Vec<(String, i64)> {
        body["reviewPages"]
            .as_array()
            .expect("reviewPages is a list")
            .iter()
            .filter(|row| row["seriesId"] == series_id.to_string())
            .map(|row| {
                (
                    row["pageId"].as_str().unwrap().to_string(),
                    row["openRegions"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let (status, _, body) = send(app.clone(), "GET", "/tlhub/api/jobs", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        ours(&body),
        vec![(pages[0].to_string(), 2), (pages[1].to_string(), 1)],
        "per page, overlapping causes once, settled regions and clean pages left out"
    );
    // The notification drawer's own endpoint (#421) answers the same rows.
    let (status, _, alone) = send(
        app.clone(),
        "GET",
        "/tlhub/api/jobs/review-pages",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ours(&alone), ours(&body));

    // A page notification names the page it is about, so the drawer can open it (#421): the
    // callback's own page when it is on the image, not the image's first page.
    let ctx =
        manga_backend::jobs::coordinator::notification_context(&pool, image_id, Some(pages[1]))
            .await;
    assert_eq!(ctx["pageId"], pages[1].to_string());
    assert_eq!(ctx["chapterId"], chapter_id.to_string());
    assert_eq!(ctx["pageNumber"], "2");
    assert_eq!(ctx["chapterNumber"], "3");
    let row = body["reviewPages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["pageId"] == pages[0].to_string())
        .unwrap();
    assert_eq!(row["pageNumber"], 1);
    assert_eq!(row["chapterNumber"], 3.0);
    assert!(
        !row.to_string().contains("あいうえお"),
        "locations and counts, never page text"
    );
    // Which regions, and what each needs, so the drawer can redo them and tell new work from old.
    let mut kinds: Vec<(String, String)> = row["regions"]
        .as_array()
        .expect("regions is a list")
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap().to_string(),
                r["kind"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    kinds.sort();
    let mut expected = vec![
        (region_ids[0].to_string(), "qa".to_string()),
        (region_ids[1].to_string(), "cleanup".to_string()),
    ];
    expected.sort();
    assert_eq!(
        kinds, expected,
        "a QA verdict is named before a failed translation"
    );

    // Settling the last open region on page 2 drops its row; page 1 keeps its count.
    sqlx::query("UPDATE ocr_regions SET qa_status = 'rejected' WHERE id = $1")
        .bind(region_ids[4])
        .execute(&pool)
        .await
        .unwrap();
    let (_, _, body) = send(app.clone(), "GET", "/tlhub/api/jobs", Some(&token), None).await;
    assert_eq!(ours(&body), vec![(pages[0].to_string(), 2)]);

    let _ = sqlx::query("DELETE FROM ocr_regions WHERE page_id = ANY($1)")
        .bind(&pages)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM pages WHERE id = ANY($1)")
        .bind(&pages)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM images WHERE id = $1")
        .bind(image_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE id = $1")
        .bind(chapter_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}

/// Refusal plan §4: "Resolve chapter → series → global Settings → environment default → none",
/// for the refusal list too. A chapter's own list wins, then the series'; a saved empty list at
/// either level means none, even when System Settings has one; null hands the choice back up.
#[tokio::test]
async fn chapter_and_series_refusal_lists_win_over_settings() {
    let Some((app, pool, jwt, _redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let (token, email) = probe_user(&pool, &jwt, "admin").await;

    let (status, _, series) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__alt-e2e-overrides-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
                "tlRefusalFallbackModels": [" series-alt-b ", "series-alt-a", "series-alt-b", ""],
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{series}");
    assert_eq!(
        series["tlRefusalFallbackModels"],
        json!(["series-alt-b", "series-alt-a"]),
        "trimmed, de-duplicated, blanks dropped, order kept"
    );
    let series_id = series["id"].as_str().unwrap().to_string();

    // Chapter 1 inherits the series; chapter 2 names its own; chapter 3 says none.
    let mut chapters = Vec::new();
    for (number, list) in [
        (1.0, serde_json::Value::Null),
        (2.0, json!(["chapter-alt"])),
        (3.0, json!([])),
    ] {
        let (status, _, chapter) = send(
            app.clone(),
            "POST",
            &format!("/tlhub/api/series/{series_id}/chapters"),
            Some(&token),
            Some(json!({ "chapterNumber": number, "tlRefusalFallbackModels": list }).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chapter}");
        assert_eq!(chapter["tlRefusalFallbackModels"], list);
        chapters.push(Uuid::parse_str(chapter["id"].as_str().unwrap()).unwrap());
    }

    let expected = [
        json!(["series-alt-b", "series-alt-a"]),
        json!(["chapter-alt"]),
        json!([]),
    ];
    let mut images = Vec::new();
    for (chapter_id, expected) in chapters.iter().zip(&expected) {
        let image_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
             VALUES ($1, now(), 'alt.png', $2, $3, 64, 64)",
        )
        .bind(image_id)
        .bind(format!("originals/alt-{image_id}.png"))
        .bind(format!("alt-{image_id}"))
        .execute(&pool)
        .await
        .unwrap();
        let page_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)",
        )
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
        images.push(image_id);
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
        let raw: String = sqlx::query_scalar("SELECT payload FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            &payload["tlRefusalFallbackModels"], expected,
            "job snapshot"
        );
        // The inspectors read the same decision off the chapter.
        let (_, _, chapter) = send(
            app.clone(),
            "GET",
            &format!("/tlhub/api/series/chapters/{chapter_id}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(&chapter["resolvedTlRefusalFallbackModels"], expected);
    }

    // Saving chapter 2 with null hands the choice back to the series.
    let (status, _, cleared) = send(
        app.clone(),
        "PUT",
        &format!("/tlhub/api/series/chapters/{}", chapters[1]),
        Some(&token),
        Some(json!({ "chapterNumber": 2.0, "tlRefusalFallbackModels": null }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["tlRefusalFallbackModels"], serde_json::Value::Null);
    assert_eq!(
        cleared["resolvedTlRefusalFallbackModels"],
        json!(["series-alt-b", "series-alt-a"])
    );

    // A move with keepSettings keeps the list chapter 1 inherited from its old series.
    let (status, _, other) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__alt-e2e-overrides-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(other["tlRefusalFallbackModels"], serde_json::Value::Null);
    let other_id = other["id"].as_str().unwrap().to_string();
    let (status, _, moved) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/series/chapters/{}/move", chapters[0]),
        Some(&token),
        Some(json!({ "seriesId": other_id, "keepSettings": true }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(
        moved["chapter"]["tlRefusalFallbackModels"],
        json!(["series-alt-b", "series-alt-a"])
    );

    // A chapter that inherited all the way to System Settings keeps that list too, when the series
    // it moves to has its own.
    let (status, _, inheriting) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/series/{other_id}/chapters"),
        Some(&token),
        Some(json!({ "chapterNumber": 9.0 }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inheriting}");
    let inheriting_id = inheriting["id"].as_str().unwrap().to_string();
    chapters.push(Uuid::parse_str(&inheriting_id).unwrap());
    assert_eq!(
        inheriting["tlRefusalFallbackModels"],
        serde_json::Value::Null
    );
    assert_ne!(
        inheriting["resolvedTlRefusalFallbackModels"],
        json!(["third-alt"])
    );
    let (status, _, third) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__alt-e2e-overrides-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
                "tlRefusalFallbackModels": ["third-alt"],
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{third}");
    let third_id = third["id"].as_str().unwrap().to_string();
    let (status, _, moved) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/series/chapters/{inheriting_id}/move"),
        Some(&token),
        Some(json!({ "seriesId": third_id, "keepSettings": true }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    // Pinned, not handed to the new series. The exact list is System Settings' at the time of the
    // move, which another test in this binary may be editing concurrently, so compare loosely.
    let pinned = &moved["chapter"]["tlRefusalFallbackModels"];
    assert!(pinned.is_array(), "pinned on the chapter: {pinned}");
    assert_ne!(pinned, &json!(["third-alt"]));

    let _ = sqlx::query("DELETE FROM jobs WHERE image_id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM pages WHERE image_id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM images WHERE id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE id = ANY($1)")
        .bind(&chapters)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = ANY($1::uuid[])")
        .bind(vec![series_id.clone(), other_id.clone(), third_id.clone()])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}

/// Model sync (#441): the per-stage fallback lists resolve chapter, then series, then the saved
/// Settings list of the resolved provider, reach each job snapshot, and survive a save from a
/// client that does not send them.
#[tokio::test]
async fn fallback_lists_resolve_per_stage_and_reach_jobs() {
    use manga_backend::settings::{OCR_FALLBACK_MODELS, TL_FALLBACK_MODELS};
    let Some((app, pool, jwt, _redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    const FB_OCR: &str = "__fb-e2e-ocr";
    const FB_TL: &str = "__fb-e2e-tl";
    let keys = vec![
        model_list_key(OCR_FALLBACK_MODELS, FB_OCR),
        model_list_key(TL_FALLBACK_MODELS, FB_TL),
    ];
    let saved = snapshot(&pool, &keys).await;
    save_model_list(&pool, OCR_FALLBACK_MODELS, FB_OCR, &["set-ocr".into()])
        .await
        .unwrap();
    save_model_list(&pool, TL_FALLBACK_MODELS, FB_TL, &["set-tl".into()])
        .await
        .unwrap();
    let (token, email) = probe_user(&pool, &jwt, "admin").await;

    let (status, _, series) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__fb-e2e-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
                "ocrProvider": FB_OCR, "ocrModel": "ocr-p",
                "tlProvider": FB_TL, "tlModel": "tl-p",
                "fallbackModels": {"tl": [" series-a ", "series-b", "series-a", ""], "qaLlm": []},
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{series}");
    assert_eq!(
        series["fallbackModels"],
        json!({"tl": ["series-a", "series-b"], "qaLlm": []}),
        "trimmed, de-duplicated, blanks dropped; stages left out inherit"
    );
    let series_id = series["id"].as_str().unwrap().to_string();

    // Chapter 1 inherits; chapter 2 names its own translation list.
    let mut chapters = Vec::new();
    for (number, lists) in [
        (1.0, serde_json::Value::Null),
        (2.0, json!({"tl": ["ch-a"]})),
    ] {
        let (status, _, chapter) = send(
            app.clone(),
            "POST",
            &format!("/tlhub/api/series/{series_id}/chapters"),
            Some(&token),
            Some(json!({ "chapterNumber": number, "fallbackModels": lists }).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chapter}");
        chapters.push(Uuid::parse_str(chapter["id"].as_str().unwrap()).unwrap());
    }

    let mut images = Vec::new();
    for (chapter_id, tl_list) in chapters
        .iter()
        .zip([json!(["series-a", "series-b"]), json!(["ch-a"])])
    {
        let image_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
             VALUES ($1, now(), 'fb.png', $2, $3, 64, 64)",
        )
        .bind(image_id)
        .bind(format!("originals/fb-{image_id}.png"))
        .bind(format!("fb-{image_id}"))
        .execute(&pool)
        .await
        .unwrap();
        let page_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)",
        )
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .unwrap();
        images.push(image_id);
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
        let raw: String = sqlx::query_scalar("SELECT payload FROM jobs WHERE id = $1")
            .bind(&job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(payload["tlModelList"], tl_list, "translation list snapshot");
        assert_eq!(
            payload["ocrFallbackModels"],
            json!(["set-ocr"]),
            "no override anywhere: the Settings list of the resolved OCR provider"
        );
        assert_eq!(
            payload["qaLlmFallbackModels"],
            json!([]),
            "the series says none"
        );
        assert!(payload["qaVlmFallbackModels"].is_array());

        let (_, _, chapter) = send(
            app.clone(),
            "GET",
            &format!("/tlhub/api/series/chapters/{chapter_id}"),
            Some(&token),
            None,
        )
        .await;
        assert_eq!(chapter["resolvedFallbackModels"]["tl"], tl_list);
        assert_eq!(chapter["resolvedFallbackModels"]["ocr"], json!(["set-ocr"]));
    }

    // A save that leaves the field out keeps the chapter's lists; null hands them back.
    let (status, _, kept) = send(
        app.clone(),
        "PUT",
        &format!("/tlhub/api/series/chapters/{}", chapters[1]),
        Some(&token),
        Some(json!({ "chapterNumber": 2.0, "title": "renamed" }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["fallbackModels"], json!({"tl": ["ch-a"]}));
    let (status, _, cleared) = send(
        app.clone(),
        "PUT",
        &format!("/tlhub/api/series/chapters/{}", chapters[1]),
        Some(&token),
        Some(json!({ "chapterNumber": 2.0, "fallbackModels": null }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared["fallbackModels"], serde_json::Value::Null);
    assert_eq!(
        cleared["resolvedFallbackModels"]["tl"],
        json!(["series-a", "series-b"])
    );

    // A move with keepSettings keeps the list chapter 1 inherited from its old series.
    let (status, _, other) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__fb-e2e-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
                "ocrProvider": FB_OCR,
                "tlProvider": FB_TL,
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{other}");
    let other_id = other["id"].as_str().unwrap().to_string();
    let (status, _, moved) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/series/chapters/{}/move", chapters[0]),
        Some(&token),
        Some(json!({ "seriesId": other_id, "keepSettings": true }).to_string()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    // Translation is pinned: the new series resolves to the Settings list instead. OCR resolves to
    // the Settings list in both. Text QA is [] in the old series and, with no seed in this suite's
    // environment, the global list is empty too, unless another test saved one meanwhile.
    let pinned = &moved["chapter"]["fallbackModels"];
    assert_eq!(pinned["tl"], json!(["series-a", "series-b"]), "{pinned}");
    assert!(pinned.get("ocr").is_none(), "{pinned}");

    restore(&pool, &saved).await;
    let _ = sqlx::query("DELETE FROM jobs WHERE image_id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM pages WHERE image_id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM images WHERE id = ANY($1)")
        .bind(&images)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE id = ANY($1)")
        .bind(&chapters)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = ANY($1::uuid[])")
        .bind(vec![series_id.clone(), other_id.clone()])
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}

/// Model sync (#440): a model the live catalog leaves out is noted (and handed to the worker), and
/// once missing for two days its fallback takes its place in Settings, a series and a chapter. A
/// model with no fallback left is kept and reported, and a model that comes back is forgotten.
#[tokio::test]
async fn retired_models_are_replaced_by_their_fallbacks() {
    use manga_backend::model_sync::{
        CHECK_REPORT_KEY, LIVE_MODELS_KEY, RETIRED_KEY, Trigger, check_models,
    };
    use manga_backend::settings::TL_FALLBACK_MODELS;
    let Some((app, pool, jwt, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    // The check reads and writes Redis; this suite's state runs without it.
    let mut state = state;
    let addr = std::env::var("REDIS_TEST_ADDR").unwrap();
    let (host, port) = addr.split_once(':').unwrap();
    state.redis = Some(std::sync::Arc::new(
        manga_backend::redis_service::RedisService::connect(host, port.parse().unwrap())
            .await
            .unwrap(),
    ));
    const P: &str = "__ms-e2e";
    let keys = vec![
        model_list_key(TL_FALLBACK_MODELS, P),
        model_list_key(TL_REFUSAL_FALLBACK_MODELS, P),
    ];
    let saved = snapshot(&pool, &keys).await;
    let redis_saved: Vec<(&str, Option<String>)> = {
        let mut out = Vec::new();
        for key in [LIVE_MODELS_KEY, RETIRED_KEY, CHECK_REPORT_KEY] {
            out.push((key, redis.get(key).await.unwrap()));
        }
        out
    };
    let _ = sqlx::query("DELETE FROM model_tombstones WHERE provider = $1")
        .bind(P)
        .execute(&pool)
        .await;
    // Left behind by an earlier run that failed: they would name the same models.
    let _ = sqlx::query(
        "DELETE FROM chapters WHERE series_id IN (SELECT id FROM series WHERE title LIKE '\\_\\_ms-e2e-%')",
    )
    .execute(&pool)
    .await;
    let _ = sqlx::query("DELETE FROM series WHERE title LIKE '\\_\\_ms-e2e-%'")
        .execute(&pool)
        .await;
    let set_live = |ids: Vec<&'static str>| {
        let redis = &redis;
        async move {
            let value = json!({ P: { "fetchedAt": chrono::Utc::now().to_rfc3339(), "ids": ids } });
            redis
                .set(LIVE_MODELS_KEY, &value.to_string())
                .await
                .unwrap();
        }
    };
    set_live(vec!["ms-next", "ms-other", "ms-series-next"]).await;
    save_model_list(
        &pool,
        TL_FALLBACK_MODELS,
        P,
        &["ms-dead".into(), "ms-other".into()],
    )
    .await
    .unwrap();
    let (token, email) = probe_user(&pool, &jwt, "admin").await;

    let (status, _, series) = send(
        app.clone(),
        "POST",
        "/tlhub/api/series",
        Some(&token),
        Some(
            json!({
                "title": format!("__ms-e2e-{}", Uuid::new_v4()),
                "originalLanguage": "ja",
                "readingDirection": "rightToLeft",
                "ocrProvider": P, "ocrModel": "ms-dead-ocr",
                "tlProvider": P, "tlModel": "ms-dead",
                "tlRefusalFallbackModels": ["ms-dead", "ms-other"],
                "fallbackModels": {"tl": ["ms-dead2", "ms-series-next"], "ocr": []},
            })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{series}");
    let series_id: Uuid = series["id"].as_str().unwrap().parse().unwrap();
    let (status, _, chapter) = send(
        app.clone(),
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters"),
        Some(&token),
        Some(
            json!({ "chapterNumber": 1.0, "tlModel": "ms-dead",
                    "fallbackModels": {"tl": ["ms-other"]} })
            .to_string(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{chapter}");
    let chapter_id: Uuid = chapter["id"].as_str().unwrap().parse().unwrap();

    // First check: noted and handed to the worker, nothing changed yet.
    let report = check_models(&state, Trigger::Background).await;
    let missing: Vec<String> = report["newlyMissing"]
        .as_array()
        .unwrap_or_else(|| panic!("{report}"))
        .iter()
        .filter(|m| m["provider"] == P)
        .map(|m| m["model"].as_str().unwrap().to_string())
        .collect();
    for model in ["ms-dead", "ms-dead2", "ms-dead-ocr"] {
        assert!(missing.contains(&model.to_string()), "{report}");
    }
    let retired: serde_json::Value =
        serde_json::from_str(&redis.get(RETIRED_KEY).await.unwrap().unwrap()).unwrap();
    assert!(retired[P]["ms-dead"]["retiredAt"].is_null(), "{retired}");
    let tl_model: Option<String> = sqlx::query_scalar("SELECT tl_model FROM series WHERE id = $1")
        .bind(series_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        tl_model.as_deref(),
        Some("ms-dead"),
        "nothing changes before two days"
    );

    // Two days later, still missing: retired and cleaned up.
    sqlx::query(
        "UPDATE model_tombstones SET first_missing_at = now() - interval '49 hours' \
         WHERE provider = $1",
    )
    .bind(P)
    .execute(&pool)
    .await
    .unwrap();
    set_live(vec!["ms-next", "ms-other", "ms-series-next"]).await;
    let report = check_models(&state, Trigger::Background).await;
    let actions = report["actions"].as_array().unwrap();
    let needs = actions
        .iter()
        .find(|a| a["kind"] == "needsModel" && a["model"] == "ms-dead-ocr")
        .unwrap_or_else(|| panic!("no fallback, so the OCR model is reported: {report}"));
    assert_eq!(needs["use"]["field"], "ocrModel");

    let row: (
        Option<String>,
        Option<String>,
        serde_json::Value,
        serde_json::Value,
    ) = sqlx::query_as(
        "SELECT tl_model, ocr_model, fallback_models, tl_refusal_fallback_models \
             FROM series WHERE id = $1",
    )
    .bind(series_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        row.0.as_deref(),
        Some("ms-series-next"),
        "next live entry moved up"
    );
    assert_eq!(
        row.1.as_deref(),
        Some("ms-dead-ocr"),
        "no fallback: left as it is"
    );
    assert_eq!(
        row.2,
        json!({"tl": [], "ocr": []}),
        "dead and promoted entries leave the list"
    );
    assert_eq!(row.3, json!(["ms-other"]));
    let chapter_row: (Option<String>, serde_json::Value) =
        sqlx::query_as("SELECT tl_model, fallback_models FROM chapters WHERE id = $1")
            .bind(chapter_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(chapter_row.0.as_deref(), Some("ms-other"));
    assert_eq!(chapter_row.1, json!({"tl": []}));
    assert_eq!(
        model_list_setting(&pool, TL_FALLBACK_MODELS, P, "", &[]).await,
        vec!["ms-other".to_string()],
        "the Settings list for the provider loses the dead entry"
    );
    let retired: serde_json::Value =
        serde_json::from_str(&redis.get(RETIRED_KEY).await.unwrap().unwrap()).unwrap();
    assert!(retired[P]["ms-dead"]["retiredAt"].is_string(), "{retired}");

    // A second run changes nothing more.
    let report = check_models(&state, Trigger::Background).await;
    assert!(
        report["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["kind"] == "needsModel" || a["provider"] != P),
        "{report}"
    );

    // The status view lists where the remaining one is named.
    let (status, _, view) = send(
        app.clone(),
        "GET",
        "/tlhub/api/settings/models",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{view}");
    let ocr = view["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["provider"] == P && m["model"] == "ms-dead-ocr")
        .unwrap_or_else(|| panic!("{view}"));
    assert!(
        ocr["uses"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["seriesId"] == series_id.to_string() && u["field"] == "ocrModel"),
        "{ocr}"
    );

    // A model that comes back is forgotten.
    set_live(vec!["ms-dead-ocr", "ms-other", "ms-series-next"]).await;
    let report = check_models(&state, Trigger::Background).await;
    assert!(
        report["returned"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["provider"] == P && m["model"] == "ms-dead-ocr"),
        "{report}"
    );

    restore(&pool, &saved).await;
    for (key, value) in redis_saved {
        match value {
            Some(value) => redis.set(key, &value).await.unwrap(),
            None => {
                redis.delete(key).await.unwrap();
            }
        }
    }
    let _ = sqlx::query("DELETE FROM model_tombstones WHERE provider = $1")
        .bind(P)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM chapters WHERE id = $1")
        .bind(chapter_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}
