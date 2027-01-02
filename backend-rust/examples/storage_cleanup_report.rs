//! What the storage clean-up (#464) would delete on a stack, without deploying it. Reads only: the
//! database session is read-only, and storage is only listed.
//!
//!   cargo run --example storage_cleanup_report
//!
//! Reads the backend's own variables: SPRING_DATASOURCE_URL, SPRING_DATASOURCE_USERNAME,
//! SPRING_DATASOURCE_PASSWORD(_FILE), MINIO_ENDPOINT, MINIO_ACCESS_KEY and MINIO_SECRET_KEY(_FILE),
//! plus the STORAGE_CLEANUP_* settings.

use manga_backend::config::{DatabaseConfig, MinioConfig, parse_jdbc_url, resolve_credential};
use manga_backend::db::connect_options;
use manga_backend::minio::MinioService;
use manga_backend::storage_cleanup::{Options, report};

fn required(name: &str) -> String {
    let mut problems = Vec::new();
    resolve_credential(name, &mut problems).unwrap_or_else(|| panic!("{name} is not set"))
}

#[tokio::main]
async fn main() {
    let url = required("SPRING_DATASOURCE_URL");
    let (host, port, name) = parse_jdbc_url(&url).expect("jdbc:postgresql://HOST:PORT/DBNAME");
    let database = DatabaseConfig {
        host,
        port,
        name,
        user: required("SPRING_DATASOURCE_USERNAME"),
        password: required("SPRING_DATASOURCE_PASSWORD"),
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(connect_options(&database).options([("default_transaction_read_only", "on")]))
        .await
        .expect("database");
    let storage = MinioService::new(&MinioConfig {
        endpoint: required("MINIO_ENDPOINT"),
        external_url: None,
        access_key: Some(required("MINIO_ACCESS_KEY")),
        secret_key: Some(required("MINIO_SECRET_KEY")),
    });

    let plan = report(&pool, &storage, &Options::from_env())
        .await
        .expect("report");
    for line in plan.lines() {
        println!("{line}");
    }
    match plan.refused {
        Some(reason) => println!("A run would delete nothing: {reason}"),
        None => println!("A run would delete {} files now.", plan.delete.len()),
    }
}
