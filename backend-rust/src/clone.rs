//! PageService clone pipeline port: `cloneOcrData`, `cloneTranslationData`,
//! `createPageWithExistingImage`, and PageController's `handleDuplicateImageCloning`.
//!
//! When an image is uploaded a second time, its existing OCR/translation work can be
//! reused — but only when the source and target chapters resolve to the SAME provider/
//! model configuration. Otherwise the stale data would be regenerated under different
//! models, so the whole pipeline re-runs instead.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

use crate::models::{Chapter, Image, Layer, LayerElement, OcrRegion, Page};
use crate::state::AppState;

/// Java PageService.createPageAndImage minus the image INSERT (caller uploads bytes).
pub async fn create_image(
    pool: &PgPool,
    filename: &str,
    storage_path: &str,
    hash: &str,
    created_by: Option<Uuid>,
) -> Image {
    sqlx::query_as(
        "INSERT INTO images (id, created_at, filename, storage_path, hash, created_by) \
         VALUES ($1, now(), $2, $3, $4, $5) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(filename)
    .bind(storage_path)
    .bind(hash)
    .bind(created_by)
    .fetch_one(pool)
    .await
    .expect("image insert")
}

async fn max_page_number(pool: &PgPool, chapter_id: Uuid) -> i32 {
    sqlx::query_scalar("SELECT COALESCE(MAX(page_number), 0) FROM pages WHERE chapter_id = $1")
        .bind(chapter_id)
        .fetch_one(pool)
        .await
        .unwrap_or(0)
}

/// createPageWithExistingImage: clamp into [1, max+1], shift up on collision,
/// short-circuit when the slot already holds THIS image.
pub async fn create_page_with_existing_image(
    pool: &PgPool,
    chapter: &Chapter,
    image_id: Uuid,
    requested_number: i32,
) -> Page {
    let max_existing = max_page_number(pool, chapter.id).await;
    let safe = requested_number.clamp(1, max_existing + 1);

    let existing: Option<Page> =
        sqlx::query_as("SELECT * FROM pages WHERE chapter_id = $1 AND page_number = $2")
            .bind(chapter.id)
            .bind(safe)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();

    if let Some(existing_page) = &existing {
        if existing_page.image_id == image_id {
            return existing_page.clone();
        }
        shift_pages_up(pool, chapter.id, safe).await;
    }

    let page: Page = sqlx::query_as(
        "INSERT INTO pages (id, page_number, chapter_id, image_id) VALUES ($1,$2,$3,$4) RETURNING *",
    )
    .bind(Uuid::new_v4())
    .bind(safe)
    .bind(chapter.id)
    .bind(image_id)
    .fetch_one(pool)
    .await
    .expect("page insert");

    if safe == 1 {
        recalculate_chapter_cover(pool, chapter.id).await;
    }
    page
}

async fn shift_pages_up(pool: &PgPool, chapter_id: Uuid, starting_number: i32) {
    sqlx::query(
        "UPDATE pages SET page_number = page_number + 10000 \
         WHERE chapter_id = $1 AND page_number >= $2",
    )
    .bind(chapter_id)
    .bind(starting_number)
    .execute(pool)
    .await
    .expect("shift phase 1");
    sqlx::query(
        "UPDATE pages SET page_number = page_number - 9999 \
         WHERE chapter_id = $1 AND page_number > 10000",
    )
    .execute(pool)
    .await
    .expect("shift phase 2");
}

/// PageService.recalculateChapterCover parity plus its cascade into
/// recalculateSeriesCover (PageService.java:581). The original port dropped the
/// series step everywhere except chapter updates, so series covers stayed NULL
/// forever; one shared helper keeps the two statements from drifting again.
pub(crate) async fn recalculate_chapter_cover(pool: &PgPool, chapter_id: Uuid) {
    sqlx::query(
        "UPDATE chapters SET cover_image_id = COALESCE((\
             SELECT p.image_id FROM pages p WHERE p.chapter_id = $1 \
             ORDER BY p.page_number ASC LIMIT 1), NULL) \
         WHERE id = $1",
    )
    .bind(chapter_id)
    .execute(pool)
    .await
    .expect("chapter cover recalculation");
    let series_id: Option<Uuid> =
        sqlx::query_scalar("SELECT series_id FROM chapters WHERE id = $1")
            .bind(chapter_id)
            .fetch_optional(pool)
            .await
            .expect("chapter series lookup");
    if let Some(series_id) = series_id {
        recalculate_series_cover(pool, series_id).await;
    }
}

/// PageService.recalculateSeriesCover parity: cover of the lowest-numbered
/// chapter that HAS one (NULL when none do).
pub(crate) async fn recalculate_series_cover(pool: &PgPool, series_id: Uuid) {
    sqlx::query(
        "UPDATE series SET cover_image_id = COALESCE((\
             SELECT c.cover_image_id FROM chapters c \
             WHERE c.series_id = $1 AND c.cover_image_id IS NOT NULL \
             ORDER BY c.chapter_number ASC LIMIT 1), NULL) \
         WHERE id = $1",
    )
    .bind(series_id)
    .execute(pool)
    .await
    .expect("series cover recalculation");
}

/// ResolvedPipelineConfig for the duplicate-comparison (AUDIT-P1 task keys).
pub struct ResolvedPipelineConfig {
    pub ocr_provider: String,
    pub ocr_model: String,
    pub tl_provider: String,
    pub tl_model: String,
    pub qa_provider: String,
    pub qa_mode: String,
    /// The cleanup recipe: a cleanup patch made under another mode or halo switch is not this
    /// chapter's cleanup, so it is not reused.
    pub cleanup_mode: String,
    pub cleanup_halo_grow: bool,
}

pub async fn resolve_config_for_chapter(
    state: &AppState,
    chapter_id: Uuid,
) -> Option<ResolvedPipelineConfig> {
    use crate::resolve::resolve_model;
    use crate::settings::{PipelineDefaults, load_global_settings};

    let chapter: Chapter = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
        .bind(chapter_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()?;
    let series: Option<crate::models::Series> =
        sqlx::query_as("SELECT * FROM series WHERE id = $1")
            .bind(chapter.series_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
    // Java used a dummy series; None reads behave identically here.
    let (s_ocr_provider, s_ocr_model, s_tl_provider, s_tl_model, s_qa_provider, s_qa_mode) =
        match &series {
            Some(s) => (
                s.ocr_provider.as_deref(),
                s.ocr_model.as_deref(),
                s.tl_provider.as_deref(),
                s.tl_model.as_deref(),
                s.qa_provider.as_deref(),
                s.qa_mode.as_deref(),
            ),
            None => (None, None, None, None, None, None),
        };

    let defaults = PipelineDefaults::from_env();
    let settings = load_global_settings(&state.pool, &defaults, &state.providers).await;
    let empty: Option<&str> = None;

    let resolved_ocr_provider = resolve_model(
        chapter.ocr_provider.as_deref(),
        s_ocr_provider,
        &settings.ocr_provider,
    );
    let mut resolved_ocr_model = crate::resolve::resolve_model_with_check(
        state,
        chapter.ocr_model.as_deref(),
        s_ocr_model,
        &settings.ocr_model,
        &resolved_ocr_provider,
        "ocr",
    );
    if resolved_ocr_provider == "local" {
        resolved_ocr_model = crate::resolve::resolve_model_with_check(
            state,
            chapter.ocr_model.as_deref(),
            s_ocr_model,
            &settings.local_ocr_model,
            &resolved_ocr_provider,
            "ocr",
        );
    }
    let resolved_tl_provider = resolve_model(
        chapter.tl_provider.as_deref(),
        s_tl_provider,
        &settings.tl_provider,
    );
    let resolved_tl_model = crate::resolve::resolve_model_with_check(
        state,
        chapter.tl_model.as_deref(),
        s_tl_model,
        &settings.tl_model,
        &resolved_tl_provider,
        "tl",
    );
    let resolved_qa_provider = resolve_model(
        chapter.qa_provider.as_deref(),
        s_qa_provider,
        &settings.qa_provider,
    );
    let _resolved_qa_llm = crate::resolve::resolve_model_with_check(
        state,
        chapter.qa_llm_model.as_deref(),
        empty,
        &settings.qa_llm_model,
        &resolved_qa_provider,
        "qaLLM",
    );
    let resolved_qa_mode = resolve_model(chapter.qa_mode.as_deref(), s_qa_mode, &settings.qa_mode);
    // Chapter, then series, then System Settings, as the coordinator sends them on cleanup jobs.
    let resolved_cleanup_mode = crate::settings::cleanup_mode(&resolve_model(
        chapter.cleanup_mode.as_deref(),
        series.as_ref().and_then(|s| s.cleanup_mode.as_deref()),
        &settings.cleanup_mode,
    ));
    let resolved_cleanup_halo_grow = chapter
        .cleanup_halo_grow
        .or(series.as_ref().and_then(|s| s.cleanup_halo_grow))
        .unwrap_or(settings.cleanup_halo_grow);

    Some(ResolvedPipelineConfig {
        ocr_provider: resolved_ocr_provider,
        ocr_model: resolved_ocr_model,
        tl_provider: resolved_tl_provider,
        tl_model: resolved_tl_model,
        qa_provider: resolved_qa_provider,
        qa_mode: resolved_qa_mode,
        cleanup_mode: resolved_cleanup_mode,
        cleanup_halo_grow: resolved_cleanup_halo_grow,
    })
}

fn same(a: &str, b: &str) -> bool {
    a == b
}

/// Whether a duplicate page may take the source page's OCR. Its cleanup patches are copied along
/// with the OCR, so they must have been made the way this chapter would make them (the same cleanup
/// mode and halo switch); otherwise the page runs its own pipeline.
fn reuses_ocr(source: &ResolvedPipelineConfig, target: &ResolvedPipelineConfig) -> bool {
    same(&source.ocr_provider, &target.ocr_provider)
        && same(&source.ocr_model, &target.ocr_model)
        && same(&source.cleanup_mode, &target.cleanup_mode)
        && source.cleanup_halo_grow == target.cleanup_halo_grow
}

/// PageController.handleDuplicateImageCloning: reuse the best-matching source page's
/// OCR (and translation, when configs allow); otherwise run the full pipeline.
pub async fn handle_duplicate_image_cloning(
    state: &AppState,
    new_page_id: Uuid,
    image_id: Uuid,
    target_chapter: &Chapter,
) {
    // pages has NO created_at column: ordering by it made this query ERROR, and
    // unwrap_or_default() turned that into an empty Vec, so the is_empty() guard below
    // returned before any cloning OR the start_pipeline fallback could run. Every call
    // was a silent no-op. Order by page_number, which the table actually has.
    let pages: Vec<Page> =
        sqlx::query_as("SELECT * FROM pages WHERE image_id = $1 ORDER BY page_number ASC")
            .bind(image_id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
    if pages.is_empty() {
        return;
    }

    // Prefer a page whose cleanup ran (a clone of a clone may have none, and copying it would leave
    // the Japanese on the page), then same chapter (2), same series (1), anything (0); ties break
    // on id.
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct Affinity(bool, i32, Uuid);
    let target_series: Option<Uuid> =
        sqlx::query_scalar("SELECT series_id FROM chapters WHERE id = $1")
            .bind(target_chapter.id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();

    let mut candidates: Vec<(Affinity, &Page)> = Vec::new();
    for p in &pages {
        if p.id == new_page_id {
            continue;
        }
        let has_ocr_layer: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM layers WHERE page_id=$1 AND type ILIKE 'ocr')",
        )
        .bind(p.id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);
        if !has_ocr_layer {
            continue;
        }
        let chapter_of_page: Option<Chapter> =
            sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
                .bind(p.chapter_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
        let has_cleanup: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM ocr_regions WHERE page_id=$1 AND cleanup_patch_sha256 IS NOT NULL)",
        )
        .bind(p.id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);
        let affinity = match (&chapter_of_page, target_series) {
            (Some(ch), _) if ch.id == target_chapter.id => Affinity(has_cleanup, 2, p.id),
            (Some(ch), Some(series)) if ch.series_id == series => Affinity(has_cleanup, 1, p.id),
            _ => Affinity(has_cleanup, 0, p.id),
        };
        candidates.push((affinity, p));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0)); // reversed comparator

    let Some(source_page) = candidates.first().map(|(_, p)| *p) else {
        crate::jobs::coordinator::start_pipeline(
            state,
            image_id,
            Some(new_page_id),
            Some(target_chapter.id),
        )
        .await;
        return;
    };

    let Some(source_config) = resolve_config_for_chapter(state, source_page.chapter_id).await
    else {
        return;
    };
    let Some(target_config) = resolve_config_for_chapter(state, target_chapter.id).await else {
        return;
    };

    if !reuses_ocr(&source_config, &target_config) {
        crate::jobs::coordinator::start_pipeline(
            state,
            image_id,
            Some(new_page_id),
            Some(target_chapter.id),
        )
        .await;
        return;
    }

    let region_map = clone_ocr_data(&state.pool, source_page.id, new_page_id).await;
    // Before translation: both paths below render, and the render must draw the cleaned page.
    if let Err(err) = clone_cleanup_data(
        &state.pool,
        &state.storage,
        source_page.id,
        new_page_id,
        &region_map,
    )
    .await
    {
        tracing::error!("Cloned page {new_page_id} could not copy its cleanup: {err}");
    }

    let tl_matches = same(&source_config.tl_provider, &target_config.tl_provider)
        && same(&source_config.tl_model, &target_config.tl_model)
        && same(&source_config.qa_provider, &target_config.qa_provider)
        && same(&source_config.qa_mode, &target_config.qa_mode);

    if tl_matches {
        clone_translation_data(&state.pool, source_page.id, new_page_id, &region_map).await;
        // AUDIT-B24: a render needs the page's scene snapshot, and a bare `render` job (the pre-R1
        // shape) was refused by the worker three times. Marking the page edited hands it to the
        // debounced render, which snapshots what was just cloned and renders that — the same
        // path an editor edit takes.
        let dirtied = async {
            let mut tx = state.pool.begin().await?;
            crate::page_freshness::advance_page_revision(&mut tx, new_page_id).await?;
            tx.commit().await
        }
        .await;
        if let Err(err) = dirtied {
            tracing::error!("Cloned page {new_page_id} could not be marked for rendering: {err}");
        }
    } else {
        crate::jobs::coordinator::trigger_page_redo(
            state,
            new_page_id,
            "translation",
            Some(target_chapter.id),
        )
        .await
        .ok();
    }
}

/// CloneOcrData: copies regions (clearing TL/QA fields) and the newest complete OCR layer.
pub async fn clone_ocr_data(
    pool: &PgPool,
    source_page_id: Uuid,
    target_page_id: Uuid,
) -> HashMap<Uuid, Uuid> {
    let mut region_map = HashMap::new();

    let source_layers: Vec<Layer> = sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
        .bind(source_page_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    // Not filtered to visible: OCR layers are created hidden (2026-09-28), so "visible" no longer
    // marks the current pass. Older passes sit lower; region-redo overlays are skipped.
    let Some(source_ocr_layer) =
        crate::jobs::coordinator::latest_complete_layer(&source_layers, "ocr")
    else {
        return region_map;
    };

    let source_regions: Vec<OcrRegion> =
        sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1")
            .bind(source_page_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();

    for region in &source_regions {
        let cloned_id = Uuid::new_v4();
        let inserted = sqlx::query(
            "INSERT INTO ocr_regions (id, approved, background_color, bbox_x, bbox_y, bbox_w, bbox_h, \
             bubble_x, bubble_y, bubble_w, bubble_h, bubble_id, bubble_reading_order, confidence, detected_language, \
             detection_confidence, mask_polygon, ocr_score, panel_reading_order, qa_feedback, qa_score, qa_status, \
             region_type, rotation, safe_text_x, safe_text_y, safe_text_w, safe_text_h, text, \
             translated_text, translation_failed, translation_score, page_id, panel_id, \
             text_area_x, text_area_y, text_area_w, text_area_h, ownership_provenance) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28,$29, \
             NULL,FALSE,NULL,$30,$31,$32,$33,$34,$35,$36)",
        )
        .bind(cloned_id)
        .bind(false)
        .bind(&region.background_color)
        .bind(region.bbox_x)
        .bind(region.bbox_y)
        .bind(region.bbox_w)
        .bind(region.bbox_h)
        .bind(region.bubble_x)
        .bind(region.bubble_y)
        .bind(region.bubble_w)
        .bind(region.bubble_h)
        .bind(&region.bubble_id)
        .bind(region.bubble_reading_order)
        .bind(region.confidence)
        .bind(&region.detected_language)
        .bind(region.detection_confidence)
        .bind(&region.mask_polygon)
        .bind(region.ocr_score)
        .bind(region.panel_reading_order)
        .bind::<Option<String>>(None)
        .bind::<Option<f64>>(None)
        .bind("pending")
        .bind(&region.region_type)
        .bind(region.rotation)
        .bind(region.safe_text_x)
        .bind(region.safe_text_y)
        .bind(region.safe_text_w)
        .bind(region.safe_text_h)
        .bind(&region.text)
        .bind(target_page_id)
        .bind(region.panel_id)
        .bind(region.text_area_x)
        .bind(region.text_area_y)
        .bind(region.text_area_w)
        .bind(region.text_area_h)
        // Plain JSON about how the region was grouped, with no ids pointing back at the source
        // page. Without it the copy draws no OCR pieces and reads no grouping reason (#268).
        .bind(&region.ownership_provenance)
        .execute(pool)
        .await;
        if inserted.is_ok() {
            region_map.insert(region.id, cloned_id);
        }
    }

    // Clone the OCR layer itself.
    let cloned_layer_id = Uuid::new_v4();
    let created = sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,now())",
    )
    .bind(cloned_layer_id)
    .bind(&source_ocr_layer.layer_type)
    .bind(&source_ocr_layer.target_language)
    .bind(false)
    .bind(source_ocr_layer.z_order)
    .bind(&source_ocr_layer.metadata_json)
    .bind(target_page_id)
    .execute(pool)
    .await;
    if created.is_err() {
        return region_map;
    }

    let elements: Vec<LayerElement> = sqlx::query_as(
        "SELECT le.* FROM layer_elements le JOIN layers l ON l.id = le.layer_id \
         WHERE l.page_id = $1 AND le.layer_id = $2",
    )
    .bind(source_page_id)
    .bind(source_ocr_layer.id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for el in elements {
        clone_layer_element(pool, &el, cloned_layer_id, &region_map).await;
    }

    region_map
}

/// Copies the source regions' cleanup (patch, mask, bounds) onto their cloned regions and records
/// it as the new page's Inpainting layer. Returns how many regions got a patch.
///
/// The storage objects are copied too: scene assets live under each page's own prefix
/// (`scene_asset_path`) and the scene builder skips a patch whose files are not there. Without this
/// a page whose image had already been processed skipped cleanup altogether and was translated
/// with the Japanese still on it (2026-09-28, 13 pages of one chapter).
pub async fn clone_cleanup_data(
    pool: &PgPool,
    storage: &crate::minio::MinioService,
    source_page_id: Uuid,
    target_page_id: Uuid,
    region_map: &HashMap<Uuid, Uuid>,
) -> Result<usize, String> {
    use crate::page_scene_builder::scene_asset_path;

    let source_regions: Vec<OcrRegion> = sqlx::query_as(
        "SELECT * FROM ocr_regions WHERE page_id = $1 \
         AND cleanup_patch_sha256 IS NOT NULL AND cleanup_mask_sha256 IS NOT NULL",
    )
    .bind(source_page_id)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    let mut copied: Vec<(Uuid, &OcrRegion)> = Vec::new();
    'regions: for region in &source_regions {
        let Some(target_region_id) = region_map.get(&region.id) else {
            continue;
        };
        let (Some(patch), Some(mask)) = (
            region.cleanup_patch_sha256.as_deref(),
            region.cleanup_mask_sha256.as_deref(),
        ) else {
            continue;
        };
        for sha in [patch, mask] {
            let target_path = scene_asset_path(target_page_id, sha);
            if storage.exists(&target_path).await {
                continue;
            }
            let source_path = scene_asset_path(source_page_id, sha);
            let Some(bytes) = storage.download_bytes(&source_path).await else {
                tracing::warn!(
                    "Cleanup asset {source_path} is missing; region {} is cloned without its patch",
                    region.id
                );
                continue 'regions;
            };
            storage
                .upload_bytes(&target_path, bytes, "image/png")
                .await
                .map_err(|e| format!("could not copy {source_path} to {target_path}: {e}"))?;
        }
        copied.push((*target_region_id, region));
    }
    if copied.is_empty() {
        return Ok(0);
    }

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    for (target_region_id, source) in &copied {
        sqlx::query(
            "UPDATE ocr_regions SET cleanup_mask_asset_id = $2, cleanup_mask_sha256 = $3, \
               cleanup_mask_byte_length = $4, cleanup_patch_asset_id = $5, \
               cleanup_patch_sha256 = $6, cleanup_patch_byte_length = $7, \
               cleanup_bounds = $8, cleanup_generator_sha256 = $9, cleanup_diagnostics = $10 \
             WHERE id = $1 AND page_id = $11",
        )
        .bind(target_region_id)
        .bind(&source.cleanup_mask_asset_id)
        .bind(&source.cleanup_mask_sha256)
        .bind(source.cleanup_mask_byte_length)
        .bind(&source.cleanup_patch_asset_id)
        .bind(&source.cleanup_patch_sha256)
        .bind(source.cleanup_patch_byte_length)
        .bind(&source.cleanup_bounds)
        .bind(&source.cleanup_generator_sha256)
        .bind(&source.cleanup_diagnostics)
        .bind(target_page_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    }
    let region_ids: Vec<Uuid> = copied.iter().map(|(id, _)| *id).collect();
    crate::inpainting::record_cleanup_pass(&mut tx, target_page_id, &region_ids)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(copied.len())
}

/// CloneTranslationData: copy TL/QA region fields, then the TL layer + its elements.
pub async fn clone_translation_data(
    pool: &PgPool,
    source_page_id: Uuid,
    target_page_id: Uuid,
    region_map: &HashMap<Uuid, Uuid>,
) {
    let source_layers: Vec<Layer> = sqlx::query_as("SELECT * FROM layers WHERE page_id = $1")
        .bind(source_page_id)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
    let Some(source_tl_layer) = source_layers
        .iter()
        .filter(|l| l.layer_type.eq_ignore_ascii_case("translation") && l.visible.unwrap_or(false))
        .max_by_key(|l| l.z_order)
    else {
        return;
    };

    let source_regions: Vec<OcrRegion> =
        sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1")
            .bind(source_page_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
    for source in &source_regions {
        if let Some(new_region_id) = region_map.get(&source.id) {
            let _ = sqlx::query(
                "UPDATE ocr_regions SET translated_text=$2, approved=$3, translation_failed=$4, \
                 translation_score=$5, qa_score=$6, qa_feedback=$7, qa_status=$8 WHERE id=$1",
            )
            .bind(new_region_id)
            .bind(&source.translated_text)
            .bind(source.approved)
            .bind(source.translation_failed)
            .bind(source.translation_score)
            .bind(source.qa_score)
            .bind(&source.qa_feedback)
            .bind(&source.qa_status)
            .execute(pool)
            .await;
        }
    }

    let cloned_layer_id = Uuid::new_v4();
    if sqlx::query(
        "INSERT INTO layers (id, type, target_language, visible, z_order, metadata_json, page_id, created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,now())",
    )
    .bind(cloned_layer_id)
    .bind(&source_tl_layer.layer_type)
    .bind(&source_tl_layer.target_language)
    .bind(source_tl_layer.visible)
    .bind(source_tl_layer.z_order)
    .bind(&source_tl_layer.metadata_json)
    .bind(target_page_id)
    .execute(pool)
    .await
    .is_err()
    {
        return;
    }

    let elements: Vec<LayerElement> = sqlx::query_as(
        "SELECT le.* FROM layer_elements le JOIN layers l ON l.id = le.layer_id \
         WHERE l.page_id = $1 AND le.layer_id = $2",
    )
    .bind(source_page_id)
    .bind(source_tl_layer.id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    for el in elements {
        clone_layer_element(pool, &el, cloned_layer_id, region_map).await;
    }
}

/// Copies every LayerElement field, repointing region through the map (AUDIT-Q3).
async fn clone_layer_element(
    pool: &PgPool,
    el: &LayerElement,
    target_layer_id: Uuid,
    region_map: &HashMap<Uuid, Uuid>,
) {
    let mapped_region = el.region_id.and_then(|rid| region_map.get(&rid)).copied();
    let _ = sqlx::query(
        "INSERT INTO layer_elements (id, auto_size, background_color, box_shape, font, font_style, font_weight, \
         is_manually_edited, mask_polygon, max_height, max_width, overflow, rotation, size, text, text_color, visible, \
         word_wrap, x, y, edited_at, layer_id, region_id) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)",
    )
    .bind(Uuid::new_v4())
    .bind(el.auto_size)
    .bind(&el.background_color)
    .bind(&el.box_shape)
    .bind(&el.font)
    .bind(&el.font_style)
    .bind(&el.font_weight)
    .bind(el.is_manually_edited)
    .bind(&el.mask_polygon)
    .bind(el.max_height)
    .bind(el.max_width)
    .bind(el.overflow)
    .bind(el.rotation)
    .bind(el.size)
    .bind(&el.text)
    .bind(&el.text_color)
    .bind(el.visible)
    .bind(el.word_wrap)
    .bind(el.x)
    .bind(el.y)
    .bind(el.edited_at)
    .bind(target_layer_id)
    .bind(mapped_region)
    .execute(pool)
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> ResolvedPipelineConfig {
        ResolvedPipelineConfig {
            ocr_provider: "local".into(),
            ocr_model: "pp-ocrv6".into(),
            tl_provider: "openrouter".into(),
            tl_model: "tl".into(),
            qa_provider: "openrouter".into(),
            qa_mode: "auto".into(),
            cleanup_mode: "auto".into(),
            cleanup_halo_grow: true,
        }
    }

    #[test]
    fn a_duplicate_takes_the_source_ocr_only_when_its_cleanup_would_match() {
        assert!(reuses_ocr(&config(), &config()));
        // Translation settings do not decide OCR reuse; the translation step checks them.
        let other_tl = ResolvedPipelineConfig {
            tl_model: "other".into(),
            ..config()
        };
        assert!(reuses_ocr(&config(), &other_tl));

        let no_halo = ResolvedPipelineConfig {
            cleanup_halo_grow: false,
            ..config()
        };
        assert!(!reuses_ocr(&config(), &no_halo));
        let telea = ResolvedPipelineConfig {
            cleanup_mode: "telea".into(),
            ..config()
        };
        assert!(!reuses_ocr(&config(), &telea));
        let other_ocr = ResolvedPipelineConfig {
            ocr_model: "pp-ocrv5".into(),
            ..config()
        };
        assert!(!reuses_ocr(&config(), &other_ocr));
    }
}
