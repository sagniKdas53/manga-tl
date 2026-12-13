//! Global pipeline settings — the slice of `SystemSettingsService` the series/chapters
//! endpoints need: key/value lookups against `system_settings` plus the env-provided
//! defaults (`@Value("${OCR_MODEL_PROVIDER:openrouter}")` etc.).
//!
//! NOT here (deliberately): the full getSettings() DTO and validateOverrides() depend on
//! ProviderConfigCache (providers.json + worker-published Redis config); they land with
//! the SettingsController slice.
//!
//! Effective-model rule mirrored from getSettings(): when the env default model is empty,
//! the first entry of its model LIST becomes the effective default.

use sqlx::PgPool;

use crate::providers::ProviderConfigCache;

/// Env-derived defaults, captured once at startup like Spring's @Value injection.
#[derive(Debug, Clone)]
pub struct PipelineDefaults {
    pub ocr_provider: String,
    pub ocr_model: String,
    pub ocr_model_list: Vec<String>,
    pub tl_provider: String,
    pub tl_model: String,
    pub tl_model_list: Vec<String>,
    pub qa_provider: String,
    pub qa_llm_model: String,
    pub qa_llm_model_list: Vec<String>,
    pub qa_vlm_model: String,
    pub qa_vlm_model_list: Vec<String>,
    /// PADDLEOCR_REC_MODEL fallback for the local OCR pair display value.
    pub paddle_rec_model: String,
    /// `TL_REFUSAL_FALLBACK_MODELS`: seeds the models to try when a translation model declines,
    /// for the deployment's translation provider, until a list is saved in Settings.
    pub tl_refusal_fallback_models: Vec<String>,
    /// `QA_VLM_FALLBACK_MODELS`: seeds the vision-QA alternates for the deployment's QA provider.
    pub qa_vlm_fallback_models: Vec<String>,
}

impl PipelineDefaults {
    pub fn from_env() -> Self {
        Self {
            ocr_provider: std::env::var("OCR_MODEL_PROVIDER").unwrap_or_default(),
            ocr_model: std::env::var("OCR_VLM_MODEL").unwrap_or_default(),
            ocr_model_list: parse_list(&std::env::var("OCR_VLM_MODEL_LIST").unwrap_or_default()),
            tl_provider: std::env::var("TL_MODEL_PROVIDER").unwrap_or_default(),
            tl_model: std::env::var("TL_LLM_MODEL").unwrap_or_default(),
            tl_model_list: parse_list(&std::env::var("TL_LLM_MODEL_LIST").unwrap_or_default()),
            qa_provider: std::env::var("QA_MODEL_PROVIDER").unwrap_or_default(),
            qa_llm_model: std::env::var("QA_LLM_MODEL").unwrap_or_default(),
            qa_llm_model_list: parse_list(&std::env::var("QA_LLM_MODEL_LIST").unwrap_or_default()),
            qa_vlm_model: std::env::var("QA_VLM_MODEL").unwrap_or_default(),
            qa_vlm_model_list: parse_list(&std::env::var("QA_VLM_MODEL_LIST").unwrap_or_default()),
            paddle_rec_model: std::env::var("PADDLEOCR_REC_MODEL")
                .unwrap_or_else(|_| "PP-OCRv6_medium_rec".into()),
            tl_refusal_fallback_models: parse_list(
                &std::env::var("TL_REFUSAL_FALLBACK_MODELS").unwrap_or_default(),
            ),
            qa_vlm_fallback_models: parse_list(
                &std::env::var("QA_VLM_FALLBACK_MODELS").unwrap_or_default(),
            ),
        }
    }
}

impl PipelineDefaults {
    /// The deployment's translation provider: `TL_MODEL_PROVIDER`, else `openrouter`.
    pub fn env_tl_provider(&self) -> String {
        or_default(self.tl_provider.clone(), "openrouter")
    }

    /// The deployment's QA provider: `QA_MODEL_PROVIDER`, else `openrouter`.
    pub fn env_qa_provider(&self) -> String {
        or_default(self.qa_provider.clone(), "openrouter")
    }
}

fn parse_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn or_default(value: String, default: &str) -> String {
    if value.is_empty() {
        default.to_string()
    } else {
        value
    }
}

fn effective(default_model: &str, list: &[String]) -> String {
    if !default_model.is_empty() {
        default_model.to_string()
    } else {
        list.first().cloned().unwrap_or_default()
    }
}

/// The global settings values ChapterDto resolution needs. Field names mirror the
/// SystemSettingsDto accessors used inside SeriesController.
#[derive(Debug, Clone, Default)]
pub struct GlobalSettings {
    pub ocr_provider: String,
    pub ocr_model: String,
    pub tl_provider: String,
    pub tl_model: String,
    pub qa_provider: String,
    pub qa_llm_model: String,
    pub qa_vlm_model: String,
    pub qa_mode: String,
    /// Global routing strategy (system_settings row; env has no default for it).
    pub routing_strategy: String,
    pub use_fallback_models: bool,
    /// How cleanup rebuilds the background under erased lettering: one of [`CLEANUP_MODES`].
    pub cleanup_mode: String,
    /// OCR grouping threshold in characters; see [`ocr_merge_threshold`].
    pub ocr_merge_threshold: f64,
    /// E2 (#180): set tilted text at its angle (`ocrTextAngle`, default on, owner D4 2026-10-10).
    pub ocr_text_angle: bool,
    /// Cleanup erases the outline or glow round lettering on art (`cleanupHaloGrow`, default on,
    /// as the worker's CLEANUP_HALO_GROW).
    pub cleanup_halo_grow: bool,
    /// Translation asks the model to declare a refusal in `refused` + `refusalReason` on every
    /// region (`refusalFields`, default off). Global only; the worker reads it from each job.
    pub refusal_fields: bool,
    /// Vision QA sees a sheet of region crops instead of the whole page (`qaVisionCrops`, default
    /// off). Global only.
    pub qa_vision_crops: bool,
    /// With crops on, a region that cannot be cropped is left out of vision QA and flagged for
    /// review, instead of the whole page being sent (`qaSkipUncroppable`, default off).
    pub qa_skip_uncroppable: bool,
    /// ProviderConfigCache.getDefaultModel("local","ocr") once Phase 3 lands; until then
    /// only the PADDLEOCR_REC_MODEL fallback path exists (documented deviation).
    pub local_ocr_model: String,
    /// Models to try, in order, when a translation model declines a region (refusal plan §1),
    /// for `tl_provider`. Only the first distinct eligible one is ever used for a region.
    pub tl_refusal_fallback_models: Vec<String>,
    /// Vision-QA alternates, in order, for `qa_provider`.
    pub qa_vlm_fallback_models: Vec<String>,
    /// Reasoning effort for translation calls (refusal plan §6): one of [`REASONING_EFFORTS`], or
    /// "" for the model's own default (no `reasoning` field, as before). Global only; each job
    /// snapshots it and the worker gates it by the model's published capability.
    pub tl_reasoning_effort: String,
    /// Reasoning effort for QA calls; same rules as `tl_reasoning_effort`.
    pub qa_reasoning_effort: String,
}

/// Settings keys of the two ordered model lists. Each is saved per provider (the key, a dot,
/// then the provider), because the IDs in it are that provider's catalog IDs: a job pinned to
/// another provider must not be handed them.
pub const TL_REFUSAL_FALLBACK_MODELS: &str = "tlRefusalFallbackModels";
pub const QA_VLM_FALLBACK_MODELS: &str = "qaVlmFallbackModels";

/// The storage key of a per-provider model list.
pub fn model_list_key(key: &str, provider: &str) -> String {
    format!("{key}.{}", provider.trim().to_lowercase())
}

/// Trimmed, de-duplicated (first occurrence wins), blanks dropped; order kept.
pub fn normalize_model_list(models: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for model in models {
        let model = model.trim();
        if !model.is_empty() && !out.iter().any(|m| m == model) {
            out.push(model.to_string());
        }
    }
    out
}

/// An ordered model list for `provider`.
///
/// A saved row wins, including a saved empty list: "saved empty" means the operator turned the
/// list off and must not be refilled from the environment. Only a provider with no row at all
/// is seeded, and only from the environment list of the deployment's own provider
/// (`env_provider`), since those IDs name that provider's models. An unreadable row counts as
/// unset.
pub async fn model_list_setting(
    pool: &PgPool,
    key: &str,
    provider: &str,
    env_provider: &str,
    env_seed: &[String],
) -> Vec<String> {
    let saved = sqlx::query_scalar::<_, String>(
        "SELECT setting_value FROM system_settings WHERE setting_key = $1",
    )
    .bind(model_list_key(key, provider))
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();
    if let Some(raw) = saved
        && let Ok(list) = serde_json::from_str::<Vec<String>>(&raw)
    {
        return normalize_model_list(&list);
    }
    if provider.trim().eq_ignore_ascii_case(env_provider.trim()) {
        normalize_model_list(env_seed)
    } else {
        Vec::new()
    }
}

/// Refusal plan §4: the refusal alternates a chapter's jobs use. Chapter, then series, then the
/// saved System Settings list for the chapter's resolved translation provider (the global list
/// when that is the global provider), then the environment seed, then none. A saved empty list
/// at any level stops the walk: "none here" is a choice, not a gap.
pub async fn resolve_tl_refusal_list(
    pool: &PgPool,
    global: &GlobalSettings,
    tl_provider: &str,
    chapter: Option<&[String]>,
    series: Option<&[String]>,
) -> Vec<String> {
    if let Some(list) = chapter.or(series) {
        return normalize_model_list(list);
    }
    if tl_provider.eq_ignore_ascii_case(&global.tl_provider) {
        return global.tl_refusal_fallback_models.clone();
    }
    let defaults = PipelineDefaults::from_env();
    model_list_setting(
        pool,
        TL_REFUSAL_FALLBACK_MODELS,
        tl_provider,
        &defaults.env_tl_provider(),
        &defaults.tl_refusal_fallback_models,
    )
    .await
}

/// A chapter or series refusal list as saved: `None` (absent or null) inherits; a list is trimmed,
/// de-duplicated and capped, and may be empty.
pub fn refusal_list_override(list: &Option<Vec<String>>) -> Option<sqlx::types::Json<Vec<String>>> {
    list.as_ref().map(|models| {
        let mut models = normalize_model_list(models);
        models.truncate(MAX_REFUSAL_OVERRIDE_MODELS);
        sqlx::types::Json(models)
    })
}

/// The longest chapter or series refusal list kept. The worker uses only the first eligible entry.
pub const MAX_REFUSAL_OVERRIDE_MODELS: usize = 16;

/// Whether a list has been saved for `provider` (an explicit empty list counts).
pub async fn model_list_saved(pool: &PgPool, key: &str, provider: &str) -> bool {
    sqlx::query_scalar::<_, String>(
        "SELECT setting_value FROM system_settings WHERE setting_key = $1",
    )
    .bind(model_list_key(key, provider))
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .is_some_and(|raw| serde_json::from_str::<Vec<String>>(&raw).is_ok())
}

/// Saves an ordered model list for `provider` as a JSON array (normalized first).
pub async fn save_model_list(
    pool: &PgPool,
    key: &str,
    provider: &str,
    models: &[String],
) -> Result<(), sqlx::Error> {
    let json = serde_json::to_string(&normalize_model_list(models)).unwrap_or_else(|_| "[]".into());
    save_setting(pool, &model_list_key(key, provider), &json).await
}

/// Cleanup reconstruction modes the worker understands (`cleanup_reconstruct.py`):
/// - `auto`: TELEA on flat interiors, AOT-GAN on structured ones (the R3 default);
/// - `telea` / `aot`: one method everywhere, for comparing them;
/// - `off`: no cleanup — text is drawn over the source with its halo (R2 behaviour).
pub const CLEANUP_MODES: &[&str] = &["auto", "telea", "aot", "off"];

/// A cleanup mode as stored, or `auto` for anything unrecognised.
pub fn cleanup_mode(value: &str) -> String {
    let value = value.trim().to_ascii_lowercase();
    if CLEANUP_MODES.contains(&value.as_str()) {
        value
    } else {
        "auto".into()
    }
}

/// Reasoning efforts the worker understands, highest to lowest (OpenRouter's `reasoning.effort`).
pub const REASONING_EFFORTS: &[&str] =
    &["max", "xhigh", "high", "medium", "low", "minimal", "none"];

/// A reasoning effort as stored, or "" (model default) for anything unrecognised.
pub fn reasoning_effort(value: &str) -> String {
    let value = value.trim().to_ascii_lowercase();
    if REASONING_EFFORTS.contains(&value.as_str()) {
        value
    } else {
        String::new()
    }
}

/// OCR fragment grouping: join two fragments when the white space between them is under this many
/// characters. The worker's own `OCR_MERGE_THRESHOLD` (0.35) is the measured default; the floor is
/// `fragment_grouping.MIN_THRESHOLD_RATIO`, which the area gate halves down to.
pub const OCR_MERGE_THRESHOLD_DEFAULT: f64 = 0.35;
pub const OCR_MERGE_THRESHOLD_RANGE: (f64, f64) = (0.05, 3.0);

/// A grouping threshold as sent to the worker: clamped, or the default when not a number.
pub fn ocr_merge_threshold(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(OCR_MERGE_THRESHOLD_RANGE.0, OCR_MERGE_THRESHOLD_RANGE.1)
    } else {
        OCR_MERGE_THRESHOLD_DEFAULT
    }
}

/// Where text sits inside its box: an inset on every side that scales with the box (a percentage
/// of its shorter side, raised to a min px and capped at a max px), then the share of what is left
/// that text may use.
/// One definition for the editor (via the settings route), the scene builder (per-object
/// `style.padding`) and the renderer (the safety percent rides on each render job).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextBoxGeometry {
    /// 0–50. Zero turns padding off (unless a min px is set).
    pub padding_percent: i32,
    /// 0–64. A floor for small boxes; zero means none. Never more than a quarter of the box's
    /// shorter side, so a tiny box keeps room for text.
    pub padding_min_px: i32,
    /// 0–64. Zero turns padding off; it wins over the min.
    pub padding_max_px: i32,
    /// 1–100.
    pub safety_percent: i32,
}

impl TextBoxGeometry {
    /// Chosen to reproduce the exports as they were before these settings reached the renderer:
    /// a flat 4 px (every box at least 100 px across gets exactly that) and no safety shrink.
    pub const DEFAULT: TextBoxGeometry = TextBoxGeometry {
        padding_percent: 4,
        padding_min_px: 0,
        padding_max_px: 4,
        safety_percent: 100,
    };

    pub fn clamped(
        padding_percent: i32,
        padding_min_px: i32,
        padding_max_px: i32,
        safety_percent: i32,
    ) -> Self {
        TextBoxGeometry {
            padding_percent: padding_percent.clamp(0, 50),
            padding_min_px: padding_min_px.clamp(0, 64),
            padding_max_px: padding_max_px.clamp(0, 64),
            safety_percent: safety_percent.clamp(1, 100),
        }
    }

    /// The inset, in px, for a box of this size.
    pub fn padding_px(&self, width: f64, height: f64) -> f64 {
        let short = width.min(height).max(0.0);
        let scaled = short * f64::from(self.padding_percent) / 100.0;
        let floor = f64::from(self.padding_min_px).min(short / 4.0);
        scaled.max(floor).min(f64::from(self.padding_max_px))
    }
}

async fn int_setting(pool: &PgPool, key: &str, default: i32) -> i32 {
    setting_value(pool, key, &default.to_string())
        .await
        .trim()
        .parse::<i32>()
        .unwrap_or(default)
}

pub async fn text_box_geometry(pool: &PgPool) -> TextBoxGeometry {
    let d = TextBoxGeometry::DEFAULT;
    TextBoxGeometry::clamped(
        int_setting(pool, "textBoxPaddingPercent", d.padding_percent).await,
        int_setting(pool, "textBoxPaddingMinPx", d.padding_min_px).await,
        int_setting(pool, "textBoxPaddingMaxPx", d.padding_max_px).await,
        int_setting(pool, "textBoxSafetyPercent", d.safety_percent).await,
    )
}

/// The owner's custom model IDs (`customModels`, a JSON list); empty when unset or unreadable.
pub async fn custom_models(pool: &PgPool) -> Vec<crate::providers::CustomModel> {
    let raw = setting_value(pool, "customModels", "[]").await;
    let parsed: Vec<crate::providers::CustomModel> = serde_json::from_str(&raw).unwrap_or_default();
    crate::providers::normalize_custom_models(&parsed)
}

pub async fn setting_value(pool: &PgPool, key: &str, default: &str) -> String {
    sqlx::query_scalar::<_, String>(
        "SELECT setting_value FROM system_settings WHERE setting_key = $1",
    )
    .bind(key)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .unwrap_or_else(|| default.to_string())
}

/// Upsert mirroring saveSetting(): nulls are skipped by CALLERS (Java checks before calling).
/// A database error comes back to the caller, which answers the request with it (#238: a value
/// too long for the old varchar(255) column used to panic the handler).
pub async fn save_setting(pool: &PgPool, key: &str, value: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO system_settings (setting_key, setting_value, updated_at) \
         VALUES ($1, $2, now()) \
         ON CONFLICT (setting_key) DO UPDATE SET setting_value = EXCLUDED.setting_value, updated_at = now()",
    )
    .bind(key)
    .bind(value)
    .execute(pool)
    .await?;
    Ok(())
}

/// A global model slot: the saved choice, else the deployment's env variable, else the model the
/// provider catalog names as the default for `provider`.
///
/// Without the last step a fresh install showed every model blank -- `.env` ships those variables
/// commented out -- and `qaMode: auto` with no models silently skipped QA.
///
/// Nothing is written back. A blank saved row counts as unset: the settings dialog saves every
/// field, so a save made while a slot was blank leaves an empty string behind, and that must not
/// keep the slot blank for good. With no catalog yet (the worker publishes it) the slot is empty.
async fn model_setting(
    pool: &PgPool,
    providers: &ProviderConfigCache,
    key: &str,
    from_env: String,
    provider: &str,
    task: &str,
) -> String {
    let saved = setting_value(pool, key, "").await;
    if !saved.trim().is_empty() {
        return saved;
    }
    if !from_env.is_empty() {
        return from_env;
    }
    providers
        .get_default_model(provider, task)
        .unwrap_or_default()
}

pub async fn load_global_settings(
    pool: &PgPool,
    defaults: &PipelineDefaults,
    providers: &ProviderConfigCache,
) -> GlobalSettings {
    // Compose ships these two env vars with real values; application.yml defaults are
    // openrouter/auto. Empty env falls back to those same constants.
    let ocr_provider = or_default(defaults.ocr_provider.clone(), "openrouter");
    let tl_provider = defaults.env_tl_provider();
    let qa_provider = defaults.env_qa_provider();

    // The providers come first: an unset model takes the default of the provider in force.
    let env_tl_provider = tl_provider.clone();
    let env_qa_provider = qa_provider.clone();
    let ocr_provider = setting_value(pool, "ocrProvider", &ocr_provider).await;
    let tl_provider = setting_value(pool, "tlProvider", &tl_provider).await;
    let qa_provider = setting_value(pool, "qaProvider", &qa_provider).await;
    let tl_provider_for_lists = tl_provider.clone();
    let qa_provider_for_lists = qa_provider.clone();

    GlobalSettings {
        ocr_model: model_setting(
            pool,
            providers,
            "ocrModel",
            effective(&defaults.ocr_model, &defaults.ocr_model_list),
            &ocr_provider,
            "ocr",
        )
        .await,
        tl_model: model_setting(
            pool,
            providers,
            "tlModel",
            effective(&defaults.tl_model, &defaults.tl_model_list),
            &tl_provider,
            "tl",
        )
        .await,
        qa_llm_model: model_setting(
            pool,
            providers,
            "qaLlmModel",
            effective(&defaults.qa_llm_model, &defaults.qa_llm_model_list),
            &qa_provider,
            "qaLLM",
        )
        .await,
        qa_mode: setting_value(pool, "qaMode", "auto").await,
        qa_vlm_model: model_setting(
            pool,
            providers,
            "qaVlmModel",
            effective(&defaults.qa_vlm_model, &defaults.qa_vlm_model_list),
            &qa_provider,
            "qaVLM",
        )
        .await,
        ocr_provider,
        tl_provider,
        qa_provider,
        routing_strategy: setting_value(pool, "routingStrategy", "lowest-cost").await,
        use_fallback_models: setting_value(pool, "useFallbackModels", "true").await == "true",
        cleanup_mode: cleanup_mode(&setting_value(pool, "cleanupMode", "auto").await),
        ocr_merge_threshold: ocr_merge_threshold(
            setting_value(pool, "ocrMergeThreshold", "")
                .await
                .trim()
                .parse::<f64>()
                .unwrap_or(OCR_MERGE_THRESHOLD_DEFAULT),
        ),
        ocr_text_angle: setting_value(pool, "ocrTextAngle", "true").await.trim() != "false",
        cleanup_halo_grow: setting_value(pool, "cleanupHaloGrow", "true").await.trim() != "false",
        refusal_fields: setting_value(pool, "refusalFields", "false").await.trim() == "true",
        qa_vision_crops: setting_value(pool, "qaVisionCrops", "false").await.trim() == "true",
        qa_skip_uncroppable: setting_value(pool, "qaSkipUncroppable", "false")
            .await
            .trim()
            == "true",
        local_ocr_model: defaults.paddle_rec_model.clone(),
        tl_refusal_fallback_models: model_list_setting(
            pool,
            TL_REFUSAL_FALLBACK_MODELS,
            &tl_provider_for_lists,
            &env_tl_provider,
            &defaults.tl_refusal_fallback_models,
        )
        .await,
        qa_vlm_fallback_models: model_list_setting(
            pool,
            QA_VLM_FALLBACK_MODELS,
            &qa_provider_for_lists,
            &env_qa_provider,
            &defaults.qa_vlm_fallback_models,
        )
        .await,
        tl_reasoning_effort: reasoning_effort(&setting_value(pool, "tlReasoningEffort", "").await),
        qa_reasoning_effort: reasoning_effort(&setting_value(pool, "qaReasoningEffort", "").await),
    }
}

#[cfg(test)]
mod text_box_geometry_tests {
    use super::*;

    #[test]
    fn padding_scales_with_the_box_and_stops_at_the_cap() {
        let g = TextBoxGeometry::clamped(6, 0, 12, 95);
        assert!(
            (g.padding_px(40.0, 300.0) - 2.4).abs() < 1e-9,
            "6% of a 40 px short side"
        );
        assert_eq!(g.padding_px(300.0, 400.0), 12.0, "18 px capped at 12");
    }

    #[test]
    fn zero_percent_or_zero_cap_turns_padding_off() {
        assert_eq!(
            TextBoxGeometry::clamped(0, 0, 12, 95).padding_px(300.0, 300.0),
            0.0
        );
        assert_eq!(
            TextBoxGeometry::clamped(6, 0, 0, 95).padding_px(300.0, 300.0),
            0.0
        );
    }

    #[test]
    fn the_default_reproduces_the_old_flat_four_px_on_ordinary_boxes() {
        let d = TextBoxGeometry::DEFAULT;
        assert_eq!(d.padding_px(120.0, 180.0), 4.0);
        assert_eq!(d.safety_percent, 100);
    }

    #[test]
    fn out_of_range_values_are_clamped_and_unknown_modes_are_auto() {
        assert_eq!(
            TextBoxGeometry::clamped(90, -3, 900, 0),
            TextBoxGeometry {
                padding_percent: 50,
                padding_min_px: 0,
                padding_max_px: 64,
                safety_percent: 1
            }
        );
        assert_eq!(cleanup_mode(" AOT "), "aot");
        assert_eq!(cleanup_mode("lama"), "auto");
        assert_eq!(reasoning_effort(" High "), "high");
        assert_eq!(reasoning_effort("none"), "none");
        assert_eq!(reasoning_effort("extreme"), "");
        assert_eq!(reasoning_effort(""), "");
        assert_eq!(ocr_merge_threshold(0.0), OCR_MERGE_THRESHOLD_RANGE.0);
        assert_eq!(ocr_merge_threshold(9.0), OCR_MERGE_THRESHOLD_RANGE.1);
        assert_eq!(ocr_merge_threshold(f64::NAN), OCR_MERGE_THRESHOLD_DEFAULT);
        assert_eq!(ocr_merge_threshold(0.8), 0.8);
    }

    #[test]
    fn a_min_px_lifts_small_boxes_but_the_max_and_a_quarter_of_the_box_still_win() {
        let g = TextBoxGeometry::clamped(4, 6, 10, 100);
        assert_eq!(g.padding_px(50.0, 300.0), 6.0, "4% of 50 is 2, lifted to 6");
        assert_eq!(
            g.padding_px(200.0, 300.0),
            8.0,
            "4% of 200 is 8, already above the min"
        );
        assert_eq!(g.padding_px(1000.0, 1000.0), 10.0, "capped");
        assert_eq!(g.padding_px(16.0, 40.0), 4.0, "a quarter of a 16 px box");
        let min_over_max = TextBoxGeometry::clamped(4, 12, 5, 100);
        assert_eq!(min_over_max.padding_px(50.0, 50.0), 5.0, "the max wins");
        assert_eq!(
            TextBoxGeometry::DEFAULT.padding_px(50.0, 300.0),
            2.0,
            "default min 0 changes nothing"
        );
    }
}
