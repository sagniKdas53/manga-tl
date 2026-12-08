//! Import/export integration coverage: chapter ZIP import (fresh images enter the
//! pipeline), image-archive upload through POST /api/images, project restore, and the
//! export lifecycle endpoints (202/GONE/clear).
//!
//! Requires a REAL Postgres + Valkey + MinIO test container.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

use manga_backend::config::{DatabaseConfig, MinioConfig};
use manga_backend::db;
use manga_backend::jwt::JwtUtils;
use manga_backend::minio::MinioService;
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

async fn app() -> Option<(Router, sqlx::PgPool)> {
    app_with_storage(std::env::var("MINIO_TEST_ENDPOINT").ok()?).await
}

/// `app()` with its storage at `minio_endpoint`; an unreachable one makes every upload fail.
async fn app_with_storage(minio_endpoint: String) -> Option<(Router, sqlx::PgPool)> {
    if std::env::var("MINIO_TEST_ENDPOINT").is_err() || std::env::var("REDIS_TEST_ADDR").is_err() {
        return None;
    }
    let pool = db::connect(&db_config_from_env()?).await.ok()?;
    let minio = MinioConfig {
        endpoint: minio_endpoint,
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    };
    let storage = MinioService::new(&minio);
    storage.ensure_bucket().await;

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
        internal_api_token: Some("test-internal-token".into()),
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
        storage,
        None,
    );
    Some((manga_backend::routes::build_router(state), pool))
}

/// Minimal valid PNG built in-process.
fn png_bytes(colour: [u8; 3]) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(48, 48, |_, _| {
        image::Rgba([colour[0], colour[1], colour[2], 255])
    });
    let mut cursor = std::io::Cursor::new(Vec::new());
    img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    cursor.into_inner()
}

fn multipart(fields: &[(&str, String)], file_field: Option<(&str, &str, &[u8])>) -> Vec<u8> {
    let boundary = "__import_boundary__";
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    }
    if let Some((name, filename, bytes)) = file_field {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/zip\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

fn zip_of(entries: Vec<(String, Vec<u8>)>, project_json: Option<&str>) -> Vec<u8> {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options: zip::write::FileOptions<'_, '_, ()> =
        zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(name, options).unwrap();
        std::io::Write::write_all(&mut writer, &bytes).unwrap();
    }
    if let Some(project) = project_json {
        writer.start_file("project.json", options).unwrap();
        std::io::Write::write_all(&mut writer, project.as_bytes()).unwrap();
    }
    let cursor = writer.finish().unwrap();
    cursor.into_inner()
}

async fn probe_user(pool: &sqlx::PgPool) -> String {
    let email = format!("__impexp-{}@example.invalid", uuid::Uuid::new_v4());
    sqlx::query(
        "INSERT INTO users (id, created_at, display_name, email, password_hash, role) \
         VALUES (uuid_generate_v4(), now(), 'ImportExport', $1, 'x', 'translator')",
    )
    .bind(&email)
    .execute(pool)
    .await
    .expect("probe user");
    JwtUtils::new(SECRET.into(), 3_600_000)
        .generate_token(&email)
        .unwrap()
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    token: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, String, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("Authorization", format!("Bearer {token}"));
    if let Some(ct) = content_type {
        builder = builder.header("Content-Type", ct);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let ct = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, ct, bytes.to_vec())
}

async fn json_field(body: &[u8], field: &str) -> String {
    let parsed: serde_json::Value = serde_json::from_slice(body).unwrap();
    parsed[field].as_str().expect(field).to_string()
}

#[tokio::test]
async fn chapter_import_and_export_lifecycle() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };
    let token = probe_user(&pool).await;

    // Series to import into.
    let (status, _, body) = send(
        &app,
        "POST",
        "/tlhub/api/series",
        &token,
        Some("application/json"),
        br#"{"title":"ImpExp","readingDirection":"rightToLeft"}"#.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let series_id = json_field(&body, "id").await;

    // --- chapter import from an image archive ---
    let red = png_bytes([200, 10, 10]);
    let blue = png_bytes([10, 10, 200]);
    let archive = zip_of(
        vec![("002_b.png".into(), blue), ("001_a.png".into(), red)],
        None,
    );

    let body = multipart(
        &[("chapterNumber", "7".into()), ("title", "Imported".into())],
        Some(("file", "chapter.zip", &archive)),
    );
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&resp_body)
    );
    let chapter_id = json_field(&resp_body, "id").await;

    // Two pages created in alphabetical order, pipeline started for both.
    let page_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE chapter_id=$1")
        .bind(uuid::Uuid::parse_str(&chapter_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(page_count, 2);

    let pipeline_jobs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE type='panel-detection' AND payload LIKE '%' || (SELECT image_id FROM pages WHERE chapter_id=$1 AND page_number=1) || '%'")
            .bind(uuid::Uuid::parse_str(&chapter_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        pipeline_jobs >= 1,
        "first imported page must have entered the pipeline"
    );

    // #212: the importer owns the imported images. Job events go only to an image's owner, so
    // ownerless imports never reached the importer's queue until a reload.
    let owned_by_importer: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pages p JOIN images i ON i.id = p.image_id \
         JOIN users u ON u.id = i.created_by \
         WHERE p.chapter_id = $1 AND u.display_name = 'ImportExport'",
    )
    .bind(uuid::Uuid::parse_str(&chapter_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        owned_by_importer, 2,
        "every imported image must record the importing user as its owner"
    );

    // Duplicate chapter number conflicts with Java's exact message.
    let archive2 = zip_of(vec![("a.png".into(), png_bytes([5, 5, 5]))], None);
    let body = multipart(
        &[("chapterNumber", "7".into()), ("title", "Dup".into())],
        Some(("file", "chapter.zip", &archive2)),
    );
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(
        parsed["message"],
        "Chapter 7 already exists in this series."
    );

    // Archive without images is rejected and creates no chapter.
    let empty_archive = zip_of(vec![], None);
    let body = multipart(
        &[("chapterNumber", "9".into()), ("title", "Empty".into())],
        Some(("file", "empty.zip", &empty_archive)),
    );
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(parsed["message"], "Archive contains no valid image files.");

    // --- export lifecycle ---
    let (status, _, resp_body) = send(
        &app,
        "GET",
        &format!("/tlhub/api/series/chapters/{chapter_id}/export"),
        &token,
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(parsed["status"], "accepted");

    // Downloading an unknown export id reports GONE with the expiry message.
    let (status, _, resp_body) = send(
        &app,
        "GET",
        "/tlhub/api/series/chapters/exports/00000000-0000-0000-0000-000000000000/download",
        &token,
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::GONE);
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(
        parsed["message"],
        "Export expired, please re-export to download."
    );

    // Clear succeeds regardless.
    let (status, _, resp_body) = send(
        &app,
        "DELETE",
        &format!("/tlhub/api/series/chapters/{chapter_id}/exports"),
        &token,
        None,
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(parsed["message"], "Cleared exports for chapter");

    cleanup(&pool).await;
}

#[tokio::test]
async fn image_archive_upload_and_project_restore() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };
    let token = probe_user(&pool).await;

    let (_, _, body) = send(
        &app,
        "POST",
        "/tlhub/api/series",
        &token,
        Some("application/json"),
        br#"{"title":"ZipUp","readingDirection":"rightToLeft"}"#.to_vec(),
    )
    .await;
    let series_id = json_field(&body, "id").await;
    let (_, _, body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters"),
        &token,
        Some("application/json"),
        br#"{"chapterNumber":1}"#.to_vec(),
    )
    .await;
    let chapter_id = json_field(&body, "id").await;

    // --- Case B: plain image archive through POST /api/images ---
    let archive = zip_of(
        vec![
            ("b.png".into(), png_bytes([9, 90, 9])),
            ("a.png".into(), png_bytes([90, 9, 9])),
        ],
        None,
    );
    let body = multipart(
        &[("chapterId", chapter_id.clone())],
        Some(("file", "images.zip", &archive)),
    );
    let (status, _, resp_body) = send(
        &app,
        "POST",
        "/tlhub/api/images",
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&resp_body)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(parsed["status"], "zip_imported");

    let page_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE chapter_id=$1")
        .bind(uuid::Uuid::parse_str(&chapter_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(page_count, 2);

    // --- Case A: page-level project restore onto the next slot ---
    // F3: version 3 carries groups; the translation layer sits in one by the archive's own ids.
    let project = r#"{"schemaVersion":3,"layers":[{"id":"g-1","type":"group","visible":true,"zOrder":4,"metadataJson":{"layer_name":"Re-runs"},"elements":[]},{"id":"t-1","parentId":"g-1","type":"translation","targetLanguage":"en","visible":true,"zOrder":3,"elements":[{"text":"Restored text","font":"Comic Neue","size":18,"x":10,"y":12,"maxWidth":120,"maxHeight":40,"visible":true}]}]}"#;
    let project_zip = {
        let cursor = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(cursor);
        let options: zip::write::FileOptions<'_, '_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("original.png", options).unwrap();
        std::io::Write::write_all(&mut writer, &png_bytes([40, 40, 240])).unwrap();
        writer.start_file("project.json", options).unwrap();
        std::io::Write::write_all(&mut writer, project.as_bytes()).unwrap();
        let cursor = writer.finish().unwrap();
        cursor.into_inner()
    };

    let body = multipart(&[], Some(("file", "page.zip", &project_zip)));
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/chapters/{chapter_id}/import-project"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&resp_body)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(parsed["status"], "success");
    let restored_page_id = parsed["pageId"].as_str().unwrap();

    // Restored translation layer + element landed on the new page.
    let element_text: (Option<String>,) = sqlx::query_as(
        "SELECT le.text FROM layer_elements le JOIN layers l ON l.id=le.layer_id WHERE l.page_id=$1 AND l.type='translation' LIMIT 1",
    )
    .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(element_text.0.as_deref(), Some("Restored text"));
    let grouped: (Option<String>,) = sqlx::query_as(
        "SELECT g.metadata_json->>'layer_name' FROM layers l JOIN layers g ON g.id = l.parent_id \
         WHERE l.page_id = $1 AND l.type = 'translation'",
    )
    .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(grouped.0.as_deref(), Some("Re-runs"));

    // Restore a different original into the occupied slot through the upload route. The image
    // swap, layer replacement and revision increment must commit as one page replacement.
    let image_before: uuid::Uuid = sqlx::query_scalar("SELECT image_id FROM pages WHERE id = $1")
        .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    let replacement_zip = zip_of(
        vec![("original.png".into(), png_bytes([240, 40, 40]))],
        Some(project),
    );
    let body = multipart(
        &[
            ("chapterId", chapter_id.clone()),
            ("pageNumber", "3".to_owned()),
        ],
        Some(("file", "replacement.zip", &replacement_zip)),
    );
    let (status, _, replacement_body) = send(
        &app,
        "POST",
        "/tlhub/api/images",
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&replacement_body)
    );
    let replacement: serde_json::Value = serde_json::from_slice(&replacement_body).unwrap();
    assert_eq!(replacement["status"], "imported");
    let page_revision: i32 = sqlx::query_scalar("SELECT scene_revision FROM pages WHERE id = $1")
        .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(page_revision, 2);
    let image_after: uuid::Uuid = sqlx::query_scalar("SELECT image_id FROM pages WHERE id = $1")
        .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(image_after, image_before);
    let replacement_element_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM layer_elements le JOIN layers l ON l.id = le.layer_id WHERE l.page_id = $1",
    )
    .bind(uuid::Uuid::parse_str(restored_page_id).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(replacement_element_count, 1);

    // Tracker R7-D3: version 1 has no cleanup patches and is refused, not converted. F3: so is
    // version 2, with the converter named.
    for (version, fragment) in [
        (1, "no longer supported"),
        (2, "convert_project_v2_to_v3.py"),
        (4, "unsupported"),
    ] {
        let unsupported = zip_of(
            vec![("original.png".into(), png_bytes([40, 40, 240]))],
            Some(&format!(r#"{{"schemaVersion":{version},"layers":[]}}"#)),
        );
        let body = multipart(&[], Some(("file", "unsupported.zip", &unsupported)));
        let (status, _, body) = send(
            &app,
            "POST",
            &format!("/tlhub/api/chapters/{chapter_id}/import-project"),
            &token,
            Some("multipart/form-data; boundary=__import_boundary__"),
            body,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "schemaVersion {version}");
        assert!(
            String::from_utf8_lossy(&body).contains(fragment),
            "{}",
            String::from_utf8_lossy(&body)
        );
    }

    // --- Tracker R7: the Inpainting layer round-trips with its patches and edits ---
    let patch = png_bytes([10, 200, 90]);
    let mask = png_bytes([255, 255, 255]);
    let digest = |bytes: &[u8]| {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(bytes))
    };
    let (patch_sha, mask_sha) = (digest(&patch), digest(&mask));
    let foreign_region = uuid::Uuid::new_v4();
    let inpainting_project = format!(
        r##"{{"schemaVersion":3,"layers":[{{"type":"inpainting","visible":true,"zOrder":-1,"elements":[
            {{"x":14.5,"y":20,"maxWidth":90,"maxHeight":30,"visible":true,"opacity":0.4,"regionId":"{foreign_region}",
              "cleanupRef":{{"patchSha256":"{patch_sha}","patchByteLength":{},"maskSha256":"{mask_sha}","maskByteLength":{},
                             "generatorSha256":"{}","bounds":{{"x":10,"y":20,"width":60,"height":30}},"order":0}}}},
            {{"x":0,"y":0,"maxWidth":5,"maxHeight":5,"visible":true,
              "cleanupRef":{{"patchSha256":"{}","patchByteLength":1,"maskSha256":"{mask_sha}","maskByteLength":1,
                             "generatorSha256":"{}","bounds":{{"x":0,"y":0,"width":5,"height":5}},"order":1}}}}
        ]}},{{"type":"translation","targetLanguage":"en","visible":true,"zOrder":1,"elements":[
            {{"id":"plated","text":"Hi","x":24,"y":24,"maxWidth":20,"maxHeight":20,"visible":true,"regionId":"{foreign_region}",
              "backgroundColor":"#ff0000","maskPolygon":[[24,24],[44,24],[44,44],[24,44]]}}
        ]}}]}}"##,
        patch.len(),
        mask.len(),
        "0".repeat(64),
        "e".repeat(64),
        "0".repeat(64),
    );
    let archive = zip_of(
        vec![
            ("original.png".into(), png_bytes([40, 40, 240])),
            (format!("cleanup/{patch_sha}.png"), patch.clone()),
            (format!("cleanup/{mask_sha}.png"), mask.clone()),
        ],
        Some(&inpainting_project),
    );
    let body = multipart(&[], Some(("file", "inpainting.zip", &archive)));
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/chapters/{chapter_id}/import-project"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&resp_body)
    );
    let page_id = uuid::Uuid::parse_str(
        serde_json::from_slice::<serde_json::Value>(&resp_body).unwrap()["pageId"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let restored: Vec<RestoredPatch> = sqlx::query_as(
        "SELECT e.x, e.y, e.max_width, e.max_height, e.opacity, e.region_id, e.cleanup_ref \
         FROM layer_elements e JOIN layers l ON l.id = e.layer_id WHERE l.page_id = $1 AND l.type = 'inpainting' \
         ORDER BY (e.cleanup_ref->>'order')::int",
    )
    .bind(page_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        restored.len(),
        1,
        "the patch whose file is not in the archive is not restored, and the text's polygon is \
         not turned into one"
    );
    let (x, y, w, h, opacity, region, reference) = &restored[0];
    assert_eq!((*x, *y, *w, *h, *opacity), (14.5, 20.0, 90, 30, Some(0.4)));
    assert_eq!(
        *region, None,
        "another page's region id is not carried over"
    );
    assert_eq!(reference["patchSha256"], patch_sha.as_str());
    let storage = MinioService::new(&MinioConfig {
        endpoint: std::env::var("MINIO_TEST_ENDPOINT").unwrap(),
        external_url: None,
        access_key: Some("minioadmin".into()),
        secret_key: Some("minioadmin".into()),
    });
    for sha in [&patch_sha, &mask_sha] {
        assert!(
            storage
                .exists(&manga_backend::page_scene_builder::scene_asset_path(
                    page_id, sha
                ))
                .await,
            "the archive's cleanup file is stored under the new page"
        );
    }

    // G4: no region's text is drawn over a flat plate (2026-10-02), so a polygon on imported text
    // is not a plate to rebuild. It stays on the element, where the editor fits the text inside it.
    let text_polygon: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT e.mask_polygon FROM layer_elements e JOIN layers l ON l.id = e.layer_id \
         WHERE l.page_id = $1 AND l.type = 'translation'",
    )
    .bind(page_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        text_polygon,
        Some(serde_json::json!([[24, 24], [44, 24], [44, 44], [24, 44]]))
    );

    // #205: a chapter project archive (index.json + pages/NNN/) imports every page, in order.
    let chapter_uuid = uuid::Uuid::parse_str(&chapter_id).unwrap();
    let pages_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE chapter_id=$1")
        .bind(chapter_uuid)
        .fetch_one(&pool)
        .await
        .unwrap();
    let index = r#"{"format":"manga-tl/chapter-project","version":1,"chapter":{},"pages":[
        {"pageNumber":2,"project":"pages/002/project.json","original":"pages/002/original.png"},
        {"pageNumber":1,"project":"pages/001/project.json","original":"pages/001/original.png"}]}"#;
    let page_project = |n: u8| {
        format!(
            r#"{{"schemaVersion":3,"layers":[{{"id":"t","type":"translation","targetLanguage":"en","visible":true,"zOrder":1,"elements":[{{"text":"page {n}","x":1,"y":1,"maxWidth":10,"maxHeight":10,"visible":true}}]}}]}}"#
        )
        .into_bytes()
    };
    let chapter_zip = zip_of(
        vec![
            ("index.json".into(), index.as_bytes().to_vec()),
            ("pages/001/project.json".into(), page_project(1)),
            ("pages/001/original.png".into(), png_bytes([1, 2, 3])),
            ("pages/002/project.json".into(), page_project(2)),
            ("pages/002/original.png".into(), png_bytes([4, 5, 6])),
        ],
        None,
    );
    let body = multipart(&[], Some(("file", "chapter.zip", &chapter_zip)));
    let (status, _, resp_body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/chapters/{chapter_id}/import-project"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&resp_body)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&resp_body).unwrap();
    let page_ids = parsed["pageIds"].as_array().expect("pageIds").clone();
    assert_eq!(page_ids.len(), 2);
    for (i, page_id) in page_ids.iter().enumerate() {
        let (number, text): (i32, Option<String>) = sqlx::query_as(
            "SELECT p.page_number, le.text FROM pages p JOIN layers l ON l.page_id=p.id \
             JOIN layer_elements le ON le.layer_id=l.id WHERE p.id=$1",
        )
        .bind(uuid::Uuid::parse_str(page_id.as_str().unwrap()).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(number as i64, pages_before + 1 + i as i64);
        assert_eq!(text.as_deref(), Some(format!("page {}", i + 1).as_str()));
    }

    // A cleanup file whose bytes do not match its name makes the archive unreadable.
    let tampered = zip_of(
        vec![
            ("original.png".into(), png_bytes([40, 40, 240])),
            (format!("cleanup/{patch_sha}.png"), mask.clone()),
        ],
        Some(&inpainting_project),
    );
    let body = multipart(&[], Some(("file", "tampered.zip", &tampered)));
    let (status, _, _) = send(
        &app,
        "POST",
        &format!("/tlhub/api/chapters/{chapter_id}/import-project"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    cleanup(&pool).await;
}

/// `(x, y, max_width, max_height, opacity, region_id, cleanup_ref)` of an imported patch.
type RestoredPatch = (
    f64,
    f64,
    i32,
    i32,
    Option<f64>,
    Option<uuid::Uuid>,
    serde_json::Value,
);

async fn cleanup(pool: &sqlx::PgPool) {
    sqlx::query("DELETE FROM users WHERE email LIKE '__impexp-%'")
        .execute(pool)
        .await
        .ok();
}

/// Re-importing an archive after its chapter was deleted must still run the pipeline.
///
/// Deleting a chapter cascades to its pages but leaves the `images` rows behind, so the
/// second import matches every hash and takes the duplicate-image branch. That branch
/// hands off to `handle_duplicate_image_cloning`, which used to order a page lookup by a
/// column `pages` does not have: the query errored, `unwrap_or_default()` turned it into
/// an empty Vec, and the early return fired BEFORE the `start_pipeline` fallback. The
/// pages came back with no OCR and no translation, and nothing logged a failure.
///
/// This also pins the import order end-to-end: the entries are unpadded and out of order
/// in the archive, so a plain lexicographic sort would lay them out 1, 10, 2.
#[tokio::test]
async fn reimporting_a_deleted_chapter_still_enters_the_pipeline() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };

    let email = format!("__reimport-{}@example.invalid", uuid::Uuid::new_v4());
    sqlx::query(
        "INSERT INTO users (id, created_at, display_name, email, password_hash, role) \
         VALUES (uuid_generate_v4(), now(), 'Reimport', $1, 'x', 'admin')",
    )
    .bind(&email)
    .execute(&pool)
    .await
    .expect("probe user");
    let token = JwtUtils::new(SECRET.into(), 3_600_000)
        .generate_token(&email)
        .unwrap();

    let (status, _, body) = send(
        &app,
        "POST",
        "/tlhub/api/series",
        &token,
        Some("application/json"),
        br#"{"title":"ReimportProbe","readingDirection":"rightToLeft"}"#.to_vec(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let series_id = json_field(&body, "id").await;

    // Unpadded and shuffled, like the archives that exposed the ordering bug.
    let archive = zip_of(
        vec![
            ("10.png".into(), png_bytes([10, 90, 10])),
            ("2.png".into(), png_bytes([20, 90, 20])),
            ("1.png".into(), png_bytes([30, 90, 30])),
        ],
        None,
    );

    let import = |chapter_number: &str, title: &str| {
        multipart(
            &[
                ("chapterNumber", chapter_number.to_string()),
                ("title", title.to_string()),
            ],
            Some(("file", "chapter.zip", &archive)),
        )
    };

    // ---- first import: fresh images ----
    let (status, _, resp) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        import("41", "First"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&resp));
    let first_chapter = uuid::Uuid::parse_str(&json_field(&resp, "id").await).unwrap();

    let order: Vec<String> = sqlx::query_scalar(
        "SELECT i.filename FROM pages p JOIN images i ON i.id = p.image_id \
         WHERE p.chapter_id = $1 ORDER BY p.page_number",
    )
    .bind(first_chapter)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        order,
        ["1.png", "2.png", "10.png"],
        "unpadded names must import in reading order"
    );

    // ---- delete the chapter; its images rows survive ----
    let (status, _, resp) = send(
        &app,
        "DELETE",
        &format!("/tlhub/api/series/chapters/{first_chapter}"),
        &token,
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&resp));

    let surviving_images: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM images WHERE filename IN ('1.png','2.png','10.png') AND storage_path LIKE 'originals/%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        surviving_images >= 3,
        "the images rows must outlive the chapter — that is what makes the re-import a duplicate"
    );

    // ---- re-import the SAME bytes: every hash already exists ----
    let (status, _, resp) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        import("42", "Second"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&resp));
    let second_chapter = uuid::Uuid::parse_str(&json_field(&resp, "id").await).unwrap();

    let new_pages: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM pages WHERE chapter_id = $1 ORDER BY page_number")
            .bind(second_chapter)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(new_pages.len(), 3, "re-import must recreate every page");

    for page_id in &new_pages {
        let queued: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM jobs WHERE payload LIKE '%' || $1::text || '%'",
        )
        .bind(page_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(
            queued >= 1,
            "page {page_id} was re-imported onto a known image and never entered the pipeline"
        );
    }

    let _ = sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(uuid::Uuid::parse_str(&series_id).unwrap())
        .execute(&pool)
        .await;
    let _ = sqlx::query("DELETE FROM users WHERE email = $1")
        .bind(&email)
        .execute(&pool)
        .await;
}

/// #226: importing a ZIP from the library makes a one-shot: one `oneshot` series holding one
/// chapter, its pages owned by the importer, and a second chapter refused.
#[tokio::test]
async fn oneshot_import_makes_one_series_one_chapter() {
    let Some((app, pool)) = app().await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };
    let token = probe_user(&pool).await;
    // Fresh pixels each run: an image seen before takes the duplicate path and keeps its owner.
    let seed = uuid::Uuid::new_v4().into_bytes();
    let archive = zip_of(
        vec![
            ("p1.png".into(), png_bytes([seed[0], seed[1], seed[2]])),
            ("p2.png".into(), png_bytes([seed[3], seed[4], seed[5]])),
        ],
        None,
    );

    // No title: it defaults to the file name.
    let (status, _, body) = send(
        &app,
        "POST",
        "/tlhub/api/series/oneshots/import",
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        multipart(
            &[
                ("sourceLanguage", "ko".into()),
                ("readingDirection", "ltr".into()),
                ("tlModel", "probe/model".into()),
            ],
            Some(("file", "Oneshot Probe.zip", &archive)),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let created: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let series = &created["series"];
    let chapter = &created["chapter"];
    assert_eq!(series["kind"], "oneshot");
    assert_eq!(series["title"], "Oneshot Probe");
    assert_eq!(series["originalLanguage"], "ko");
    assert_eq!(series["readingDirection"], "ltr");
    assert_eq!(series["oneshotChapterId"], chapter["id"]);
    assert_eq!(chapter["seriesId"], series["id"]);
    assert_eq!(chapter["chapterNumber"], 1.0);
    assert_eq!(chapter["pageCount"], 2);
    // The overrides land on the chapter, not the one-shot series.
    assert_eq!(chapter["tlModel"], "probe/model");
    assert!(series["tlModel"].is_null());
    let series_id: uuid::Uuid = series["id"].as_str().unwrap().parse().unwrap();
    let chapter_id: uuid::Uuid = chapter["id"].as_str().unwrap().parse().unwrap();

    // The importer owns every image, so the queue receives the jobs live (#212).
    let unowned: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pages p JOIN images i ON i.id = p.image_id \
         WHERE p.chapter_id = $1 AND i.created_by IS DISTINCT FROM \
         (SELECT created_by FROM series WHERE id = $2)",
    )
    .bind(chapter_id)
    .bind(series_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(unowned, 0, "every imported image is owned by the importer");

    // A second chapter is refused by import.
    let (status, _, body) = send(
        &app,
        "POST",
        &format!("/tlhub/api/series/{series_id}/chapters/import"),
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        multipart(
            &[("chapterNumber", "2".into()), ("title", "Second".into())],
            Some(("file", "second.zip", &archive)),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        json_field(&body, "message").await,
        "A one-shot holds one chapter. Move it into a series first."
    );
    let chapters: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chapters WHERE series_id = $1")
        .bind(series_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(chapters, 1);

    sqlx::query("DELETE FROM series WHERE id = $1")
        .bind(series_id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool).await;
}

/// #226: a one-shot import that fails part-way leaves no series behind. The first page is a
/// duplicate (committed without an upload), the second needs an upload and storage is down.
#[tokio::test]
async fn failed_oneshot_import_leaves_no_series() {
    let Some((app, pool)) = app_with_storage("http://127.0.0.1:1".into()).await else {
        eprintln!("skipping: SPRING_DATASOURCE_URL/REDIS_TEST_ADDR/MINIO_TEST_ENDPOINT not set");
        return;
    };
    let token = probe_user(&pool).await;
    let known_seed = uuid::Uuid::new_v4().into_bytes();
    let known = png_bytes([known_seed[0], known_seed[1], known_seed[2]]);
    let known_hash = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(&known))
    };
    let known_image = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO images (id, created_at, filename, storage_path, hash) \
         VALUES ($1, now(), 'known.png', 'originals/known.png', $2)",
    )
    .bind(known_image)
    .bind(&known_hash)
    .execute(&pool)
    .await
    .unwrap();
    let title = format!("Failing Oneshot {}", uuid::Uuid::new_v4());
    let seed = uuid::Uuid::new_v4().into_bytes();
    let archive = zip_of(
        vec![
            ("p1.png".into(), known),
            ("p2.png".into(), png_bytes([seed[0], seed[1], seed[2]])),
        ],
        None,
    );

    let (status, _, body) = send(
        &app,
        "POST",
        "/tlhub/api/series/oneshots/import",
        &token,
        Some("multipart/form-data; boundary=__import_boundary__"),
        multipart(
            &[("title", title.clone())],
            Some(("file", "x.zip", &archive)),
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(json_field(&body, "message").await.contains("upload failed"));

    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM series WHERE title = $1")
        .bind(&title)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "the failed one-shot was removed");
    let pages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pages WHERE image_id = $1")
        .bind(known_image)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(pages, 0, "the committed first page went with it");

    sqlx::query("DELETE FROM images WHERE id = $1")
        .bind(known_image)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool).await;
}
