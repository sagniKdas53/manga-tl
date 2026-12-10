//! The guard in `common` is only worth something if it refuses, and if no suite goes round it.

mod common;

use manga_backend::config::DatabaseConfig;

/// The maintenance database on the same server is real and reachable, and is not marked.
#[tokio::test]
async fn a_database_that_is_not_marked_is_refused() {
    let Ok(url) = std::env::var("SPRING_DATASOURCE_URL") else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let rest = url.strip_prefix("jdbc:postgresql://").expect("jdbc url");
    let (hostport, _) = rest.split_once('/').expect("database name");
    let (host, port) = hostport.split_once(':').expect("port");
    let config = DatabaseConfig {
        host: host.into(),
        port: port.parse().expect("numeric port"),
        name: "postgres".into(),
        user: std::env::var("SPRING_DATASOURCE_USERNAME").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("SPRING_DATASOURCE_PASSWORD").unwrap_or_default(),
    };
    let refused = tokio::spawn(async move { common::connect(&config).await.map(|_| ()) }).await;
    let panic = refused.expect_err("an unmarked database must not be handed to a test");
    let message = panic
        .into_panic()
        .downcast::<String>()
        .map(|m| *m)
        .unwrap_or_default();
    assert!(message.contains("not marked as disposable"), "{message}");
}

#[test]
fn no_suite_connects_round_the_guard() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    for entry in std::fs::read_dir(tests).expect("tests directory") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|e| e != "rs") || path.ends_with("test_guard.rs") {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("source");
        for direct in ["db::connect(", "PgPool::connect", "PgPoolOptions"] {
            assert!(
                !source.contains(direct),
                "{} uses {direct}: go through common::connect, which refuses a real database",
                path.display()
            );
        }
    }
}
