//! Cloning OCR data onto a duplicate upload (`clone::clone_ocr_data`). Needs only Postgres.
//! Skipped (prints "skipping") when SPRING_DATASOURCE_URL is unset.

use manga_backend::config::DatabaseConfig;
use manga_backend::db;
use uuid::Uuid;

async fn test_pool() -> Option<sqlx::PgPool> {
    let url = std::env::var("SPRING_DATASOURCE_URL").ok()?;
    let rest = url.strip_prefix("jdbc:postgresql://")?;
    let (hostport, name) = rest.split_once('/')?;
    let (host, port) = match hostport.split_once(':') {
        Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
        None => (hostport.to_string(), 5432),
    };
    let config = DatabaseConfig {
        host,
        port,
        name: name.to_string(),
        user: std::env::var("SPRING_DATASOURCE_USERNAME").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("SPRING_DATASOURCE_PASSWORD").unwrap_or_default(),
    };
    db::connect(&config).await.ok()
}

/// A series with one chapter, one page and an OCR layer. Returns (series, page).
async fn seed_page(pool: &sqlx::PgPool) -> (Uuid, Uuid) {
    let series_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO series (id, created_at, updated_at, title, reading_direction, original_language, source_language, target_language) \
         VALUES ($1, now(), now(), 'Clone test', 'rightToLeft', 'ja', 'ja', 'en')",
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
        "INSERT INTO images (id, created_at, filename, storage_path, hash, width, height) \
         VALUES ($1, now(), 'clone.png', 'originals/clone.png', $2, 200, 300)",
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
    sqlx::query(
        "INSERT INTO layers (id, type, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1, 'ocr', FALSE, 1, '{}'::jsonb, $2, now())",
    )
    .bind(Uuid::new_v4())
    .bind(page_id)
    .execute(pool)
    .await
    .expect("ocr layer");
    (series_id, page_id)
}

async fn drop_series(pool: &sqlx::PgPool, series_id: Uuid) {
    for sql in [
        "DELETE FROM layers WHERE page_id IN (SELECT p.id FROM pages p JOIN chapters c ON c.id = p.chapter_id WHERE c.series_id = $1)",
        "DELETE FROM ocr_regions WHERE page_id IN (SELECT p.id FROM pages p JOIN chapters c ON c.id = p.chapter_id WHERE c.series_id = $1)",
        "DELETE FROM pages WHERE chapter_id IN (SELECT id FROM chapters WHERE series_id = $1)",
        "DELETE FROM chapters WHERE series_id = $1",
        "DELETE FROM series WHERE id = $1",
    ] {
        let _ = sqlx::query(sql).bind(series_id).execute(pool).await;
    }
}

/// #268: the copy keeps each region's ownership provenance, so the debug view and the angle
/// check see the same OCR pieces on a duplicate upload as on its source.
#[tokio::test]
async fn a_cloned_region_keeps_its_ownership_provenance() {
    let Some(pool) = test_pool().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL not set");
        return;
    };
    let (source_series, source_page) = seed_page(&pool).await;
    let (target_series, target_page) = seed_page(&pool).await;
    let provenance = serde_json::json!({
        "pieces": [{"bbox": [10, 20, 30, 40], "angle": 90.0}],
        "ownerDecision": {"reason": "inside-bubble"}
    });
    let with = Uuid::new_v4();
    let without = Uuid::new_v4();
    for (id, value) in [(with, Some(provenance.clone())), (without, None)] {
        sqlx::query(
            "INSERT INTO ocr_regions (id, text, detected_language, bbox_x, bbox_y, bbox_w, bbox_h, page_id, \
               bubble_reading_order, qa_status, region_type, ownership_provenance) \
             VALUES ($1, 'あいう', 'ja', 10, 20, 30, 40, $2, 1, 'pending', 'speech', $3)",
        )
        .bind(id)
        .bind(source_page)
        .bind(value)
        .execute(&pool)
        .await
        .expect("region");
    }

    let map = manga_backend::clone::clone_ocr_data(&pool, source_page, target_page).await;
    assert_eq!(map.len(), 2, "both regions are cloned");

    let copied: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT ownership_provenance FROM ocr_regions WHERE id = $1")
            .bind(map[&with])
            .fetch_one(&pool)
            .await
            .expect("cloned region");
    assert_eq!(copied, Some(provenance));
    let copied_none: Option<serde_json::Value> =
        sqlx::query_scalar("SELECT ownership_provenance FROM ocr_regions WHERE id = $1")
            .bind(map[&without])
            .fetch_one(&pool)
            .await
            .expect("cloned region");
    assert_eq!(
        copied_none, None,
        "a region without provenance stays without"
    );

    drop_series(&pool, source_series).await;
    drop_series(&pool, target_series).await;
    let _ = sqlx::query(
        "DELETE FROM images WHERE filename = 'clone.png' AND id NOT IN (SELECT image_id FROM pages)",
    )
    .execute(&pool)
    .await;
}
