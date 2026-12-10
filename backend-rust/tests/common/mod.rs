//! Guard for the integration tests. They write and delete global state (settings rows, the provider
//! catalog key, queued jobs), so they only run against services set up to be thrown away.
//! `scripts/test-env.sh run` and CI mark theirs; nothing else should.

#![allow(dead_code)] // each test binary uses only the part it needs

use manga_backend::config::DatabaseConfig;
use manga_backend::db;

const DATABASE_MARK: &str = "disposable-test-database";
const SERVICES_VAR: &str = "TEST_SERVICES_DISPOSABLE";
const HOW: &str = "Run them with `backend-rust/scripts/test-env.sh run`.";

/// `db::connect`, refusing a database that is not marked disposable.
///
/// A refusal panics rather than returning an error: the suites turn a connection error into a skip,
/// and a skip reports "ok" while testing nothing.
pub async fn connect(config: &DatabaseConfig) -> Result<sqlx::PgPool, sqlx::Error> {
    let pool = db::connect(config).await?;
    let mark: Option<String> = sqlx::query_scalar(
        "SELECT shobj_description(oid, 'pg_database') FROM pg_database \
         WHERE datname = current_database()",
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        mark.as_deref() == Some(DATABASE_MARK),
        "refusing to run tests against database '{}' on {}:{}: it is not marked as disposable, \
         and these tests delete rows. {HOW}",
        config.name,
        config.host,
        config.port,
    );
    Ok(pool)
}

/// The same refusal for the suites that only touch Valkey or object storage, which have no database
/// to carry the mark.
pub fn assert_disposable_services() {
    assert!(
        std::env::var(SERVICES_VAR).as_deref() == Ok("1"),
        "refusing to run tests against services not declared disposable ({SERVICES_VAR}=1). {HOW}"
    );
}
