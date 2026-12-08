//! ChapterExportService port: builds a chapter ZIP (rendered-or-original pages +
//! meta-data.json), caches it in MinIO under a deterministic content-hash id, notifies
//! the requesting user over SSE, plus the scheduled cleanups.
//!
//! The export id is `{chapterId}_{sha256(canonical metadata)}`: identical chapter
//! content maps to the same object key, so a rebuild is a cache hit unless `force`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::models::{Chapter, Image, JobCost, Layer, LayerElement, Page};
use crate::page_scene::{CurrentRenderArtifact, current_render_artifact};
use crate::state::AppState;

/// Port of ChapterExportService.buildAndUploadExport — runs as a background task after
/// POST .../export returns 202. All failures notify instead of erroring anywhere.
pub async fn build_and_upload_export(
    state: AppState,
    chapter_id: Uuid,
    user_id: Option<Uuid>,
    force: bool,
) {
    build_and_upload_export_of(state, chapter_id, user_id, force, ExportKind::Rendered).await;
}

/// #205: what a chapter export packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    /// Each page's current render as `NNN.png`, plus `meta-data.json`. The deliverable.
    Rendered,
    /// The chapter as editable page projects in one flat archive (see
    /// [`chapter_project_files`]), which `POST /api/chapters/{id}/import-project` reads back.
    /// No render is needed.
    Project,
}

impl ExportKind {
    /// The export route's `format` query parameter: `project` asks for page projects; anything
    /// else (the frontend sends `zip`) is the rendered chapter, as before.
    pub fn from_format(format: Option<&str>) -> Self {
        match format {
            Some("project") => Self::Project,
            _ => Self::Rendered,
        }
    }

    /// Appended to the export id. Both kinds keep the `{chapterId}_` prefix, so clearing a
    /// chapter's exports and the retention sweeps cover both.
    fn id_suffix(self) -> &'static str {
        match self {
            Self::Rendered => "",
            Self::Project => "-project",
        }
    }
}

/// [`build_and_upload_export`] for either kind.
pub async fn build_and_upload_export_of(
    state: AppState,
    chapter_id: Uuid,
    user_id: Option<Uuid>,
    force: bool,
    kind: ExportKind,
) {
    if let Err(notify) = try_build(&state, chapter_id, user_id, force, kind).await {
        tracing::error!(
            "Failed to build export for chapter {chapter_id}: {}",
            notify.message
        );
        if let Some(user_id) = user_id {
            state
                .sse
                .emit_notification_to_user(
                    user_id,
                    "EXPORT_ERROR",
                    "Export Failed",
                    &notify.message,
                )
                .await;
        }
    }
}

struct ExportFailure {
    message: String,
}

async fn try_build(
    state: &AppState,
    chapter_id: Uuid,
    user_id: Option<Uuid>,
    force: bool,
    kind: ExportKind,
) -> Result<(), ExportFailure> {
    let db_err = |e: sqlx::Error| ExportFailure {
        message: format!("database error: {e}"),
    };

    let chapter: Chapter = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
        .bind(chapter_id)
        .fetch_optional(&state.pool)
        .await
        .map_err(db_err)?
        .ok_or_else(|| ExportFailure {
            message: format!("Chapter not found: {chapter_id}"),
        })?;

    let pages: Vec<Page> =
        sqlx::query_as("SELECT * FROM pages WHERE chapter_id = $1 ORDER BY page_number ASC")
            .bind(chapter_id)
            .fetch_all(&state.pool)
            .await
            .map_err(db_err)?;
    if pages.is_empty() {
        return Err(ExportFailure {
            message: "No pages in chapter".into(),
        });
    }

    // ---- canonical metadata (hashed BEFORE exportTimestamp is added) ----
    let chapter_meta = build_chapter_meta(state, &chapter, &pages).await?;

    // #205: a project export's pages are built before the hash, and the hash covers them too.
    // They carry what the metadata does not -- which patches each region lets the render draw --
    // so a change there is a new export, not a stale cache hit.
    let projects = match kind {
        ExportKind::Rendered => Vec::new(),
        ExportKind::Project => {
            let mut projects = Vec::with_capacity(pages.len());
            for (page, page_meta) in pages
                .iter()
                .zip(chapter_meta["pages"].as_array().into_iter().flatten())
            {
                projects.push(page_project(state, page, page_meta["totalCost"].clone()).await?);
            }
            projects
        }
    };

    let hash = {
        let mut hasher = Sha256::new();
        hasher.update(serde_json::to_vec(&chapter_meta).unwrap_or_default());
        for project in &projects {
            hasher.update(serde_json::to_vec(&project.document).unwrap_or_default());
        }
        hex::encode(hasher.finalize())
    };
    let hash_export_id = format!("{chapter_id}_{hash}{}", kind.id_suffix());

    let series_title =
        match sqlx::query_scalar::<_, String>("SELECT title FROM series WHERE id = $1")
            .bind(chapter.series_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten()
        {
            Some(title) => title,
            None => "Unknown Series".to_string(),
        };
    let ctx = json!({
        "exportId": hash_export_id,
        "seriesTitle": series_title,
        "chapterNumber": chapter.chapter_number.to_string(),
        "chapterTitle": chapter.title,
        "exportKind": match kind {
            ExportKind::Rendered => "rendered",
            ExportKind::Project => "project",
        },
    })
    .as_object()
    .cloned()
    .map(Value::Object)
    .unwrap_or_default();

    let ready_message = match kind {
        ExportKind::Rendered => "Your chapter export is ready for download.",
        ExportKind::Project => "Your chapter project export is ready for download.",
    };
    let cache_key = format!("exports/{hash_export_id}.zip");
    if !force && state.storage.file_exists(&cache_key).await {
        tracing::info!("Cache hit for export ZIP: {hash_export_id}");
        if let Some(user_id) = user_id {
            state
                .sse
                .emit_notification_to_user_with_context(
                    user_id,
                    "EXPORT_SUCCESS",
                    "Export Ready",
                    ready_message,
                    None,
                    Some(&string_map_of(&ctx)),
                )
                .await;
        }
        return Ok(());
    }

    // ---- build the archive ----
    let timestamped_meta = {
        let mut meta = chapter_meta.clone();
        meta["exportTimestamp"] = json!(chrono::Utc::now().to_rfc3339());
        serde_json::to_vec_pretty(&meta).unwrap_or_default()
    };

    let mut zip_buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut zip_buf);
        let options: zip::write::FileOptions<'_, '_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        if kind == ExportKind::Project {
            let files =
                chapter_project_files(state, &chapter_meta, &projects, chrono::Utc::now()).await?;
            for (name, bytes) in files {
                writer
                    .start_file(name, options)
                    .map_err(|e| ExportFailure {
                        message: format!("zip write failed: {e}"),
                    })?;
                std::io::Write::write_all(&mut writer, &bytes).map_err(|e| ExportFailure {
                    message: format!("zip write failed: {e}"),
                })?;
            }
        }

        for page in pages.iter().filter(|_| kind == ExportKind::Rendered) {
            let artifact = match current_render_artifact(&state.pool, page.id).await {
                Ok(CurrentRenderArtifact::Ready(artifact)) => artifact,
                Ok(CurrentRenderArtifact::Pending { revision }) => {
                    return Err(ExportFailure {
                        message: format!(
                            "page {} revision {revision} has no current rendered artifact",
                            page.page_number
                        ),
                    });
                }
                Ok(CurrentRenderArtifact::Failed { revision }) => {
                    return Err(ExportFailure {
                        message: format!(
                            "page {} revision {revision} render failed; retry before export",
                            page.page_number
                        ),
                    });
                }
                Err(err) => {
                    return Err(ExportFailure {
                        message: format!(
                            "could not resolve render artifact for page {}: {err}",
                            page.page_number
                        ),
                    });
                }
            };
            let artifact_path = artifact
                .rendered_png_storage_path
                .expect("ready artifact always has a storage path");
            let Some(bytes) = state.storage.download_bytes(&artifact_path).await else {
                return Err(ExportFailure {
                    message: format!(
                        "immutable render artifact for page {} is missing from storage",
                        page.page_number
                    ),
                });
            };
            // Every entry is the rendered PNG, whatever the upload's format was.
            let entry_name = format!("{:03}.png", page.page_number);
            writer
                .start_file(entry_name, options)
                .map_err(|e| ExportFailure {
                    message: format!("zip write failed: {e}"),
                })?;
            std::io::Write::write_all(&mut writer, &bytes).map_err(|e| ExportFailure {
                message: format!("zip write failed: {e}"),
            })?;
        }

        // A project export's `index.json` carries the chapter's metadata instead.
        if kind == ExportKind::Rendered {
            writer
                .start_file("meta-data.json", options)
                .map_err(|e| ExportFailure {
                    message: format!("zip write failed: {e}"),
                })?;
            std::io::Write::write_all(&mut writer, &timestamped_meta).map_err(|e| {
                ExportFailure {
                    message: format!("zip write failed: {e}"),
                }
            })?;
        }
        writer.finish().map_err(|e| ExportFailure {
            message: format!("zip finish failed: {e}"),
        })?;
    }

    state
        .storage
        .upload_bytes(&cache_key, zip_buf.into_inner(), "application/zip")
        .await
        .map_err(|e| ExportFailure {
            message: format!("upload failed: {e}"),
        })?;

    if let Some(user_id) = user_id {
        state
            .sse
            .emit_notification_to_user_with_context(
                user_id,
                "EXPORT_SUCCESS",
                "Export Ready",
                ready_message,
                None,
                Some(&string_map_of(&ctx)),
            )
            .await;
    }
    Ok(())
}

/// The full per-chapter metadata document (pages, layers, costs, manual flags).
async fn build_chapter_meta(
    state: &AppState,
    chapter: &Chapter,
    pages: &[Page],
) -> Result<Value, ExportFailure> {
    let mut page_metadata_list: Vec<Value> = Vec::with_capacity(pages.len());
    let mut chapter_total_cost = 0.0f64;
    let mut chapter_has_cost = false;
    let mut chapter_unpriced: usize = 0;

    for page in pages {
        let image: Image = sqlx::query_as("SELECT * FROM images WHERE id = $1")
            .bind(page.image_id)
            .fetch_one(&state.pool)
            .await
            .map_err(|e| ExportFailure {
                message: format!("image lookup failed: {e}"),
            })?;
        let filename = if image.filename.trim().is_empty() {
            format!("page_{}.png", page.page_number)
        } else {
            image.filename.clone()
        };

        let (has_rendered, render_status, render_revision, rendered_png_sha256) =
            match current_render_artifact(&state.pool, page.id).await {
                Ok(CurrentRenderArtifact::Ready(artifact)) => (
                    true,
                    "ready",
                    artifact.page_revision,
                    artifact.rendered_png_sha256,
                ),
                Ok(CurrentRenderArtifact::Pending { revision }) => {
                    (false, "pending", revision, None)
                }
                Ok(CurrentRenderArtifact::Failed { revision }) => (false, "failed", revision, None),
                Err(err) => {
                    return Err(ExportFailure {
                        message: format!(
                            "could not resolve render artifact for page {}: {err}",
                            page.page_number
                        ),
                    });
                }
            };

        let layers: Vec<Layer> =
            sqlx::query_as("SELECT * FROM layers WHERE page_id = $1 ORDER BY z_order ASC")
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .map_err(|e| ExportFailure {
                    message: format!("layer query failed: {e}"),
                })?;

        // BTree* not Hash*: the canonical metadata is sha256-hashed for the export id,
        // so serialization order must be deterministic (Java's LinkedHashMap was).
        let mut models_used: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for key in ["ocr", "translation", "qa"] {
            models_used.insert(key.to_string(), BTreeSet::new());
        }

        let mut layers_meta_list: Vec<Value> = Vec::with_capacity(layers.len());
        let mut page_total_cost = 0.0f64;
        let mut page_has_cost = false;
        let mut page_unpriced_meta = 0usize;

        for layer in &layers {
            let mut layer_meta = json!({
                "id": layer.id.to_string(),
                "type": layer.layer_type,
                "visible": layer.visible.unwrap_or(true),
            });
            if let Some(lang) = &layer.target_language {
                layer_meta["targetLanguage"] = json!(lang);
            }
            // F3 (#178): the group the layer sits in.
            if let Some(parent) = layer.parent_id {
                layer_meta["parentId"] = json!(parent.to_string());
            }
            if let Some(meta) = &layer.metadata_json {
                layer_meta["metadataJson"] = meta.clone();
            }

            let elements: Vec<LayerElement> =
                sqlx::query_as("SELECT * FROM layer_elements WHERE layer_id = $1")
                    .bind(layer.id)
                    .fetch_all(&state.pool)
                    .await
                    .map_err(|e| ExportFailure {
                        message: format!("element query failed: {e}"),
                    })?;
            layer_meta["elements"] = serde_json::to_value(&elements).unwrap_or_default();

            if let Some(meta) = layer.metadata_json.as_ref().and_then(Value::as_object) {
                if let Some(model) = meta.get("model").and_then(Value::as_str) {
                    layer_meta["model"] = json!(model);
                    models_used
                        .entry(layer.layer_type.to_lowercase())
                        .or_default()
                        .insert(model.to_string());
                }

                let mut accumulated = 0.0f64;
                let mut cost_found = false;
                let mut unpriced_nodes = 0usize;
                let mut absorb = |cost_node: &Value, target: &mut BTreeSet<String>| {
                    let Some(obj) = cost_node.as_object() else {
                        return;
                    };
                    if let Some(cost) = obj.get("estimated_cost").and_then(Value::as_f64) {
                        cost_found = true;
                        accumulated += cost;
                    }
                    // Unpriced work has to be counted here too, not only on the database path. A
                    // page with no job_costs rows — a restored project, whose importer copies
                    // metadata_json without recreating cost rows — falls back to this branch, and
                    // an uncounted unknown here would be published as complete.
                    match obj.get("unknown_calls").and_then(Value::as_u64) {
                        // Payloads from the current worker say exactly how many calls it could not
                        // price.
                        Some(unknown) => unpriced_nodes += unknown as usize,
                        // Older ones only omit estimated_cost when the total is unknown, so the
                        // absence of the key is the signal.
                        None if !obj.contains_key("estimated_cost") => unpriced_nodes += 1,
                        None => {}
                    }
                    if let Some(breakdown) = obj.get("breakdown").and_then(Value::as_array) {
                        for item in breakdown {
                            if let Some(m) = item.get("model").and_then(Value::as_str) {
                                target.insert(m.to_string());
                            }
                            if let Some(m) = item.get("model_identifier").and_then(Value::as_str) {
                                target.insert(m.to_string());
                            }
                        }
                    }
                };

                // F3 (#178): a merged layer keeps the layers it absorbed, costs included, under
                // `merged_from`.
                let absorbed: Vec<&serde_json::Map<String, Value>> = meta
                    .get("merged_from")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|record| record.get("metadata")?.as_object())
                    .collect();
                for meta in std::iter::once(meta).chain(absorbed) {
                    if let Some(cost) = meta.get("cost") {
                        absorb(
                            cost,
                            models_used
                                .entry(layer.layer_type.to_lowercase())
                                .or_default(),
                        );
                    }
                    if let Some(qa_cost) = meta
                        .get("qa")
                        .and_then(|qa| qa.get("cost"))
                        .filter(|c| !c.is_null())
                    {
                        absorb(qa_cost, models_used.entry("qa".into()).or_default());
                    }
                    if let Some(tl_cost) = meta
                        .get("tl")
                        .and_then(|tl| tl.get("cost"))
                        .filter(|c| !c.is_null())
                    {
                        absorb(
                            tl_cost,
                            models_used.entry("translation".into()).or_default(),
                        );
                    }
                }

                if cost_found {
                    layer_meta["estimated_cost"] = json!(accumulated);
                    page_total_cost += accumulated;
                    page_has_cost = true;
                }
                // Outside the cost_found guard on purpose: a layer whose every stage was unpriced
                // contributes no total at all, and that is exactly the case worth reporting.
                page_unpriced_meta += unpriced_nodes;
            }

            layers_meta_list.push(layer_meta);
        }

        // Database-recorded costs win over layer-metadata-derived ones.
        let db_costs: Vec<JobCost> = sqlx::query_as("SELECT * FROM job_costs WHERE image_id = $1")
            .bind(image.id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
        // A NULL estimated_cost means the call had no known price. Summing skips those rows, so the
        // total is only as complete as this count says it is — without it, "we could not price 8 of
        // these calls" and "these calls were free" produce the same number.
        let (total, source, has_cost, unpriced_calls): (f64, &str, bool, usize) =
            if !db_costs.is_empty() {
                (
                    db_costs.iter().filter_map(|c| c.estimated_cost).sum(),
                    "database",
                    true,
                    db_costs
                        .iter()
                        .filter(|c| c.estimated_cost.is_none())
                        .count(),
                )
            } else {
                // The unpriced count has to come from the same source as the total, or a fallback
                // export reports the database's count (zero, because there are no rows) against a
                // metadata total and claims to be complete.
                (
                    page_total_cost,
                    "layer-metadata",
                    page_has_cost,
                    page_unpriced_meta,
                )
            };
        if !db_costs.is_empty() {
            let recorded: BTreeSet<String> =
                db_costs.iter().filter_map(|c| c.model.clone()).collect();
            models_used.insert("recorded".into(), recorded);
        }

        let display = format_cost(total);
        let mut page_meta = json!({
            "pageNumber": page.page_number,
            "imageId": image.id.to_string(),
            "originalFilename": filename,
            "hasRendered": has_rendered,
            "renderStatus": render_status,
            "renderRevision": render_revision,
            "renderedPngSha256": rendered_png_sha256,
            "layerCount": layers.len(),
            "layers": layers_meta_list,
            "modelsUsed": models_used.iter().map(|(k, v)| (k.clone(), json!(v))).collect::<BTreeMap<String, Value>>(),
            "totalCost": {
                "estimated_cost": total,
                "display": display,
                "currency": "USD",
                "unpricedCalls": unpriced_calls,
                "complete": unpriced_calls == 0,
            },
        });
        page_meta["costSource"] = json!(source);
        // Gated on the source that actually produced `total`. This used to check page_has_cost,
        // which is only ever set by the layer-metadata path — so a page whose cost came from the
        // database reported a total of its own and then contributed nothing to the chapter.
        if has_cost {
            chapter_total_cost += total;
            chapter_has_cost = true;
        }
        // Outside the guard, for the same reason the per-layer count is: a page where every stage
        // was unpriced has no total to contribute, and that is precisely when the chapter most
        // needs to know it is incomplete.
        chapter_unpriced += unpriced_calls;

        // Active visible translation layer drives the manual flags. Redo overlays are skipped —
        // an overlay is visible and is a translation layer, but the QA verdict this reads lives in
        // the full layer's metadata, so taking one would report every page with a redone region as
        // having no QA verdict.
        let active_layer = layers
            .iter()
            .rev()
            .find(|l| {
                l.layer_type.eq_ignore_ascii_case("translation")
                    && l.visible.unwrap_or(false)
                    && !crate::jobs::coordinator::is_redo_overlay(l)
            })
            .or_else(|| {
                layers.iter().rev().find(|l| {
                    l.layer_type.eq_ignore_ascii_case("translation") && l.visible.unwrap_or(false)
                })
            });
        match active_layer {
            Some(active) => {
                page_meta["activeLayer"] = json!({
                    "id": active.id.to_string(),
                    "type": active.layer_type,
                    "language": active.target_language,
                });
                let manual_qa_needed = active
                    .metadata_json
                    .as_ref()
                    .and_then(|m| m.get("qa"))
                    .and_then(|qa| qa.get("status"))
                    .and_then(Value::as_str)
                    .map(|s| s.eq_ignore_ascii_case("manual_review"))
                    .unwrap_or(false);
                page_meta["manualQaNeeded"] = json!(manual_qa_needed);

                let manual_changes_done =
                    crate::jobs::coordinator::page_hand_edited(&state.pool, page.id).await;
                let needs_re_render = manual_changes_done
                    && page
                        .last_edited_at
                        .zip(page.last_rendered_at)
                        .map(|(edited, rendered)| edited > rendered)
                        .unwrap_or(false);
                page_meta["manualChangesDone"] = json!(manual_changes_done);
                page_meta["needsReRender"] = json!(needs_re_render);
            }
            None => {
                page_meta["manualChangesDone"] = json!(false);
                page_meta["needsReRender"] = json!(false);
                page_meta["manualQaNeeded"] = json!(false);
            }
        }

        page_metadata_list.push(page_meta);
    }

    // Chapter-level header.
    let series: Option<crate::models::Series> =
        sqlx::query_as("SELECT * FROM series WHERE id = $1")
            .bind(chapter.series_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();

    let mut chapter_meta = serde_json::Map::new();
    chapter_meta.insert("totalPages".into(), json!(pages.len()));
    chapter_meta.insert("chapterNumber".into(), json!(chapter.chapter_number));
    chapter_meta.insert("chapterTitle".into(), json!(chapter.title));
    if let Some(series) = &series {
        chapter_meta.insert("seriesTitle".into(), json!(series.title));
        let routing = chapter
            .routing_strategy
            .clone()
            .filter(|r| !r.is_empty())
            .or_else(|| series.routing_strategy.clone());
        if let Some(routing) = routing.filter(|r| !r.is_empty()) {
            chapter_meta.insert("routingStrategy".into(), json!(routing));
        }
        let fallback = chapter.use_fallback_models.or(series.use_fallback_models);
        chapter_meta.insert(
            "useFallbackModels".into(),
            json!(!matches!(fallback, Some(false))),
        );
    }
    // Emitted when there is a cost OR when there are calls nobody could price. A chapter whose
    // every call was unpriced has a total of zero and would otherwise omit the object entirely,
    // leaving the reader to guess between "free" and "unknown" from silence.
    if chapter_has_cost || chapter_unpriced > 0 {
        chapter_meta.insert(
            "totalCost".into(),
            json!({
                "estimated_cost": chapter_total_cost,
                "display": format_cost(chapter_total_cost),
                "currency": "USD",
                "unpricedCalls": chapter_unpriced,
                "complete": chapter_unpriced == 0,
            }),
        );
    }
    chapter_meta.insert("pages".into(), Value::Array(page_metadata_list));

    Ok(Value::Object(chapter_meta))
}

// ---------------------------------------------------------------------------------------------
// #205: page projects

/// One page of a project export: its `project.json` (less `exportedAt`, which would defeat the
/// content hash), where its original lives, and the cleanup files its elements name.
struct PageProject {
    page_id: Uuid,
    page_number: i32,
    original_path: String,
    document: Value,
    cleanup_shas: BTreeSet<String>,
}

/// Builds a page's `project.json` from its rows, as the Reader's page export does from the
/// editor's state, so the archive imports through `import_project` unchanged.
async fn page_project(
    state: &AppState,
    page: &Page,
    total_cost: Value,
) -> Result<PageProject, ExportFailure> {
    let failed = |what: &str, e: &dyn std::fmt::Display| ExportFailure {
        message: format!("page {}: {what}: {e}", page.page_number),
    };
    let image: Image = sqlx::query_as("SELECT * FROM images WHERE id = $1")
        .bind(page.image_id)
        .fetch_one(&state.pool)
        .await
        .map_err(|e| failed("image lookup failed", &e))?;
    let layers: Vec<Layer> = sqlx::query_as(
        "SELECT * FROM layers WHERE page_id = $1 ORDER BY z_order ASC, created_at ASC, id ASC",
    )
    .bind(page.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| failed("layer query failed", &e))?;
    let shown: std::collections::HashSet<Uuid> = sqlx::query_scalar(concat!(
        "SELECT l.id FROM layers l WHERE l.page_id = $1 AND ",
        crate::layer_shown!("l"),
    ))
    .bind(page.id)
    .fetch_all(&state.pool)
    .await
    .map_err(|e| failed("layer query failed", &e))?
    .into_iter()
    .collect();
    let regions: Vec<crate::models::OcrRegion> =
        sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1")
            .bind(page.id)
            .fetch_all(&state.pool)
            .await
            .map_err(|e| failed("region query failed", &e))?;
    let regions: HashMap<Uuid, RegionQa> = regions
        .into_iter()
        .map(|r| {
            (
                r.id,
                RegionQa {
                    is_sfx: r
                        .region_type
                        .as_deref()
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("sfx")),
                    has_worker_patch: r.cleanup_patch_sha256.is_some(),
                    status: r.qa_status,
                    score: r.qa_score,
                    feedback: r.qa_feedback,
                },
            )
        })
        .collect();
    let mut layers_with_elements = Vec::with_capacity(layers.len());
    for layer in layers {
        let elements: Vec<LayerElement> =
            sqlx::query_as("SELECT * FROM layer_elements WHERE layer_id = $1 ORDER BY id ASC")
                .bind(layer.id)
                .fetch_all(&state.pool)
                .await
                .map_err(|e| failed("element query failed", &e))?;
        layers_with_elements.push((layer, elements));
    }
    // Only a patch on a shown layer needs the render's verdict, and building the scene needs a
    // hashed, measured original. A page with no such patch does not need one to be exported.
    let needs_verdict = layers_with_elements.iter().any(|(layer, elements)| {
        shown.contains(&layer.id) && elements.iter().any(|el| el.cleanup_ref.is_some())
    });
    let painted = if needs_verdict {
        painted_patches(state, page)
            .await
            .map_err(|e| failed("could not build the page scene", &e))?
    } else {
        std::collections::HashSet::new()
    };

    let document = page_project_document(
        page.page_number,
        &image,
        &layers_with_elements,
        &shown,
        &painted,
        &regions,
        total_cost,
    );
    let cleanup_shas = layers_with_elements
        .iter()
        .flat_map(|(_, elements)| elements)
        .filter_map(|el| crate::inpainting::CleanupRef::parse(el.cleanup_ref.as_ref()))
        .flat_map(|r| [r.patch_sha256, r.mask_sha256])
        .collect();
    Ok(PageProject {
        page_id: page.id,
        page_number: page.page_number,
        original_path: image.storage_path,
        document,
        cleanup_shas,
    })
}

/// A region's QA verdict, which the Reader's page export copies onto each of its elements.
struct RegionQa {
    status: Option<String>,
    score: Option<f64>,
    feedback: Option<String>,
    /// For the render's SFX rule, which an imported page cannot ask (it has no regions).
    is_sfx: bool,
    has_worker_patch: bool,
}

/// The Inpainting elements the page's render draws now (user decision R7-D4: the region decides).
/// Read from the scene the render would build, inside a transaction that is rolled back, as the
/// manual-cleanup underlay does.
async fn painted_patches(
    state: &AppState,
    page: &Page,
) -> Result<std::collections::HashSet<Uuid>, String> {
    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
    let built = crate::page_scene_builder::build_pipeline_scene(
        state,
        &mut tx,
        page.id,
        page.scene_revision,
    )
    .await;
    tx.rollback().await.map_err(|e| e.to_string())?;
    Ok(built?.validated.document["cleanup_artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|artifact| artifact["cleanup_id"].as_str()?.strip_prefix("cleanup-"))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect())
}

/// `project.json` (schemaVersion 3) for one page, field for field what `Reader.tsx`'s
/// `handleExportZip` writes, without `exportedAt`.
fn page_project_document(
    page_number: i32,
    image: &Image,
    layers: &[(Layer, Vec<LayerElement>)],
    shown: &std::collections::HashSet<Uuid>,
    painted: &std::collections::HashSet<Uuid>,
    regions: &HashMap<Uuid, RegionQa>,
    total_cost: Value,
) -> Value {
    // Regions whose patch the render draws now.
    let painted_regions: std::collections::HashSet<Uuid> = layers
        .iter()
        .flat_map(|(_, elements)| elements)
        .filter(|el| painted.contains(&el.id))
        .filter_map(|el| el.region_id)
        .collect();
    let layers: Vec<Value> = layers
        .iter()
        .map(|(layer, elements)| {
            let text_layer = matches!(
                layer.layer_type.to_ascii_lowercase().as_str(),
                "translation" | "sfx"
            );
            let elements: Vec<Value> = elements
                .iter()
                .map(|el| {
                    let region = el.region_id.and_then(|id| regions.get(&id));
                    let mut node = json!({
                        "id": el.id.to_string(),
                        "text": el.text,
                        "font": el.font.clone().unwrap_or_else(|| "Comic Neue".into()),
                        "size": el.size,
                        "autoSize": el.auto_size,
                        "x": el.x,
                        "y": el.y,
                        "maxWidth": el.max_width,
                        "maxHeight": el.max_height,
                        "rotation": el.rotation,
                        // Tracker R7: an imported page has no regions to ask, so the region's
                        // verdicts are baked in. A patch on a shown layer is visible only if the
                        // render draws it now (R7-D4); hidden layers are history and keep theirs.
                        // A NULL is hidden, as the render reads it; the importer shows anything
                        // but `false`.
                        "visible": if el.cleanup_ref.is_some() && shown.contains(&layer.id) {
                            painted.contains(&el.id)
                        } else if text_layer
                            && shown.contains(&layer.id)
                            && el.cleanup_ref.is_none()
                            && el.is_manually_edited != Some(true)
                            && el.region_id.is_some_and(|id| {
                                region.is_some_and(|r| r.is_sfx && !r.has_worker_patch)
                                    && !painted_regions.contains(&id)
                            })
                        {
                            // The render leaves an SFX with no patch undrawn, so the artist's
                            // lettering shows. The imported page has no region to say so, and
                            // would draw this text over it.
                            false
                        } else {
                            el.visible == Some(true)
                        },
                        "wordWrap": el.word_wrap,
                        "backgroundColor": el.background_color,
                        "textColor": el.text_color,
                        "fontWeight": el.font_weight.clone().unwrap_or_else(|| "normal".into()),
                        "fontStyle": el.font_style.clone().unwrap_or_else(|| "normal".into()),
                        "isManuallyEdited": el.is_manually_edited.unwrap_or(false),
                        "boxShape": el.box_shape.clone().unwrap_or_else(|| "rectangular".into()),
                        "maskPolygon": el.mask_polygon,
                        "regionId": el.region_id.map(|id| id.to_string()),
                        "qaStatus": region.and_then(|r| r.status.clone()),
                        "qaScore": region.and_then(|r| r.score),
                        "qaFeedback": region.and_then(|r| r.feedback.clone()),
                    });
                    if el.cleanup_ref.is_some() {
                        node["cleanupRef"] = el.cleanup_ref.clone().unwrap_or(Value::Null);
                        node["opacity"] = json!(el.opacity);
                        node["hiddenWithText"] = json!(el.hidden_with_text == Some(true));
                    }
                    node
                })
                .collect();
            json!({
                "id": layer.id.to_string(),
                "type": layer.layer_type,
                "targetLanguage": layer.target_language,
                "visible": layer.visible == Some(true),
                "zOrder": layer.z_order,
                "parentId": layer.parent_id.map(|id| id.to_string()),
                "metadataJson": layer.metadata_json,
                "elements": elements,
            })
        })
        .collect();
    json!({
        "schemaVersion": 3,
        "pageNumber": page_number,
        "imageId": image.id.to_string(),
        "dimensions": { "width": image.width, "height": image.height },
        "totalCost": total_cost,
        "layers": layers,
    })
}

/// #205: names the chapter archive's `index.json` so the importer can tell it from a page archive.
pub(crate) const CHAPTER_PROJECT_FORMAT: &str = "manga-tl/chapter-project";

/// #205: a project export is one flat archive, not a ZIP of page ZIPs:
///
/// ```text
/// index.json                  format, version, the chapter's metadata, and each page's files
/// pages/001/project.json      the page's schemaVersion 3 project, as the Reader's page export
/// pages/001/original.<ext>    the original upload's own bytes, not a re-encode
/// cleanup/<sha256>.png        every patch and mask, shared by the pages that name them
/// ```
///
/// `POST /api/chapters/{id}/import-project` reads it back page by page.
async fn chapter_project_files(
    state: &AppState,
    chapter_meta: &Value,
    projects: &[PageProject],
    exported_at: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<(String, Vec<u8>)>, ExportFailure> {
    let mut pages = Vec::with_capacity(projects.len());
    let mut cleanup: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for project in projects {
        let missing = |what: String| ExportFailure {
            message: format!(
                "page {}: {what} is missing from storage",
                project.page_number
            ),
        };
        let original = state
            .storage
            .download_bytes(&project.original_path)
            .await
            .ok_or_else(|| missing("the original image".into()))?;
        for sha in &project.cleanup_shas {
            if cleanup.contains_key(sha) {
                continue;
            }
            let path = crate::page_scene_builder::scene_asset_path(project.page_id, sha);
            let bytes = state
                .storage
                .download_bytes(&path)
                .await
                .ok_or_else(|| missing(format!("cleanup file {sha}")))?;
            cleanup.insert(sha.clone(), bytes);
        }
        let ext = crate::routes::page::file_extension_of(Some(&project.original_path));
        pages.push(ChapterProjectPage {
            page_number: project.page_number,
            document: project.document.clone(),
            original: (ext, original),
            cleanup_shas: project.cleanup_shas.clone(),
        });
    }
    Ok(chapter_project_entries(
        chapter_meta,
        &pages,
        &cleanup,
        exported_at,
    ))
}

struct ChapterProjectPage {
    page_number: i32,
    document: Value,
    /// The original's extension (with its dot) and bytes.
    original: (String, Vec<u8>),
    cleanup_shas: BTreeSet<String>,
}

/// The archive's entries, `index.json` first. Pure, so the layout is unit-tested.
fn chapter_project_entries(
    chapter_meta: &Value,
    pages: &[ChapterProjectPage],
    cleanup: &BTreeMap<String, Vec<u8>>,
    exported_at: chrono::DateTime<chrono::Utc>,
) -> Vec<(String, Vec<u8>)> {
    let exported_at = exported_at.to_rfc3339();
    let mut chapter = chapter_meta.clone();
    if let Some(obj) = chapter.as_object_mut() {
        // Each page's project.json carries what the metadata's page list would.
        obj.remove("pages");
    }
    let mut files = Vec::with_capacity(1 + pages.len() * 2 + cleanup.len());
    let mut index_pages = Vec::with_capacity(pages.len());
    for page in pages {
        let dir = format!("pages/{:03}", page.page_number);
        let project_path = format!("{dir}/project.json");
        let original_path = format!("{dir}/original{}", page.original.0);
        index_pages.push(json!({
            "pageNumber": page.page_number,
            "project": project_path,
            "original": original_path,
            "cleanup": page.cleanup_shas,
        }));
        let mut document = page.document.clone();
        document["exportedAt"] = json!(exported_at);
        files.push((
            project_path,
            serde_json::to_vec_pretty(&document).unwrap_or_default(),
        ));
        files.push((original_path, page.original.1.clone()));
    }
    for (sha, bytes) in cleanup {
        files.push((format!("cleanup/{sha}.png"), bytes.clone()));
    }
    let index = json!({
        "format": CHAPTER_PROJECT_FORMAT,
        "version": 1,
        "exportedAt": exported_at,
        "chapter": chapter,
        "pages": index_pages,
    });
    files.insert(
        0,
        (
            "index.json".to_string(),
            serde_json::to_vec_pretty(&index).unwrap_or_default(),
        ),
    );
    files
}

fn string_map_of(value: &Value) -> HashMap<String, String> {
    value
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn format_cost(cost: f64) -> String {
    if cost < 0.0001 && cost > 0.0 {
        return "< $0.0001".to_string();
    }
    format!("${cost:.4}")
}

/// DELETE .../exports backend: remove every cached export for this chapter.
pub async fn clear_chapter_exports(state: &AppState, chapter_id: Uuid) {
    if let Err(err) = state
        .storage
        .delete_by_prefix(&format!("exports/{chapter_id}_"))
        .await
    {
        tracing::error!("Failed to clear chapter exports: {err}");
    }
}

/// ChapterExportService.cleanupStaleExports — daily sweep of exports older than 7 days.
pub async fn cleanup_stale_exports(state: &AppState) {
    tracing::info!("Running scheduled cleanup for stale exports in MinIO...");
    const RETENTION_DAYS: chrono::Duration = chrono::Duration::days(7);
    if let Err(err) = state
        .storage
        .delete_older_than("exports/", RETENTION_DAYS)
        .await
    {
        tracing::error!("Failed to cleanup stale exports: {err}");
    }
}

/// ExportCleanupService.cleanupOldExports — daily cron (02:00) with a configurable
/// retention window (`app.export.retention.days`, default 7). We run it on the same
/// daily loop; the two Java jobs were near-duplicates.
pub async fn cleanup_old_exports(state: &AppState) {
    let retention_days: u64 = std::env::var("APP_EXPORT_RETENTION_DAYS")
        .or_else(|_| std::env::var("app.export.retention.days"))
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7);
    tracing::info!("Starting scheduled cleanup of old chapter exports in MinIO...");
    if let Err(err) = state
        .storage
        .delete_older_than("exports/", chrono::Duration::days(retention_days as i64))
        .await
    {
        tracing::error!("Failed to clean up old exports in MinIO: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn image() -> Image {
        Image {
            id: Uuid::new_v4(),
            created_at: chrono::Utc::now(),
            filename: "001.jpg".into(),
            hash: None,
            height: Some(20),
            width: Some(10),
            last_edited_at: None,
            last_rendered_at: None,
            storage_path: "originals/x.jpg".into(),
            thumbnail_storage_path: None,
            reader_storage_path: None,
            created_by: None,
        }
    }

    fn layer(kind: &str, visible: bool) -> Layer {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "createdAt": chrono::Utc::now(),
            "type": kind,
            "visible": visible,
            "zOrder": 1,
            "pageId": Uuid::new_v4(),
        }))
        .expect("layer")
    }

    fn sha(byte: &[u8]) -> String {
        hex::encode(Sha256::digest(byte))
    }

    fn patch(layer: &Layer, patch_bytes: &[u8], mask_bytes: &[u8]) -> LayerElement {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "x": 1.0,
            "y": 2.0,
            "maxWidth": 5,
            "maxHeight": 5,
            "visible": true,
            "layerId": layer.id,
            "cleanupRef": {
                "patchSha256": sha(patch_bytes),
                "patchByteLength": patch_bytes.len(),
                "maskSha256": sha(mask_bytes),
                "maskByteLength": mask_bytes.len(),
                "generatorSha256": "0".repeat(64),
                "bounds": {"x": 1, "y": 2, "width": 5, "height": 5},
                "order": 0,
            },
            "opacity": 0.5,
        }))
        .expect("element")
    }

    fn text(layer: &Layer, region: Uuid) -> LayerElement {
        serde_json::from_value(json!({
            "id": Uuid::new_v4(),
            "text": "あいうえお",
            "x": 3.0,
            "y": 4.0,
            "visible": true,
            "layerId": layer.id,
            "regionId": region,
        }))
        .expect("element")
    }

    #[test]
    fn a_patch_is_visible_only_if_the_render_draws_it_unless_its_layer_is_hidden() {
        let shown_layer = layer("inpainting", true);
        let hidden_layer = layer("inpainting", false);
        let drawn = patch(&shown_layer, b"p1", b"m1");
        let undrawn = patch(&shown_layer, b"p2", b"m2");
        let history = patch(&hidden_layer, b"p3", b"m3");
        let shown = HashSet::from([shown_layer.id]);
        let painted = HashSet::from([drawn.id]);
        let doc = page_project_document(
            4,
            &image(),
            &[
                (shown_layer, vec![drawn.clone(), undrawn.clone()]),
                (hidden_layer, vec![history.clone()]),
            ],
            &shown,
            &painted,
            &HashMap::new(),
            json!({"estimated_cost": 0.0}),
        );
        assert_eq!(doc["schemaVersion"], 3);
        assert_eq!(doc["pageNumber"], 4);
        let visible = |layer: usize, element: usize| {
            doc["layers"][layer]["elements"][element]["visible"].clone()
        };
        assert_eq!(visible(0, 0), json!(true), "drawn patch stays visible");
        assert_eq!(
            visible(0, 1),
            json!(false),
            "a patch its region refuses is hidden"
        );
        assert_eq!(
            visible(1, 0),
            json!(true),
            "a hidden layer keeps what it had"
        );
        let el = &doc["layers"][0]["elements"][0];
        assert_eq!(el["opacity"], 0.5);
        assert_eq!(el["hiddenWithText"], false);
        assert_eq!(el["cleanupRef"]["patchSha256"], sha(b"p1"));
    }

    #[test]
    fn a_text_element_carries_its_regions_qa_verdict() {
        let tl = layer("translation", true);
        let region = Uuid::new_v4();
        let el = text(&tl, region);
        let regions = HashMap::from([(
            region,
            RegionQa {
                status: Some("approved".into()),
                score: Some(0.9),
                feedback: None,
                is_sfx: false,
                has_worker_patch: false,
            },
        )]);
        let doc = page_project_document(
            1,
            &image(),
            &[(tl, vec![el])],
            &HashSet::new(),
            &HashSet::new(),
            &regions,
            Value::Null,
        );
        let el = &doc["layers"][0]["elements"][0];
        assert_eq!(el["qaStatus"], "approved");
        assert_eq!(el["qaScore"], 0.9);
        assert_eq!(el["regionId"], region.to_string());
        assert_eq!(
            el["font"], "Comic Neue",
            "the importer's default, written out"
        );
        assert!(
            el.get("cleanupRef").is_none(),
            "only patches carry cleanup fields"
        );
    }

    #[test]
    fn what_the_render_leaves_undrawn_is_exported_hidden() {
        let tl = layer("translation", true);
        let inpainting = layer("inpainting", true);
        let mut null_layer = layer("translation", true);
        null_layer.visible = None;
        let (bare_sfx, patched_sfx, dialogue) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let suppressed = text(&tl, bare_sfx);
        let mut typed = text(&tl, bare_sfx);
        typed.is_manually_edited = Some(true);
        let drawn_sfx = text(&tl, patched_sfx);
        let speech = text(&tl, dialogue);
        let mut null_text = text(&tl, dialogue);
        null_text.visible = None;
        let mut sfx_patch = patch(&inpainting, b"p", b"m");
        sfx_patch.region_id = Some(patched_sfx);
        let region = |is_sfx| RegionQa {
            status: None,
            score: None,
            feedback: None,
            is_sfx,
            has_worker_patch: false,
        };
        let regions = HashMap::from([
            (bare_sfx, region(true)),
            (patched_sfx, region(true)),
            (dialogue, region(false)),
        ]);
        let shown = HashSet::from([tl.id, inpainting.id, null_layer.id]);
        let painted = HashSet::from([sfx_patch.id]);
        let doc = page_project_document(
            1,
            &image(),
            &[
                (tl, vec![suppressed, typed, drawn_sfx, speech, null_text]),
                (inpainting, vec![sfx_patch]),
                (null_layer, vec![]),
            ],
            &shown,
            &painted,
            &regions,
            Value::Null,
        );
        let visible = |e: usize| doc["layers"][0]["elements"][e]["visible"].clone();
        assert_eq!(
            visible(0),
            json!(false),
            "an SFX with no patch is not drawn"
        );
        assert_eq!(visible(1), json!(true), "text typed into it by hand is");
        assert_eq!(visible(2), json!(true), "an SFX with a drawn patch is");
        assert_eq!(visible(3), json!(true), "dialogue is");
        assert_eq!(visible(4), json!(false), "a NULL element is hidden");
        assert_eq!(
            doc["layers"][2]["visible"],
            json!(false),
            "a NULL layer is hidden"
        );
    }

    #[test]
    fn a_chapter_project_archive_reads_back_page_by_page_with_no_nested_zips() {
        let inpainting = layer("inpainting", true);
        let el = patch(&inpainting, b"patch", b"mask");
        let doc_with_patch = page_project_document(
            2,
            &image(),
            &[(inpainting, vec![el])],
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
            Value::Null,
        );
        let plain_doc = page_project_document(
            1,
            &image(),
            &[],
            &HashSet::new(),
            &HashSet::new(),
            &HashMap::new(),
            Value::Null,
        );
        let cleanup: BTreeMap<String, Vec<u8>> = [
            (sha(b"patch"), b"patch".to_vec()),
            (sha(b"mask"), b"mask".to_vec()),
        ]
        .into_iter()
        .collect();
        let pages = vec![
            ChapterProjectPage {
                page_number: 2,
                document: doc_with_patch,
                original: (".png".into(), b"png bytes".to_vec()),
                cleanup_shas: cleanup.keys().cloned().collect(),
            },
            ChapterProjectPage {
                page_number: 1,
                document: plain_doc,
                original: (".jpg".into(), b"jpeg bytes".to_vec()),
                cleanup_shas: BTreeSet::new(),
            },
        ];
        let meta = json!({"chapterNumber": 3, "totalPages": 2, "pages": [{}, {}]});
        let files = chapter_project_entries(&meta, &pages, &cleanup, chrono::Utc::now());

        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names[0], "index.json");
        assert!(names.contains(&"pages/001/original.jpg"));
        assert!(names.contains(&"pages/002/project.json"));
        assert!(
            names.iter().all(|n| !n.ends_with(".zip")),
            "no archive inside the archive: {names:?}"
        );
        let index: Value = serde_json::from_slice(&files[0].1).expect("index is JSON");
        assert_eq!(index["format"], CHAPTER_PROJECT_FORMAT);
        assert_eq!(index["chapter"]["chapterNumber"], 3);
        assert!(index["chapter"].get("pages").is_none());

        // Zip it as try_build does and read it as the importer does.
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            let options: zip::write::FileOptions<'_, '_, ()> = zip::write::FileOptions::default();
            for (name, bytes) in &files {
                writer.start_file(name, options).expect("start");
                std::io::Write::write_all(&mut writer, bytes).expect("write");
            }
            writer.finish().expect("finish");
        }
        let contents = crate::archive::read_archive(&buf.into_inner()).expect("archive reads");
        let read = crate::routes::page::read_chapter_project(&contents.entries)
            .expect("chapter archive accepted");
        assert_eq!(read.len(), 2);
        assert_eq!(
            read[0].original,
            ("pages/001/original.jpg".to_string(), b"jpeg bytes".to_vec()),
            "pages come back in page order"
        );
        assert!(read[0].cleanup_assets.is_empty());
        let mut assets = read[1].cleanup_assets.clone();
        assets.sort();
        let expected: Vec<(String, Vec<u8>)> = cleanup.into_iter().collect();
        assert_eq!(assets, expected, "page 2 gets the files its patch names");
    }

    #[test]
    fn the_format_parameter_picks_the_kind() {
        assert_eq!(
            ExportKind::from_format(Some("project")),
            ExportKind::Project
        );
        assert_eq!(ExportKind::from_format(Some("zip")), ExportKind::Rendered);
        assert_eq!(ExportKind::from_format(None), ExportKind::Rendered);
        assert_eq!(ExportKind::Project.id_suffix(), "-project");
        assert_eq!(ExportKind::Rendered.id_suffix(), "");
    }
}
