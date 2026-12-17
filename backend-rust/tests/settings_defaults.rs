//! A fresh install has no settings rows and, as shipped, no model variables, so every model slot
//! was blank: the settings dialog showed nothing and `qaMode: auto` skipped QA without saying so.

mod common;

use std::sync::Arc;

use manga_backend::config::{Config, DatabaseConfig, MinioConfig, RedisConfig};
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::providers::ProviderConfigCache;
use manga_backend::redis_service::RedisService;
use manga_backend::settings::{PipelineDefaults, load_global_settings};
use manga_backend::state::AppState;
use uuid::Uuid;

const CATALOG_KEY: &str = "system:providers:config";
const KEYS: [&str; 9] = [
    "ocrProvider",
    "ocrModel",
    "tlProvider",
    "tlModel",
    "qaProvider",
    "qaLlmModel",
    "qaVlmModel",
    "qaMode",
    "refusalFields",
];
/// The default is deliberately not the first model listed.
const CATALOG: &str = r#"{"version":1,"providers":{
  "openrouter":{"priority":1,
    "models":{"tl":[{"id":"cat/first"},{"id":"cat/tl"}],"ocr":[{"id":"cat/ocr"}],
              "qaLLM":[{"id":"cat/llm"}],"qaVLM":[{"id":"cat/vlm"}]},
    "defaults":{"tl":"cat/tl","ocr":"cat/ocr","qaLLM":"cat/llm","qaVLM":"cat/vlm"}},
  "nvidia":{"priority":2,"models":{"tl":[{"id":"nv/tl"}]},"defaults":{"tl":"nv/tl"}}}}"#;

async fn app() -> Option<(sqlx::PgPool, Arc<RedisService>, AppState)> {
    let url = std::env::var("SPRING_DATASOURCE_URL").ok()?;
    let (hostport, name) = url.strip_prefix("jdbc:postgresql://")?.split_once('/')?;
    let (host, port) = hostport.split_once(':')?;
    let database = DatabaseConfig {
        host: host.into(),
        port: port.parse().ok()?,
        name: name.into(),
        user: std::env::var("SPRING_DATASOURCE_USERNAME").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("SPRING_DATASOURCE_PASSWORD").unwrap_or_default(),
    };
    let pool = common::connect(&database).await.ok()?;
    let addr = std::env::var("REDIS_TEST_ADDR").ok()?;
    let (redis_host, redis_port) = addr.split_once(':')?;
    let redis = Arc::new(
        RedisService::connect(redis_host, redis_port.parse().expect("numeric port"))
            .await
            .expect("redis connect"),
    );
    let minio = MinioConfig {
        endpoint: std::env::var("MINIO_TEST_ENDPOINT").ok()?,
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    };
    let config = Config {
        context_path: "/tlhub".into(),
        port: 0,
        development: true,
        database,
        jwt_secret: None,
        internal_api_token: None,
        jwt_expiration_ms: 3_600_000,
        self_hosted_admin: false,
        minio: minio.clone(),
        redis: RedisConfig {
            host: redis_host.into(),
            port: redis_port.parse().expect("numeric port"),
        },
    };
    let state = AppState::new(
        config,
        pool.clone(),
        JwtUtils::new("settings-defaults-secret-0123456789".into(), 3_600_000),
        MinioService::new(&minio),
        Some(redis.clone()),
    );
    Some((pool, redis, state))
}

/// No model variables, whatever the shell running the tests happens to export.
fn no_env() -> PipelineDefaults {
    PipelineDefaults {
        ocr_provider: String::new(),
        ocr_model: String::new(),
        ocr_model_list: Vec::new(),
        tl_provider: String::new(),
        tl_model: String::new(),
        tl_model_list: Vec::new(),
        qa_provider: String::new(),
        qa_llm_model: String::new(),
        qa_llm_model_list: Vec::new(),
        qa_vlm_model: String::new(),
        qa_vlm_model_list: Vec::new(),
        paddle_rec_model: String::new(),
        tl_refusal_fallback_models: Vec::new(),
        qa_vlm_fallback_models: Vec::new(),
        tl_fallback_model: String::new(),
    }
}

async fn save(pool: &sqlx::PgPool, key: &str, value: &str) {
    sqlx::query(
        "INSERT INTO system_settings (setting_key, setting_value, updated_at) VALUES ($1, $2, now()) \
         ON CONFLICT (setting_key) DO UPDATE SET setting_value = EXCLUDED.setting_value",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await
    .expect("save setting");
}

async fn forget(pool: &sqlx::PgPool) {
    sqlx::query("DELETE FROM system_settings WHERE setting_key = ANY($1)")
        .bind(&KEYS[..])
        .execute(pool)
        .await
        .expect("reset settings");
}

#[tokio::test]
async fn an_unset_model_takes_the_catalog_default_and_reaches_the_queued_job() {
    let Some((pool, redis, state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };
    forget(&pool).await;
    let previous = redis.get(CATALOG_KEY).await.ok().flatten();
    redis.set(CATALOG_KEY, CATALOG).await.expect("seed catalog");
    state.providers.reload(&redis).await;
    let load = |env: PipelineDefaults| {
        let (pool, providers) = (pool.clone(), state.providers.clone());
        async move { load_global_settings(&pool, &env, &providers).await }
    };

    let fresh = load(no_env()).await;
    assert_eq!(
        fresh.tl_model, "cat/tl",
        "the default, not the first listed"
    );
    assert_eq!(fresh.ocr_model, "cat/ocr");
    assert_eq!(fresh.qa_llm_model, "cat/llm");
    assert_eq!(fresh.qa_vlm_model, "cat/vlm");

    let mut env = no_env();
    env.tl_model = "env/tl".into();
    assert_eq!(
        load(env).await.tl_model,
        "env/tl",
        "the deployment's variable wins"
    );

    save(&pool, "tlModel", "saved/tl").await;
    assert_eq!(
        load(no_env()).await.tl_model,
        "saved/tl",
        "a saved choice wins"
    );
    save(&pool, "tlModel", "").await;
    assert_eq!(
        load(no_env()).await.tl_model,
        "cat/tl",
        "a blank row is not a choice"
    );

    forget(&pool).await;
    save(&pool, "tlProvider", "nvidia").await;
    assert_eq!(
        load(no_env()).await.tl_model,
        "nv/tl",
        "the default of the provider in force"
    );
    assert_eq!(
        load_global_settings(&pool, &no_env(), &ProviderConfigCache::new())
            .await
            .tl_model,
        "",
        "no catalog published yet leaves it blank"
    );

    // What the worker is actually told, with nothing saved at all.
    forget(&pool).await;
    let (series_id, chapter_id, image_id, page_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language) \
         VALUES ($1, now(), now(), 'Defaults E2E', 'rightToLeft', 'ja')",
    )
    .bind(series_id)
    .execute(&pool)
    .await
    .expect("series");
    sqlx::query(
        "INSERT INTO chapters (id, chapter_number, created_at, updated_at, use_context_memory, series_id) \
         VALUES ($1, 1, now(), now(), TRUE, $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .execute(&pool)
    .await
    .expect("chapter");
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'd.png', 'originals/d.png', $2, 64, 64)",
    )
    .bind(image_id)
    .bind(format!("{:0>64}", image_id.simple().to_string()))
    .execute(&pool)
    .await
    .expect("image");
    sqlx::query("INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1, 1, $2, $3)")
        .bind(page_id)
        .bind(chapter_id)
        .bind(image_id)
        .execute(&pool)
        .await
        .expect("page");
    manga_backend::jobs::coordinator::enqueue_job_with_ledger(
        &state,
        "translation",
        image_id,
        Some(page_id),
        Some(chapter_id),
        "normal",
        |_| {},
        None,
    )
    .await;
    let payload: String = sqlx::query_scalar("SELECT payload::text FROM jobs WHERE image_id = $1")
        .bind(image_id)
        .fetch_one(&pool)
        .await
        .expect("queued job");
    let job: serde_json::Value = serde_json::from_str(&payload).expect("payload json");
    assert_eq!(job["tlModel"], "cat/tl", "{job}");
    assert_eq!(job["qaVlmModel"], "cat/vlm", "{job}");
    assert_eq!(
        job["qaMode"], "vlm",
        "auto QA runs instead of being skipped: {job}"
    );
    assert_eq!(job["refusalFields"], false, "off by default: {job}");

    // Switched on in Settings, the next job queued carries it.
    save(&pool, "refusalFields", "true").await;
    manga_backend::jobs::coordinator::enqueue_job_with_ledger(
        &state,
        "translation",
        image_id,
        Some(page_id),
        Some(chapter_id),
        "normal",
        |_| {},
        None,
    )
    .await;
    let flags: Vec<String> = sqlx::query_scalar(
        "SELECT payload::jsonb ->> 'refusalFields' FROM jobs WHERE image_id = $1 ORDER BY created_at",
    )
    .bind(image_id)
    .fetch_all(&pool)
    .await
    .expect("queued jobs");
    assert_eq!(
        flags,
        ["false", "true"],
        "each job keeps the value it was queued with"
    );

    sqlx::query("DELETE FROM jobs WHERE image_id = $1")
        .bind(image_id)
        .execute(&pool)
        .await
        .expect("job cleanup");
    sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await
        .expect("series cleanup");
    forget(&pool).await;
    match previous {
        Some(blob) => {
            redis
                .set(CATALOG_KEY, &blob)
                .await
                .expect("restore catalog");
        }
        None => {
            redis.delete(CATALOG_KEY).await.expect("clear catalog");
        }
    }
}
