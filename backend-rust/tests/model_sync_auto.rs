//! Model sync's automatic choices: an empty fallback list fills with free models, "Sync models now"
//! replaces a withdrawn model at once, nothing paid is ever chosen, and the owner can turn it off.
//!
//! Its own binary because it switches the global translation provider, which other suites read.
//! Runs against REAL Postgres + Valkey, and puts every key it touches back.

mod common;

use axum::Router;
use serde_json::{Value, json};

use manga_backend::config::{DatabaseConfig, MinioConfig};
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
use manga_backend::model_sync::{
    AUTO_MODELS, CHECK_REPORT_KEY, LIVE_MODELS_KEY, RETIRED_KEY, Trigger, check_models, status,
};
use manga_backend::settings::{TL_FALLBACK_MODELS, model_list_key, save_model_list, save_setting};
use manga_backend::state::AppState;

const SECRET: &str = "test-secret-long-enough-for-hmac-signing-1234567890";
const CATALOG_KEY: &str = "system:providers:config";
/// A provider name no deployment uses.
const P: &str = "__auto-e2e";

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

async fn setting(pool: &sqlx::PgPool, key: &str) -> Option<String> {
    sqlx::query_scalar("SELECT setting_value FROM system_settings WHERE setting_key = $1")
        .bind(key)
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn forget_tombstones(pool: &sqlx::PgPool) {
    sqlx::query("DELETE FROM model_tombstones WHERE provider = $1")
        .bind(P)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_check_fills_empty_lists_and_replaces_withdrawn_models() {
    let Some((_app, pool, _jwt, redis, mut state)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR not set");
        return;
    };
    let addr = std::env::var("REDIS_TEST_ADDR").unwrap();
    let (host, port) = addr.split_once(':').unwrap();
    state.redis = Some(std::sync::Arc::new(
        manga_backend::redis_service::RedisService::connect(host, port.parse().unwrap())
            .await
            .unwrap(),
    ));
    let list_key = model_list_key(TL_FALLBACK_MODELS, P);
    let keys = ["tlProvider", "tlModel", AUTO_MODELS, list_key.as_str()];
    let mut saved = Vec::new();
    for key in keys {
        saved.push((key, setting(&pool, key).await));
    }
    let mut redis_saved = Vec::new();
    for key in [LIVE_MODELS_KEY, RETIRED_KEY, CHECK_REPORT_KEY, CATALOG_KEY] {
        redis_saved.push((key, redis.get(key).await.unwrap()));
    }
    forget_tombstones(&pool).await;

    // A paid model first, as in the real catalog, and a free one the provider has just dropped.
    let entry = |id: &str, free: bool| json!({ "id": id, "name": id, "free": free });
    let catalog = json!({ "providers": { P: { "models": { "tl": [
        entry("paid", false), entry("free-gone", true), entry("free-a", true),
        entry("free-b", true), entry("free-c", true), entry("free-d", true),
    ] } } } });
    redis.set(CATALOG_KEY, &catalog.to_string()).await.unwrap();
    state.providers.reload(&redis).await;
    let live = json!({ P: { "fetchedAt": chrono::Utc::now().to_rfc3339(),
                            "ids": ["paid", "free-a", "free-b", "free-c", "free-d"] } });
    redis.set(LIVE_MODELS_KEY, &live.to_string()).await.unwrap();
    save_setting(&pool, "tlProvider", P).await.unwrap();
    save_setting(&pool, "tlModel", "free-a").await.unwrap();
    save_model_list(&pool, TL_FALLBACK_MODELS, P, &[])
        .await
        .unwrap();

    // Turned off: an empty list is left empty.
    save_setting(&pool, AUTO_MODELS, "false").await.unwrap();
    check_models(&state, Trigger::Background).await;
    assert_eq!(setting(&pool, &list_key).await.as_deref(), Some("[]"));

    // On: three free models that are still served, without the stage's own model.
    save_setting(&pool, AUTO_MODELS, "true").await.unwrap();
    let report = check_models(&state, Trigger::Background).await;
    assert_eq!(
        setting(&pool, &list_key).await.as_deref(),
        Some(r#"["free-b","free-c","free-d"]"#),
        "{report}"
    );
    let filled = report["filled"].as_array().unwrap();
    assert!(
        filled.iter().any(|f| f["provider"] == P
            && f["use"]["field"] == "tlFallbackModels"
            && f["models"] == json!(["free-b", "free-c", "free-d"])),
        "{report}"
    );

    // A list with anything in it is the owner's, and is left alone.
    save_model_list(&pool, TL_FALLBACK_MODELS, P, &["paid".into()])
        .await
        .unwrap();
    check_models(&state, Trigger::Background).await;
    assert_eq!(
        setting(&pool, &list_key).await.as_deref(),
        Some(r#"["paid"]"#)
    );

    // Withdrawn: a background check waits, "Sync models now" does not. No fallback is left, so the
    // best free model is taken, never the paid one.
    save_setting(&pool, "tlModel", "free-gone").await.unwrap();
    save_model_list(&pool, TL_FALLBACK_MODELS, P, &[])
        .await
        .unwrap();
    save_setting(&pool, AUTO_MODELS, "false").await.unwrap();
    check_models(&state, Trigger::Manual).await;
    assert_eq!(
        setting(&pool, "tlModel").await.as_deref(),
        Some("free-gone"),
        "turned off: even a manual sync waits"
    );
    save_setting(&pool, AUTO_MODELS, "true").await.unwrap();
    check_models(&state, Trigger::Background).await;
    assert_eq!(
        setting(&pool, "tlModel").await.as_deref(),
        Some("free-gone")
    );
    save_model_list(&pool, TL_FALLBACK_MODELS, P, &[])
        .await
        .unwrap();
    let report = check_models(&state, Trigger::Manual).await;
    assert_eq!(
        setting(&pool, "tlModel").await.as_deref(),
        Some("free-a"),
        "{report}"
    );
    assert_eq!(
        setting(&pool, &list_key).await.as_deref(),
        Some(r#"["free-b","free-c","free-d"]"#),
        "the list is filled again around the new model"
    );

    // Replaced everywhere, so the status has nothing left to say about it.
    let view: Value = status(&state).await;
    assert!(
        !view["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["provider"] == P),
        "{view}"
    );

    forget_tombstones(&pool).await;
    for (key, value) in saved {
        match value {
            Some(value) => save_setting(&pool, key, &value).await.unwrap(),
            None => {
                sqlx::query("DELETE FROM system_settings WHERE setting_key = $1")
                    .bind(key)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }
    }
    for (key, value) in redis_saved {
        match value {
            Some(value) => redis.set(key, &value).await.unwrap(),
            None => {
                redis.delete(key).await.unwrap();
            }
        }
    }
}
