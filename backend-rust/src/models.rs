//! Database entities — one struct per table, mapped 1:1 from `database/init.sql`.
//!
//! Phase-1 note: these structs are declared before the repositories that query them
//! (Phase 2), so "never constructed" warnings are expected and silenced once, here.

#![allow(dead_code)]
//!
//! Rust refresher:
//! - `#[derive(...)]` generates trait implementations for free:
//!     * `sqlx::FromRow` -> lets sqlx build this struct from a `SELECT *` row
//!       (column names must match field names)
//!     * `serde::Serialize` / `Deserialize` <-> JSON (our Jackson replacement)
//!     * `Debug` (println), `Clone` (.clone())
//! - `Option<T>` marks nullable columns exactly like `@Nullable`.
//! - `Uuid`, `DateTime<Utc>` map to Postgres `uuid` / `timestamptz` via sqlx's
//!   `uuid` and `chrono` features.
//! - Columns named `type` collide with the Rust keyword, so fields are called
//!   `job_type`/`layer_type` and renamed back to `"type"` for both SQL and JSON,
//!   keeping the wire format identical to the Java backend.
//!
//! NOTE ON PARITY: these mirror Hibernate entities, but every repository query is
//! hand-written against THIS schema (the Java side runs `ddl-auto: validate` with
//! init.sql as the single source of truth — same philosophy here).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

// ---------------------------------------------------------------- users

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub display_name: String,
    pub email: String,
    /// Never serialized to API responses — controllers must expose a DTO without it.
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub role: String,
}

// ---------------------------------------------------------------- series

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Series {
    pub id: Uuid,
    pub cover_image_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub metadata_json: Option<serde_json::Value>,
    pub ocr_model: Option<String>,
    pub ocr_provider: Option<String>,
    pub original_language: String,
    pub qa_llm_model: Option<String>,
    pub qa_mode: Option<String>,
    pub qa_provider: Option<String>,
    pub qa_vlm_model: Option<String>,
    pub reading_direction: String,
    pub source_language: Option<String>,
    pub target_language: Option<String>,
    pub title: String,
    pub tl_model: Option<String>,
    pub tl_provider: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub routing_strategy: Option<String>,
    pub cleanup_mode: Option<String>,
    pub ocr_merge_threshold: Option<f64>,
    /// E2 (#180): set tilted text at its angle; NULL = use System Settings (`ocrTextAngle`).
    #[sqlx(default)]
    pub ocr_text_angle: Option<bool>,
    /// Cleanup erases the outline or glow round lettering on art; NULL = use System Settings
    /// (`cleanupHaloGrow`).
    #[sqlx(default)]
    pub cleanup_halo_grow: Option<bool>,
    pub use_fallback_models: Option<bool>,
    pub created_by: Option<Uuid>,
    /// #226: `series` or `oneshot` (a series holding exactly one chapter; the API keeps it at
    /// one). Defaulted only so `SELECT *` elsewhere tolerates a missing column; the series
    /// routes name `kind` in SQL, so 2026-10-19-oneshot-series-kind.sql must run before this
    /// backend starts.
    #[sqlx(default)]
    pub kind: String,
    /// Refusal plan §4: the ordered refusal alternates for this series' chapters. NULL inherits
    /// System Settings; an empty list means none.
    #[sqlx(default)]
    pub tl_refusal_fallback_models: Option<sqlx::types::Json<Vec<String>>>,
    /// Model sync (#441): this row's own fallback lists per stage; NULL inherits every stage.
    #[sqlx(default)]
    pub fallback_models: Option<sqlx::types::Json<crate::settings::FallbackOverrides>>,
}

// ---------------------------------------------------------------- chapters

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub id: Uuid,
    pub chapter_number: f64,
    pub cover_image_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub ocr_model: Option<String>,
    pub ocr_provider: Option<String>,
    pub qa_llm_model: Option<String>,
    pub qa_mode: Option<String>,
    pub qa_provider: Option<String>,
    pub qa_vlm_model: Option<String>,
    pub summary_generated_at: Option<DateTime<Utc>>,
    pub summary_json: Option<serde_json::Value>,
    pub title: Option<String>,
    pub tl_model: Option<String>,
    pub tl_provider: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub use_context_memory: bool,
    pub use_fallback_models: Option<bool>,
    pub routing_strategy: Option<String>,
    pub cleanup_mode: Option<String>,
    pub ocr_merge_threshold: Option<f64>,
    /// E2 (#180): NULL = the series' value, then System Settings.
    #[sqlx(default)]
    pub ocr_text_angle: Option<bool>,
    /// NULL = the series' value, then System Settings (`cleanupHaloGrow`).
    #[sqlx(default)]
    pub cleanup_halo_grow: Option<bool>,
    pub series_id: Uuid,
    /// Refusal plan §4: NULL inherits the series' list, then System Settings; empty means none.
    #[sqlx(default)]
    pub tl_refusal_fallback_models: Option<sqlx::types::Json<Vec<String>>>,
    /// Model sync (#441): this row's own fallback lists per stage; NULL inherits every stage.
    #[sqlx(default)]
    pub fallback_models: Option<sqlx::types::Json<crate::settings::FallbackOverrides>>,
}

// ---------------------------------------------------------------- pages

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub id: Uuid,
    pub page_number: i32,
    pub chapter_id: Uuid,
    pub image_id: Uuid,
    pub last_edited_at: Option<DateTime<Utc>>,
    pub last_rendered_at: Option<DateTime<Utc>>,
    pub scene_revision: i32,
    pub input_generation: i32,
    /// Last hand edit in the editor (`page_freshness::advance_page_revision_by_hand`).
    #[serde(skip)]
    pub hand_edited_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------- images

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub filename: String,
    pub hash: Option<String>,
    pub height: Option<i32>,
    pub width: Option<i32>,
    pub last_edited_at: Option<DateTime<Utc>>,
    pub last_rendered_at: Option<DateTime<Utc>>,
    pub storage_path: String,
    pub thumbnail_storage_path: Option<String>,
    pub reader_storage_path: Option<String>,
    pub created_by: Option<Uuid>,
}

// ---------------------------------------------------------------- mask polygons

/// Java maps the jsonb `mask_polygon` columns through String entity fields, so its
/// wire format is the polygon's JSON text re-encoded as a JSON string (every
/// frontend consumer JSON.parse()s it), while the DB stores the parsed structure.
/// The port originally emitted raw arrays, which made JSON.parse throw in the
/// reader and broke polygon masks entirely (Phase-4 drift fix).
pub(crate) mod mask_polygon_wire {
    use serde::{Deserialize as _, Deserializer, Serializer};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(v: &Option<Value>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(v) if !v.is_null() => s.serialize_some(&v.to_string()),
            _ => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
        Ok(super::normalize_mask_polygon(Value::deserialize(d)?))
    }
}

/// Normalizes inbound polygons to the stored jsonb shape: strings that parse as
/// JSON are unwrapped to their structure, null drops out, everything else passes
/// through. Apply before binding user/callback input into mask_polygon.
pub(crate) fn normalize_mask_polygon(raw: serde_json::Value) -> Option<serde_json::Value> {
    match raw {
        serde_json::Value::Null => None,
        serde_json::Value::String(text) => {
            Some(serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text)))
        }
        other => Some(other),
    }
}

// ---------------------------------------------------------------- panels

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    pub id: Uuid,
    pub bbox_x: i32,
    pub bbox_y: i32,
    pub bbox_w: i32,
    pub bbox_h: i32,
    pub grid_col: Option<i32>,
    pub grid_row: Option<i32>,
    pub reading_order: i32,
    pub image_id: Uuid,
}

// ---------------------------------------------------------------- ocr regions

/// OCR region: one speech balloon / SFX block detected by the worker.
/// This is the table the whole translation pipeline revolves around.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct OcrRegion {
    pub id: Uuid,
    pub approved: Option<bool>,
    pub background_color: Option<String>,
    pub bbox_x: i32,
    pub bbox_y: i32,
    pub bbox_w: i32,
    pub bbox_h: i32,
    pub bubble_x: Option<i32>,
    pub bubble_y: Option<i32>,
    pub bubble_w: Option<i32>,
    pub bubble_h: Option<i32>,
    pub bubble_id: Option<String>,
    pub bubble_reading_order: Option<i32>,
    pub confidence: Option<f64>,
    pub detected_language: String,
    pub detection_confidence: Option<f64>,
    #[serde(with = "mask_polygon_wire", default)]
    pub mask_polygon: Option<serde_json::Value>,
    pub ocr_score: Option<f64>,
    pub ownership_provenance: Option<serde_json::Value>,
    pub panel_reading_order: Option<i32>,
    pub qa_feedback: Option<String>,
    pub qa_score: Option<f64>,
    pub qa_status: Option<String>,
    pub region_type: Option<String>,
    pub rotation: Option<f64>,
    pub safe_text_x: Option<i32>,
    pub safe_text_y: Option<i32>,
    pub safe_text_w: Option<i32>,
    pub safe_text_h: Option<i32>,
    pub text: Option<String>,
    pub translated_text: Option<String>,
    pub translation_failed: Option<bool>,
    /// Why the last translation attempt produced nothing: refused, unreadable, unavailable or
    /// rejected. The Reader needs it to say the *model* declined rather than letting the user
    /// suspect the app or the provider. Describes the last attempt, is cleared as soon as an
    /// attempt produces text, and is never read to decide routing.
    pub translation_failure_reason: Option<String>,
    /// The model's last stated reason for declining. Kept across later attempts that fail without
    /// stating one (the refusal fields switched off, say), cleared when an attempt produces text.
    /// Shown as the model's claim, not as a finding about the artwork -- a refusal is often the
    /// model overstepping, not the page.
    pub translation_refusal_detail: Option<String>,
    pub translation_score: Option<f64>,
    pub page_id: Uuid,
    pub panel_id: Option<Uuid>,
    // R3 glyph-mask cleanup: worker-computed, worker-uploaded assets. A NULL
    // cleanup_patch_asset_id means `build_pipeline_scene` falls through to
    // `legacy_patch_and_mask`'s flat fill, same as before R3 landed.
    pub cleanup_mask_asset_id: Option<String>,
    pub cleanup_mask_sha256: Option<String>,
    pub cleanup_mask_byte_length: Option<i64>,
    pub cleanup_patch_asset_id: Option<String>,
    pub cleanup_patch_sha256: Option<String>,
    pub cleanup_patch_byte_length: Option<i64>,
    pub cleanup_bounds: Option<serde_json::Value>,
    pub cleanup_generator_sha256: Option<String>,
    pub cleanup_diagnostics: Option<serde_json::Value>,
    // E2 (#180): for a region the worker turned (`rotation` != 0), the box along its text: the
    // level box that, turned by `rotation` about its own centre, covers the text. NULL for a level
    // region, which keeps the bubble/safe-text/bbox chain in `text_box_geometry`.
    #[sqlx(default)]
    pub text_area_x: Option<f64>,
    #[sqlx(default)]
    pub text_area_y: Option<f64>,
    #[sqlx(default)]
    pub text_area_w: Option<f64>,
    #[sqlx(default)]
    pub text_area_h: Option<f64>,
}

// ---------------------------------------------------------------- layers

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Layer {
    pub id: Uuid,
    pub created_at: DateTime<Utc>,
    pub metadata_json: Option<serde_json::Value>,
    pub target_language: Option<String>,
    /// DB column and JSON field are both `"type"`; see module docs about keywords.
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub layer_type: String,
    pub visible: Option<bool>,
    pub z_order: i32,
    pub page_id: Uuid,
    /// F3 (#178): the group this layer sits in; see `crate::layer_tree`.
    #[sqlx(default)]
    #[serde(default)]
    pub parent_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct LayerElement {
    pub id: Uuid,
    pub auto_size: Option<bool>,
    pub background_color: Option<String>,
    pub box_shape: Option<String>,
    pub edited_at: Option<DateTime<Utc>>,
    pub font: Option<String>,
    pub font_style: Option<String>,
    pub font_weight: Option<String>,
    pub is_manually_edited: Option<bool>,
    #[serde(with = "mask_polygon_wire", default)]
    pub mask_polygon: Option<serde_json::Value>,
    pub max_height: Option<i32>,
    pub max_width: Option<i32>,
    pub overflow: Option<bool>,
    pub rotation: Option<f64>,
    pub size: Option<f64>,
    pub text: Option<String>,
    pub text_color: Option<String>,
    pub visible: Option<bool>,
    pub word_wrap: Option<bool>,
    pub x: f64,
    pub y: f64,
    pub layer_id: Uuid,
    pub region_id: Option<Uuid>,
    /// Tracker R7: set only on an Inpainting element; see `crate::inpainting::CleanupRef`.
    #[sqlx(default)]
    #[serde(default)]
    pub cleanup_ref: Option<serde_json::Value>,
    /// Tracker R7: an Inpainting element's opacity in [0, 1]; NULL is opaque.
    #[sqlx(default)]
    #[serde(default)]
    pub opacity: Option<f64>,
    /// #237: an Inpainting element hidden by hiding its region's text; showing the text again
    /// shows it. The editor sets it; nothing renders from it.
    #[sqlx(default)]
    #[serde(default)]
    pub hidden_with_text: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LayerEditHistory {
    pub id: Uuid,
    pub edited_at: DateTime<Utc>,
    pub new_value_json: Option<serde_json::Value>,
    pub previous_value_json: Option<serde_json::Value>,
    pub edited_by: Option<Uuid>,
    pub layer_element_id: Uuid,
}

// ---------------------------------------------------------------- conversations

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Conversation {
    pub id: Uuid,
    pub scene_type: String,
    pub page_id: Uuid,
}

/// Join table ordering conversations within a scene.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRegion {
    pub conversation_id: Uuid,
    pub region_id: Uuid,
    pub position: i32,
}

// ---------------------------------------------------------------- jobs

/// Pipeline job row. Note: `id` is a varchar (worker-assigned), NOT a uuid.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub attempt: Option<i32>,
    pub callback_applied_at: Option<DateTime<Utc>>,
    pub created_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub image_id: Option<Uuid>,
    pub page_id: Option<Uuid>,
    pub max_attempts: Option<i32>,
    /// Raw JSON payload sent to the worker, stored as text.
    pub payload: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub status: String,
    pub input_generation: i32,
    pub lease_token: Option<String>,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub heartbeat_at: Option<DateTime<Utc>>,
    pub progress_at: Option<DateTime<Utc>>,
    pub progress_count: i32,
    pub trace_id: Option<String>,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    pub job_type: String,
    pub updated_at: Option<DateTime<Utc>>,
    /// Refusal plan §5: a PENDING job deferred because every route it could use is parked is not
    /// dispatched before this time. NULL for every other job. `default` so queries that name
    /// their columns need not list it.
    #[sqlx(default)]
    pub not_before: Option<DateTime<Utc>>,
}

/// Immutable `page-scene/v1` snapshot. The API path that binds the external page UUID
/// is intentionally deferred to B05; this row never accepts a legacy scene version.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PageSceneSnapshot {
    pub page_id: Uuid,
    pub revision: i32,
    pub contract_version: String,
    pub source_sha256: String,
    pub logical_scene_sha256: String,
    pub scene_json: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPageSceneSnapshot {
    pub page_id: Uuid,
    pub revision: i32,
    pub contract_version: String,
    pub source_sha256: String,
    pub logical_scene_sha256: String,
    pub scene_json: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PageSceneOwner {
    pub page_id: Uuid,
    pub revision: i32,
    pub owner_id: String,
    pub policy_kind: String,
    pub policy_action: String,
    pub policy_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPageSceneOwner {
    pub owner_id: String,
    pub policy_kind: String,
    pub policy_action: String,
    pub policy_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PageSceneAsset {
    pub page_id: Uuid,
    pub revision: i32,
    pub asset_id: String,
    pub asset_kind: String,
    pub asset_sha256: String,
    pub byte_length: i64,
    pub mime_type: String,
    pub storage_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewPageSceneAsset {
    pub asset_id: String,
    pub asset_kind: String,
    pub asset_sha256: String,
    pub byte_length: i64,
    pub mime_type: String,
    pub storage_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct PageRenderJob {
    pub job_id: String,
    pub page_id: Uuid,
    pub page_revision: i32,
    pub logical_scene_sha256: String,
    pub rendered_png_sha256: Option<String>,
    pub rendered_png_storage_path: Option<String>,
    pub renderer_build_sha256: Option<String>,
    pub browser_build_sha256: Option<String>,
    pub status: String,
    pub diagnostics_json: serde_json::Value,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct JobCost {
    pub id: Uuid,
    pub job_id: Option<String>,
    pub image_id: Uuid,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub prompt_tokens: Option<i32>,
    pub completion_tokens: Option<i32>,
    pub estimated_cost: Option<f64>,
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------- settings

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct SystemSetting {
    pub setting_key: String,
    pub setting_value: String,
    pub updated_at: DateTime<Utc>,
}

/// Per-model token pricing used by CostEstimationService.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ModelRate {
    pub model_id: String,
    pub provider: Option<String>,
    pub prompt_price: Option<f64>,
    pub completion_price: Option<f64>,
    pub updated_at: Option<DateTime<Utc>>,
}
