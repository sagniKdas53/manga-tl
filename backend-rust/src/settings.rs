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
    /// `TL_FALLBACK_MODEL`: the worker's second translation model. It joins the end of the
    /// translation fallback list's seed (model sync: env lists only seed the Settings lists).
    pub tl_fallback_model: String,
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
            tl_fallback_model: std::env::var("TL_FALLBACK_MODEL")
                .unwrap_or_default()
                .trim()
                .to_string(),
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

    /// The deployment's OCR provider: `OCR_MODEL_PROVIDER`, else `openrouter`.
    pub fn env_ocr_provider(&self) -> String {
        or_default(self.ocr_provider.clone(), "openrouter")
    }

    /// The deployment's own provider for a stage: the one its env seed names models of.
    pub fn env_provider(&self, stage: FallbackStage) -> String {
        match stage {
            FallbackStage::Ocr => self.env_ocr_provider(),
            FallbackStage::Tl => self.env_tl_provider(),
            FallbackStage::QaLlm | FallbackStage::QaVlm => self.env_qa_provider(),
        }
    }

    /// The env lists that seed a stage's fallback list until one is saved in Settings.
    pub fn fallback_seed(&self, stage: FallbackStage) -> Vec<String> {
        match stage {
            FallbackStage::Ocr => self.ocr_model_list.clone(),
            FallbackStage::Tl => {
                let mut seed = self.tl_model_list.clone();
                if !self.tl_fallback_model.is_empty() {
                    seed.push(self.tl_fallback_model.clone());
                }
                seed
            }
            FallbackStage::QaLlm => self.qa_llm_model_list.clone(),
            FallbackStage::QaVlm => self.qa_vlm_fallback_models.clone(),
        }
    }
}

/// A pipeline stage with an ordered "models to try next" list (model sync, manga-tl #441).
///
/// Separate from the translation refusal list on purpose: refusal alternates are picked for being
/// permissive, these for being good substitutes when a model fails or is retired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackStage {
    Ocr,
    Tl,
    QaLlm,
    QaVlm,
}

impl FallbackStage {
    pub const ALL: [FallbackStage; 4] = [
        FallbackStage::Ocr,
        FallbackStage::Tl,
        FallbackStage::QaLlm,
        FallbackStage::QaVlm,
    ];

    /// The Settings key the per-provider list is saved under ([`model_list_key`]).
    pub fn settings_key(self) -> &'static str {
        match self {
            FallbackStage::Ocr => OCR_FALLBACK_MODELS,
            FallbackStage::Tl => TL_FALLBACK_MODELS,
            FallbackStage::QaLlm => QA_LLM_FALLBACK_MODELS,
            FallbackStage::QaVlm => QA_VLM_FALLBACK_MODELS,
        }
    }

    /// The catalog task its models must offer.
    pub fn task(self) -> &'static str {
        match self {
            FallbackStage::Ocr => "ocr",
            FallbackStage::Tl => "tl",
            FallbackStage::QaLlm => "qaLLM",
            FallbackStage::QaVlm => "qaVLM",
        }
    }

    /// The key a job snapshot carries the resolved list under; the worker reads these names.
    /// Translation keeps `tlModelList`, which the worker already reads as its ordinary alternates.
    pub fn job_key(self) -> &'static str {
        match self {
            FallbackStage::Ocr => "ocrFallbackModels",
            FallbackStage::Tl => "tlModelList",
            FallbackStage::QaLlm => "qaLlmFallbackModels",
            FallbackStage::QaVlm => "qaVlmFallbackModels",
        }
    }

    /// The global provider of this stage.
    pub fn provider(self, global: &GlobalSettings) -> &str {
        match self {
            FallbackStage::Ocr => &global.ocr_provider,
            FallbackStage::Tl => &global.tl_provider,
            FallbackStage::QaLlm | FallbackStage::QaVlm => &global.qa_provider,
        }
    }

    /// The global primary model of this stage.
    pub fn model(self, global: &GlobalSettings) -> &str {
        match self {
            FallbackStage::Ocr => &global.ocr_model,
            FallbackStage::Tl => &global.tl_model,
            FallbackStage::QaLlm => &global.qa_llm_model,
            FallbackStage::QaVlm => &global.qa_vlm_model,
        }
    }

    /// The saved list for the global provider of this stage, as loaded into `global`.
    pub fn global_list(self, global: &GlobalSettings) -> &[String] {
        match self {
            FallbackStage::Ocr => &global.ocr_fallback_models,
            FallbackStage::Tl => &global.tl_fallback_models,
            FallbackStage::QaLlm => &global.qa_llm_fallback_models,
            FallbackStage::QaVlm => &global.qa_vlm_fallback_models,
        }
    }
}

/// A series' or chapter's own fallback lists, one per stage, stored together in its
/// `fallback_models` column. A stage that is absent (or null) inherits; `[]` means none at that
/// level. The column itself being NULL inherits every stage.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[allow(non_snake_case)]
pub struct FallbackOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ocr: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tl: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qaLlm: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qaVlm: Option<Vec<String>>,
}

impl FallbackOverrides {
    pub fn get(&self, stage: FallbackStage) -> Option<&[String]> {
        match stage {
            FallbackStage::Ocr => self.ocr.as_deref(),
            FallbackStage::Tl => self.tl.as_deref(),
            FallbackStage::QaLlm => self.qaLlm.as_deref(),
            FallbackStage::QaVlm => self.qaVlm.as_deref(),
        }
    }

    pub fn get_mut(&mut self, stage: FallbackStage) -> &mut Option<Vec<String>> {
        match stage {
            FallbackStage::Ocr => &mut self.ocr,
            FallbackStage::Tl => &mut self.tl,
            FallbackStage::QaLlm => &mut self.qaLlm,
            FallbackStage::QaVlm => &mut self.qaVlm,
        }
    }

    /// As saved: each list trimmed, de-duplicated and capped; `None` when every stage inherits,
    /// so the column stays NULL rather than holding `{}`.
    pub fn normalized(&self) -> Option<FallbackOverrides> {
        let mut out = FallbackOverrides::default();
        for stage in FallbackStage::ALL {
            if let Some(list) = self.get(stage) {
                let mut list = normalize_model_list(list);
                list.truncate(MAX_REFUSAL_OVERRIDE_MODELS);
                *out.get_mut(stage) = Some(list);
            }
        }
        (out != FallbackOverrides::default()).then_some(out)
    }
}

/// Serde helper for a PUT field where absent and `null` mean different things: absent is `None`
/// (with `#[serde(default)]`), `null` is `Some(None)`, a value is `Some(Some(v))`.
pub fn double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// A series or chapter `fallbackModels` field as stored: `None` inherits every stage.
pub fn fallback_overrides(
    value: &Option<FallbackOverrides>,
) -> Option<sqlx::types::Json<FallbackOverrides>> {
    value
        .as_ref()
        .and_then(FallbackOverrides::normalized)
        .map(sqlx::types::Json)
}

/// The fallback list a chapter's jobs use for `stage` on `provider`: the chapter's, then the
/// series', then the saved Settings list for that provider (the global list when it is the global
/// provider), then the environment seed for the deployment's own provider, then none. A saved
/// empty list at any level stops the walk, as with the refusal list.
pub async fn resolve_fallback_list(
    pool: &PgPool,
    global: &GlobalSettings,
    stage: FallbackStage,
    provider: &str,
    chapter: Option<&FallbackOverrides>,
    series: Option<&FallbackOverrides>,
) -> Vec<String> {
    if let Some(list) = chapter
        .and_then(|c| c.get(stage))
        .or_else(|| series.and_then(|s| s.get(stage)))
    {
        return normalize_model_list(list);
    }
    if provider.eq_ignore_ascii_case(stage.provider(global)) {
        return stage.global_list(global).to_vec();
    }
    let defaults = PipelineDefaults::from_env();
    model_list_setting(
        pool,
        stage.settings_key(),
        provider,
        &defaults.env_provider(stage),
        &defaults.fallback_seed(stage),
    )
    .await
}

/// What a job snapshots for `stage`: the resolved list, then the global Settings model when the
/// job runs on the global provider and asked for another model. That last rung is the fallback
/// the worker used to add on its own from its env; the backend adds it now so the job's list is
/// the whole list.
pub async fn job_fallback_list(
    pool: &PgPool,
    global: &GlobalSettings,
    stage: FallbackStage,
    provider: &str,
    primary: &str,
    chapter: Option<&FallbackOverrides>,
    series: Option<&FallbackOverrides>,
) -> Vec<String> {
    let mut list = resolve_fallback_list(pool, global, stage, provider, chapter, series).await;
    let global_model = stage.model(global).trim();
    if provider.eq_ignore_ascii_case(stage.provider(global))
        && !global_model.is_empty()
        && global_model != primary.trim()
    {
        list.push(global_model.to_string());
    }
    let mut list = normalize_model_list(&list);
    list.retain(|m| m != primary.trim());
    list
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
    /// Model sync (#441): OCR models to try next, in order, for `ocr_provider`.
    pub ocr_fallback_models: Vec<String>,
    /// Translation models to try next (format failures, retired models), for `tl_provider`.
    /// Not the refusal list: that one is for declines.
    pub tl_fallback_models: Vec<String>,
    /// Text-QA models to try next, for `qa_provider`.
    pub qa_llm_fallback_models: Vec<String>,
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
/// Model sync (#441): the ordinary fallback lists of the other three stages, saved the same way.
pub const OCR_FALLBACK_MODELS: &str = "ocrFallbackModels";
pub const TL_FALLBACK_MODELS: &str = "tlFallbackModels";
pub const QA_LLM_FALLBACK_MODELS: &str = "qaLlmFallbackModels";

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
    let ocr_provider_for_lists = ocr_provider.clone();
    let list = |stage: FallbackStage, provider: String| {
        let defaults = defaults.clone();
        async move {
            model_list_setting(
                pool,
                stage.settings_key(),
                &provider,
                &defaults.env_provider(stage),
                &defaults.fallback_seed(stage),
            )
            .await
        }
    };
    let ocr_fallback_models = list(FallbackStage::Ocr, ocr_provider_for_lists).await;
    let tl_fallback_models = list(FallbackStage::Tl, tl_provider_for_lists.clone()).await;
    let qa_llm_fallback_models = list(FallbackStage::QaLlm, qa_provider_for_lists.clone()).await;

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
        ocr_fallback_models,
        tl_fallback_models,
        qa_llm_fallback_models,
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

#[cfg(test)]
mod fallback_override_tests {
    use super::*;

    #[test]
    fn overrides_normalize_per_stage_and_collapse_to_inherit() {
        let raw: FallbackOverrides =
            serde_json::from_str(r#"{"tl":[" a ","b","a",""],"qaVlm":[],"ocr":null}"#).unwrap();
        let normalized = raw.normalized().expect("two stages set");
        assert_eq!(normalized.tl, Some(vec!["a".to_string(), "b".to_string()]));
        assert_eq!(normalized.qaVlm, Some(Vec::new()), "[] means none, kept");
        assert_eq!(normalized.ocr, None, "null inherits");
        assert_eq!(
            serde_json::to_value(&normalized).unwrap(),
            serde_json::json!({"tl": ["a", "b"], "qaVlm": []})
        );
        assert_eq!(
            FallbackOverrides::default().normalized(),
            None,
            "{{}} stores NULL"
        );
    }

    #[test]
    fn absent_and_null_differ_on_a_put() {
        #[derive(serde::Deserialize)]
        #[allow(non_snake_case)]
        struct Body {
            #[serde(default, deserialize_with = "double_option")]
            fallbackModels: Option<Option<FallbackOverrides>>,
        }
        let absent: Body = serde_json::from_str("{}").unwrap();
        let null: Body = serde_json::from_str(r#"{"fallbackModels":null}"#).unwrap();
        let set: Body = serde_json::from_str(r#"{"fallbackModels":{"tl":["x"]}}"#).unwrap();
        assert!(absent.fallbackModels.is_none());
        assert_eq!(null.fallbackModels, Some(None));
        assert_eq!(
            set.fallbackModels.flatten().and_then(|o| o.tl),
            Some(vec!["x".to_string()])
        );
    }

    #[test]
    fn env_lists_only_seed_their_own_stage() {
        let defaults = PipelineDefaults {
            ocr_provider: String::new(),
            ocr_model: String::new(),
            ocr_model_list: vec!["o".into()],
            tl_provider: "nvidia".into(),
            tl_model: String::new(),
            tl_model_list: vec!["t".into()],
            qa_provider: String::new(),
            qa_llm_model: String::new(),
            qa_llm_model_list: vec!["q".into()],
            qa_vlm_model: String::new(),
            qa_vlm_model_list: vec!["not-a-seed".into()],
            paddle_rec_model: String::new(),
            tl_refusal_fallback_models: vec!["refusal-only".into()],
            qa_vlm_fallback_models: vec!["v".into()],
            tl_fallback_model: "t2".into(),
        };
        assert_eq!(defaults.fallback_seed(FallbackStage::Ocr), vec!["o"]);
        assert_eq!(defaults.fallback_seed(FallbackStage::Tl), vec!["t", "t2"]);
        assert_eq!(defaults.fallback_seed(FallbackStage::QaLlm), vec!["q"]);
        assert_eq!(defaults.fallback_seed(FallbackStage::QaVlm), vec!["v"]);
        assert_eq!(defaults.env_provider(FallbackStage::Tl), "nvidia");
        assert_eq!(defaults.env_provider(FallbackStage::Ocr), "openrouter");
    }
}
