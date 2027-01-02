//! `/api/settings` — port of SettingsController + the cache-independent part of
//! SystemSettingsService.getSettings(). Provider lists/map are EMPTY until the worker
//! publishes its catalog (Java's ProviderConfigCache behaves identically pre-publish).
//! validateOverrides is permissive with an empty cache -> always {"orphaned":[]}.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::auth::AuthUser;
use crate::settings::{PipelineDefaults, load_global_settings, save_setting, setting_value};
use crate::state::AppState;

#[derive(Serialize, Deserialize)]
#[allow(non_snake_case)]
pub struct SystemSettingsDto {
    pub ocrVlmModelList: Vec<String>,
    pub tlLlmModelList: Vec<String>,
    pub qaLlmModelList: Vec<String>,
    pub qaVlmModelList: Vec<String>,
    pub routingStrategy: String,
    pub ocrProvider: String,
    pub ocrModel: String,
    pub tlProvider: String,
    pub tlModel: String,
    pub qaProvider: String,
    pub qaLlmModel: String,
    pub qaVlmModel: String,
    pub disableLocalOcr: bool,
    pub localOcrModel: String,
    pub disableLocalLlm: bool,
    pub qaMode: String,
    pub useFallbackModels: bool,
    pub activeProviders: Vec<String>,
    pub activeOcrProviders: Vec<String>,
    pub providerModelsMap: serde_json::Value,
    /// AUDIT-R1/F16: the inset applied to an element's box before text is fitted into it.
    /// Lives here rather than as a literal in each renderer, because there used to be three
    /// different answers in the frontend alone and a fourth in `render.py`.
    ///
    /// `Option` because this struct is both the GET response and the PUT body, and the two are
    /// not symmetric. A client that predates these fields — including a browser holding an older
    /// bundle — omits them, and must still be able to save its settings rather than getting a 400
    /// for a field it has never heard of.
    ///
    /// It must not have its omission read as an instruction, either. Defaulting an absent field
    /// to 4/95 and then writing it, which is what `serde(default)` did here, meant saving an
    /// unrelated model setting from a stale tab silently reset the global text geometry. Absent
    /// now means "leave it alone"; `update_settings` skips a `None`.
    ///
    /// `build_dto` always fills both, so the GET response still always carries a number.
    /// Padding as a percentage of each box's shorter side (0 = none)…
    #[serde(default)]
    pub textBoxPaddingPercent: Option<i32>,
    /// …never less than this many px (0 = no floor; at most a quarter of the box)…
    #[serde(default)]
    pub textBoxPaddingMinPx: Option<i32>,
    /// …never more than this many px (0 = none).
    #[serde(default)]
    pub textBoxPaddingMaxPx: Option<i32>,
    /// Percent of what remains after the padding that text may use.
    #[serde(default)]
    pub textBoxSafetyPercent: Option<i32>,
    /// Global cleanup reconstruction mode; chapters and series may override it. `None` on a PUT
    /// leaves it as it is, for the same stale-bundle reason as the geometry fields.
    #[serde(default)]
    pub cleanupMode: Option<String>,
    /// Global OCR grouping threshold, in characters of white space; chapters and series may
    /// override it. `None` on a PUT leaves it as it is.
    #[serde(default)]
    pub ocrMergeThreshold: Option<f64>,
    /// E2 (#180): set tilted text at its angle; chapters and series may override it. `None` on a
    /// PUT leaves it as it is.
    #[serde(default)]
    pub ocrTextAngle: Option<bool>,
    /// Cleanup erases the outline or glow round lettering on art; chapters and series may
    /// override it. `None` on a PUT leaves it as it is.
    #[serde(default)]
    pub cleanupHaloGrow: Option<bool>,
    /// Translation asks the model for `refused` + `refusalReason` on every region. Global only,
    /// off by default. `None` on a PUT leaves it as it is.
    #[serde(default)]
    pub refusalFields: Option<bool>,
    /// Vision QA judges a sheet of region crops instead of the whole page. Global only, off by
    /// default.
    #[serde(default)]
    pub qaVisionCrops: Option<bool>,
    /// With crops on, leave a region that cannot be cropped out of vision QA (flagged for review)
    /// instead of sending the whole page. Global only, off by default.
    #[serde(default)]
    pub qaSkipUncroppable: Option<bool>,
    /// Models to try, in order, when a translation model declines a region, for `tlProvider`.
    /// Exact catalog IDs (custom models included). `None` on a PUT leaves the list alone; an
    /// empty array saves "no alternates" and is not refilled from the environment.
    #[serde(default)]
    pub tlRefusalFallbackModels: Option<Vec<String>>,
    /// Vision-QA alternates, in order, for `qaProvider`. Same rules as the refusal list.
    #[serde(default)]
    pub qaVlmFallbackModels: Option<Vec<String>>,
    /// Model sync (#441): OCR models to try next, in order, for `ocrProvider`. Same rules.
    #[serde(default)]
    pub ocrFallbackModels: Option<Vec<String>>,
    /// Translation models to try next when a model fails or is retired, for `tlProvider`. Not
    /// the refusal list, which is for declines.
    #[serde(default)]
    pub tlFallbackModels: Option<Vec<String>>,
    /// Text-QA models to try next, for `qaProvider`.
    #[serde(default)]
    pub qaLlmFallbackModels: Option<Vec<String>>,
    /// Reasoning effort for translation (`max` … `none`), or "" for the model's default. Global
    /// only; the worker applies it only where the model's catalog entry says it reasons, moving
    /// an unsupported effort to the nearest supported one below it. `None` on a PUT leaves it.
    #[serde(default)]
    pub tlReasoningEffort: Option<String>,
    /// Reasoning effort for QA calls. Same rules as `tlReasoningEffort`.
    #[serde(default)]
    pub qaReasoningEffort: Option<String>,
    /// Model sync: whether the check may fill empty fallback lists, and replace a withdrawn model
    /// that has none, with the provider's free models. `None` on a PUT leaves it as it is.
    #[serde(default)]
    pub autoModels: Option<bool>,
    /// Model IDs typed in rather than picked from the catalog. Read-only here: a PUT of the whole
    /// settings object ignores it, and `PUT /api/settings/custom-models` replaces the list.
    #[serde(default)]
    pub customModels: Option<Vec<crate::providers::CustomModel>>,
}

async fn build_dto(state: &AppState) -> SystemSettingsDto {
    let defaults = PipelineDefaults::from_env();
    let global = load_global_settings(&state.pool, &defaults, &state.providers).await;
    let geometry = crate::settings::text_box_geometry(&state.pool).await;
    let disable_local_ocr = std::env::var("DISABLE_LOCAL_OCR")
        .map(|v| v == "true")
        .unwrap_or(false);
    let disable_local_llm = std::env::var("DISABLE_LOCAL_LLM")
        .map(|v| v == "true")
        .unwrap_or(false);

    // Provider catalog from the worker-published cache. activeProviders = providers
    // offering "tl"; OCR providers start with "local" (unless disabled), then every
    // published ocr provider except local, deduplicated.
    let active_providers = state.providers.get_providers_for_task("tl");
    let mut active_ocr_providers: Vec<String> = Vec::new();
    if !disable_local_ocr {
        active_ocr_providers.push("local".into());
    }
    for provider in state.providers.get_providers_for_task("ocr") {
        if provider != "local" && !active_ocr_providers.contains(&provider) {
            active_ocr_providers.push(provider);
        }
    }

    // Which local pair the UI shows as selected: worker-published default first,
    // PADDLEOCR_REC_MODEL env fallback second.
    let local_ocr_model = state
        .providers
        .get_default_model("local", "ocr")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(global.local_ocr_model);

    SystemSettingsDto {
        ocrVlmModelList: defaults.ocr_model_list.clone(),
        tlLlmModelList: defaults.tl_model_list.clone(),
        qaLlmModelList: defaults.qa_llm_model_list.clone(),
        qaVlmModelList: defaults.qa_vlm_model_list.clone(),
        routingStrategy: setting_value(&state.pool, "routingStrategy", "lowest-cost").await,
        ocrProvider: global.ocr_provider,
        ocrModel: global.ocr_model,
        tlProvider: global.tl_provider,
        tlModel: global.tl_model,
        qaProvider: global.qa_provider,
        qaLlmModel: global.qa_llm_model,
        qaVlmModel: global.qa_vlm_model,
        disableLocalOcr: disable_local_ocr,
        localOcrModel: local_ocr_model,
        disableLocalLlm: disable_local_llm,
        qaMode: global.qa_mode,
        useFallbackModels: global.use_fallback_models,
        activeProviders: active_providers,
        activeOcrProviders: active_ocr_providers,
        providerModelsMap: state.providers.get_provider_models_map(),
        textBoxPaddingPercent: Some(geometry.padding_percent),
        textBoxPaddingMinPx: Some(geometry.padding_min_px),
        textBoxPaddingMaxPx: Some(geometry.padding_max_px),
        textBoxSafetyPercent: Some(geometry.safety_percent),
        cleanupMode: Some(global.cleanup_mode.clone()),
        ocrMergeThreshold: Some(global.ocr_merge_threshold),
        ocrTextAngle: Some(global.ocr_text_angle),
        cleanupHaloGrow: Some(global.cleanup_halo_grow),
        refusalFields: Some(global.refusal_fields),
        qaVisionCrops: Some(global.qa_vision_crops),
        qaSkipUncroppable: Some(global.qa_skip_uncroppable),
        autoModels: Some(
            setting_value(&state.pool, crate::model_sync::AUTO_MODELS, "true").await != "false",
        ),
        customModels: Some(state.providers.custom_models()),
        tlRefusalFallbackModels: Some(global.tl_refusal_fallback_models),
        qaVlmFallbackModels: Some(global.qa_vlm_fallback_models),
        ocrFallbackModels: Some(global.ocr_fallback_models),
        tlFallbackModels: Some(global.tl_fallback_models),
        qaLlmFallbackModels: Some(global.qa_llm_fallback_models),
        tlReasoningEffort: Some(global.tl_reasoning_effort),
        qaReasoningEffort: Some(global.qa_reasoning_effort),
    }
}

/// Checks an ordered model list before anything is saved: every entry must be an exact model ID
/// the provider's catalog (or the owner's custom models) offers for `task`.
///
/// Entries the list already holds are always accepted (see below). With no catalog yet (the
/// worker publishes it), nothing new can be checked, so only those are: a save made during a
/// catalog outage keeps the operator's choices but cannot add unvalidated ones. Returns the
/// offending IDs.
async fn invalid_list_entries(
    state: &AppState,
    key: &str,
    provider: &str,
    task: &str,
    models: &[String],
) -> Vec<String> {
    let models = crate::settings::normalize_model_list(models);
    let catalog_loaded = !state.providers.get_providers_for_task(task).is_empty();
    // Model sync (#440): an entry the list already holds is kept even when the catalog has dropped
    // it. Settings are saved whole, so refusing it would block every save until the model is
    // retired and cleaned up, two days later.
    let current = current_model_list(state, key, provider).await;
    models
        .into_iter()
        .filter(|model| {
            !current.iter().any(|s| s.trim() == model)
                && (!catalog_loaded
                    || !state
                        .providers
                        .is_valid_provider_model(provider, model, task))
        })
        .collect()
}

/// The list in force for `key` and `provider`: the saved one, else the environment seed.
async fn current_model_list(state: &AppState, key: &str, provider: &str) -> Vec<String> {
    let defaults = PipelineDefaults::from_env();
    let stage = crate::settings::FallbackStage::ALL
        .into_iter()
        .find(|stage| stage.settings_key() == key);
    let (env_provider, seed) = match stage {
        Some(stage) => (defaults.env_provider(stage), defaults.fallback_seed(stage)),
        None => (
            defaults.env_tl_provider(),
            defaults.tl_refusal_fallback_models.clone(),
        ),
    };
    crate::settings::model_list_setting(&state.pool, key, provider, &env_provider, &seed).await
}

/// Drops a list sent in the same update that switches its provider.
///
/// The list a client holds was read for the provider in force when it loaded Settings. Sent back
/// with a different provider, it would be checked against -- and saved under -- a provider it was
/// never meant for: a valid switch would be refused over the old provider's IDs, or a carried
/// empty list would wipe the new provider's saved one. A list is applied only to the provider it
/// was read for; after a switch, the new provider's list is edited in the next save.
async fn drop_lists_on_provider_switch(state: &AppState, dto: &mut SystemSettingsDto) {
    let defaults = PipelineDefaults::from_env();
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    let saved_tl = setting_value(&state.pool, "tlProvider", &defaults.env_tl_provider()).await;
    if !same(&saved_tl, &dto.tlProvider) {
        dto.tlRefusalFallbackModels = None;
        dto.tlFallbackModels = None;
    }
    let saved_qa = setting_value(&state.pool, "qaProvider", &defaults.env_qa_provider()).await;
    if !same(&saved_qa, &dto.qaProvider) {
        dto.qaVlmFallbackModels = None;
        dto.qaLlmFallbackModels = None;
    }
    let saved_ocr = setting_value(&state.pool, "ocrProvider", &defaults.env_ocr_provider()).await;
    if !same(&saved_ocr, &dto.ocrProvider) {
        dto.ocrFallbackModels = None;
    }
}

/// Validates the two ordered lists of a settings update; a 400 naming each bad ID, or None.
async fn reject_invalid_lists(state: &AppState, dto: &SystemSettingsDto) -> Option<Response> {
    let mut errors: Vec<(&str, String)> = Vec::new();
    let checks = [
        (
            "tlRefusalFallbackModels",
            crate::settings::TL_REFUSAL_FALLBACK_MODELS,
            &dto.tlRefusalFallbackModels,
            dto.tlProvider.as_str(),
            "tl",
            "translation",
        ),
        (
            "qaVlmFallbackModels",
            crate::settings::QA_VLM_FALLBACK_MODELS,
            &dto.qaVlmFallbackModels,
            dto.qaProvider.as_str(),
            "qaVLM",
            "vision QA",
        ),
        (
            "ocrFallbackModels",
            crate::settings::OCR_FALLBACK_MODELS,
            &dto.ocrFallbackModels,
            dto.ocrProvider.as_str(),
            "ocr",
            "OCR",
        ),
        (
            "tlFallbackModels",
            crate::settings::TL_FALLBACK_MODELS,
            &dto.tlFallbackModels,
            dto.tlProvider.as_str(),
            "tl",
            "translation",
        ),
        (
            "qaLlmFallbackModels",
            crate::settings::QA_LLM_FALLBACK_MODELS,
            &dto.qaLlmFallbackModels,
            dto.qaProvider.as_str(),
            "qaLLM",
            "text QA",
        ),
    ];
    for (field, key, list, provider, task, what) in checks {
        let Some(list) = list else {
            continue;
        };
        let bad = invalid_list_entries(state, key, provider, task, list).await;
        if !bad.is_empty() {
            let names: Vec<String> = bad.iter().map(|m| format!("'{m}'")).collect();
            errors.push((
                field,
                format!(
                    "Not a {what} model offered by {provider}: {}",
                    names.join(", ")
                ),
            ));
        }
    }
    if errors.is_empty() {
        return None;
    }
    let fields: Vec<(&str, &str)> = errors.iter().map(|(f, m)| (*f, m.as_str())).collect();
    Some(crate::error::validation_failed("/api/settings", fields))
}

/// Saves the text-box geometry. Like the cleanup mode, it applies from now on: the next scene
/// built for a page (an edit, a pipeline pass, a redo) uses it, and pages already rendered keep
/// their render. It used to bump every page in the library, so any change -- or, while rows were
/// compared instead of effective values, a save of the unchanged defaults -- re-rendered the whole
/// library and sent every page to paid QA (650 pages on 2026-09-30). The editor canvas reads the
/// setting live, so it shows the new geometry before a page's export does.
async fn save_geometry_settings(
    state: &AppState,
    padding_percent: Option<i32>,
    padding_min_px: Option<i32>,
    padding_max_px: Option<i32>,
    safety: Option<i32>,
) -> Result<(), sqlx::Error> {
    for (key, value) in [
        (
            "textBoxPaddingPercent",
            padding_percent.map(|v| v.clamp(0, 50)),
        ),
        (
            "textBoxPaddingMinPx",
            padding_min_px.map(|v| v.clamp(0, 64)),
        ),
        (
            "textBoxPaddingMaxPx",
            padding_max_px.map(|v| v.clamp(0, 64)),
        ),
        ("textBoxSafetyPercent", safety.map(|v| v.clamp(1, 100))),
    ] {
        let Some(value) = value else {
            continue;
        };
        // Written only when it differs, so `updated_at` says when the geometry last changed.
        sqlx::query(
            "INSERT INTO system_settings (setting_key, setting_value, updated_at) VALUES ($1, $2, now()) \
             ON CONFLICT (setting_key) DO UPDATE SET setting_value = EXCLUDED.setting_value, updated_at = now() \
             WHERE system_settings.setting_value IS DISTINCT FROM EXCLUDED.setting_value",
        )
        .bind(key)
        .bind(value.to_string())
        .execute(&state.pool)
        .await?;
    }
    Ok(())
}

/// Saves the plain key/value fields of a settings update, stopping at the first database error.
async fn save_dto_settings(
    pool: &sqlx::PgPool,
    dto: &SystemSettingsDto,
) -> Result<(), sqlx::Error> {
    save_setting(pool, "ocrProvider", &dto.ocrProvider).await?;
    save_setting(pool, "ocrModel", &dto.ocrModel).await?;
    save_setting(pool, "tlProvider", &dto.tlProvider).await?;
    save_setting(pool, "tlModel", &dto.tlModel).await?;
    save_setting(pool, "qaProvider", &dto.qaProvider).await?;
    save_setting(pool, "qaLlmModel", &dto.qaLlmModel).await?;
    save_setting(pool, "qaVlmModel", &dto.qaVlmModel).await?;
    save_setting(pool, "qaMode", &dto.qaMode).await?;
    save_setting(pool, "routingStrategy", &dto.routingStrategy).await?;
    // useFallbackModels is Boolean in Java; null skips the write.
    save_setting(
        pool,
        "useFallbackModels",
        &dto.useFallbackModels.to_string(),
    )
    .await?;

    // A cleanup mode applies to cleanup jobs dispatched from now on; pages already cleaned keep
    // their patches until they are processed again (redo OCR), so nothing is invalidated here.
    if let Some(mode) = dto.cleanupMode.as_deref() {
        save_setting(pool, "cleanupMode", &crate::settings::cleanup_mode(mode)).await?;
    }
    // Like the cleanup mode, a grouping threshold applies to OCR run from now on (redo OCR to
    // regroup a page), so it invalidates nothing.
    if let Some(threshold) = dto.ocrMergeThreshold {
        save_setting(
            pool,
            "ocrMergeThreshold",
            &crate::settings::ocr_merge_threshold(threshold).to_string(),
        )
        .await?;
    }
    // So does the text angle: it applies to OCR run from now on (redo OCR to turn a page's text).
    if let Some(enabled) = dto.ocrTextAngle {
        save_setting(pool, "ocrTextAngle", if enabled { "true" } else { "false" }).await?;
    }
    // Like the cleanup mode, the halo switch applies to cleanup jobs dispatched from now on.
    if let Some(enabled) = dto.cleanupHaloGrow {
        save_setting(
            pool,
            "cleanupHaloGrow",
            if enabled { "true" } else { "false" },
        )
        .await?;
    }
    // Saved under the provider the update names, which is the provider the IDs were checked
    // against. Each job carries the list of its own resolved provider, as queued.
    if let Some(list) = &dto.tlRefusalFallbackModels {
        crate::settings::save_model_list(
            pool,
            crate::settings::TL_REFUSAL_FALLBACK_MODELS,
            &dto.tlProvider,
            list,
        )
        .await?;
    }
    if let Some(list) = &dto.qaVlmFallbackModels {
        crate::settings::save_model_list(
            pool,
            crate::settings::QA_VLM_FALLBACK_MODELS,
            &dto.qaProvider,
            list,
        )
        .await?;
    }
    for (key, list, provider) in [
        (
            crate::settings::OCR_FALLBACK_MODELS,
            &dto.ocrFallbackModels,
            &dto.ocrProvider,
        ),
        (
            crate::settings::TL_FALLBACK_MODELS,
            &dto.tlFallbackModels,
            &dto.tlProvider,
        ),
        (
            crate::settings::QA_LLM_FALLBACK_MODELS,
            &dto.qaLlmFallbackModels,
            &dto.qaProvider,
        ),
    ] {
        if let Some(list) = list {
            crate::settings::save_model_list(pool, key, provider, list).await?;
        }
    }
    // These three apply to jobs queued from now on: each job carries the value it was queued with.
    for (key, value) in [
        ("refusalFields", dto.refusalFields),
        ("qaVisionCrops", dto.qaVisionCrops),
        ("qaSkipUncroppable", dto.qaSkipUncroppable),
        (crate::model_sync::AUTO_MODELS, dto.autoModels),
    ] {
        if let Some(enabled) = value {
            save_setting(pool, key, if enabled { "true" } else { "false" }).await?;
        }
    }
    // So do the reasoning efforts; anything unrecognised is saved as "" (model default).
    for (key, value) in [
        ("tlReasoningEffort", &dto.tlReasoningEffort),
        ("qaReasoningEffort", &dto.qaReasoningEffort),
    ] {
        if let Some(effort) = value {
            save_setting(pool, key, &crate::settings::reasoning_effort(effort)).await?;
        }
    }
    Ok(())
}

/// GET /api/settings
pub async fn get_settings(State(state): State<AppState>, _user: AuthUser) -> Response {
    Json(build_dto(&state).await).into_response()
}

/// PUT /api/settings — saves every non-null field, returns the refreshed view.
pub async fn update_settings(
    State(state): State<AppState>,
    user: AuthUser,
    body: Result<Json<SystemSettingsDto>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if !may_write_settings(&user) {
        return crate::error::access_denied("/api/settings");
    }
    let Ok(Json(mut dto)) = body else {
        return crate::error::unreadable_body("/api/settings");
    };
    drop_lists_on_provider_switch(&state, &mut dto).await;
    // Checked before anything is written, so a bad ID leaves every setting as it was.
    if let Some(rejection) = reject_invalid_lists(&state, &dto).await {
        return rejection;
    }

    if let Err(err) = save_dto_settings(&state.pool, &dto).await {
        tracing::error!("Could not persist settings: {err}");
        return crate::error::internal_error("/api/settings");
    }

    if let Err(err) = save_geometry_settings(
        &state,
        dto.textBoxPaddingPercent,
        dto.textBoxPaddingMinPx,
        dto.textBoxPaddingMaxPx,
        dto.textBoxSafetyPercent,
    )
    .await
    {
        tracing::error!("Could not persist geometry settings: {err}");
        return crate::error::internal_error("/api/settings");
    }
    // Clears the notice of a model just replaced, and fills a list just left empty.
    crate::model_sync::check_models(&state, crate::model_sync::Trigger::Background).await;

    Json(build_dto(&state).await).into_response()
}

/// GET /api/settings/validate — every chapter/series model override is checked against
/// the provider catalog; overrides the provider no longer serves are reported DEPRECATED.
pub async fn validate_settings(State(state): State<AppState>, _user: AuthUser) -> Response {
    #[derive(sqlx::FromRow)]
    struct OverrideRow {
        entity_id: Uuid,
        title: Option<String>,
        chapter_number: Option<f64>,
        ocr_model: Option<String>,
        ocr_provider: Option<String>,
        tl_model: Option<String>,
        tl_provider: Option<String>,
        qa_llm_model: Option<String>,
        qa_provider: Option<String>,
        qa_vlm_model: Option<String>,
    }

    let mut orphaned: Vec<serde_json::Value> = Vec::new();

    // Java's fallback when an override has no provider of its own: the GLOBAL TL provider.
    let global_tl_provider = setting_value(&state.pool, "tlProvider", "openrouter").await;

    let mut check_row = |row: &OverrideRow, entity_type: &str, entity_name: String| {
        let slots = [
            (
                "tlModel",
                row.tl_model.as_deref(),
                row.tl_provider.as_deref(),
                "tl",
            ),
            (
                "ocrModel",
                row.ocr_model.as_deref(),
                row.ocr_provider.as_deref(),
                "ocr",
            ),
            (
                "qaLlmModel",
                row.qa_llm_model.as_deref(),
                row.qa_provider.as_deref(),
                "qaLLM",
            ),
            (
                "qaVlmModel",
                row.qa_vlm_model.as_deref(),
                row.qa_provider.as_deref(),
                "qaVLM",
            ),
        ];
        for (field, model, provider, task) in slots {
            let Some(model_val) = model
                .map(str::trim)
                .filter(|m| !m.is_empty() && *m != "inherit" && *m != "default")
            else {
                continue;
            };
            let prov = provider
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .unwrap_or(&global_tl_provider);
            if !state
                .providers
                .is_valid_provider_model(prov, model_val, task)
            {
                orphaned.push(json!({
                    "entityType": entity_type,
                    "entityId": row.entity_id.to_string(),
                    "entityName": entity_name.clone(),
                    "field": field,
                    "value": model_val,
                    "status": "DEPRECATED",
                }));
            }
        }
    };

    let series_rows: Vec<OverrideRow> = sqlx::query_as(
        "SELECT id AS entity_id, title, NULL AS chapter_number, ocr_model, ocr_provider, \
         tl_model, tl_provider, qa_llm_model, qa_provider, qa_vlm_model FROM series",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    for row in &series_rows {
        let name = row.title.clone().unwrap_or_default();
        check_row(row, "SERIES", name);
    }

    let chapter_rows: Vec<OverrideRow> = sqlx::query_as(
        "SELECT id AS entity_id, title, chapter_number, ocr_model, ocr_provider, \
         tl_model, tl_provider, qa_llm_model, qa_provider, qa_vlm_model FROM chapters",
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    for row in &chapter_rows {
        let name = row
            .title
            .clone()
            .unwrap_or_else(|| format!("Chapter {}", row.chapter_number.unwrap_or(0.0)));
        check_row(row, "CHAPTER", name);
    }

    Json(json!({ "orphaned": orphaned })).into_response()
}

/// Who may change the global settings: an admin or a translator, as for every other editing
/// route. A viewer reads them and changes nothing (the token alone proves only who it is).
fn may_write_settings(user: &AuthUser) -> bool {
    user.role.eq_ignore_ascii_case("admin") || user.role.eq_ignore_ascii_case("translator")
}

/// Sub-router mounted under `/api/settings`.
/// PUT /api/settings/custom-models — replaces the owner's custom model IDs and returns them
/// normalized. They are valid at once for the pipeline's catalog checks (a chapter override naming
/// one is no longer swapped for the global model) and appear in `providerModelsMap`, flagged
/// `custom`. Nothing is invalidated: a model applies to the next job that resolves it.
pub async fn put_custom_models(
    State(state): State<AppState>,
    user: AuthUser,
    body: Result<Json<Vec<crate::providers::CustomModel>>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if !may_write_settings(&user) {
        return crate::error::access_denied("/api/settings/custom-models");
    }
    let Ok(Json(models)) = body else {
        return crate::error::unreadable_body("/api/settings/custom-models");
    };
    let models = crate::providers::normalize_custom_models(&models);
    let Ok(json) = serde_json::to_string(&models) else {
        return crate::error::internal_error("/api/settings/custom-models");
    };
    if let Err(err) = save_setting(&state.pool, "customModels", &json).await {
        tracing::error!("Could not persist custom models: {err}");
        return crate::error::internal_error("/api/settings/custom-models");
    }
    state.providers.set_custom_models(models);
    Json(state.providers.custom_models()).into_response()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(get_settings).put(update_settings))
        .route("/validate", get(validate_settings))
        .route("/custom-models", axum::routing::put(put_custom_models))
        .route("/models", get(get_model_status))
        .route("/models/sync", axum::routing::post(sync_models))
}

/// GET /api/settings/models — model sync (#440): the last catalog refresh and check, and every
/// model a setting names that its provider no longer lists, with where it is named.
pub async fn get_model_status(State(state): State<AppState>, _user: AuthUser) -> Response {
    Json(crate::model_sync::status(&state).await).into_response()
}

/// POST /api/settings/models/sync — "Sync models now": the worker refreshes the provider
/// catalogs, then every named model is checked. Answers with the same view as the GET, or 502
/// when no worker could refresh.
pub async fn sync_models(State(state): State<AppState>, user: AuthUser) -> Response {
    if !may_write_settings(&user) {
        return crate::error::access_denied("/api/settings/models/sync");
    }
    if let Err(err) = crate::model_sync::request_worker_sync().await {
        return crate::error::bad_gateway(
            &format!("The catalog refresh did not run: {err}"),
            "/api/settings/models/sync",
        );
    }
    // The worker has published the refreshed catalog; take it before checking.
    if let Some(redis) = &state.redis {
        state.providers.reload(redis).await;
    }
    crate::model_sync::check_models(&state, crate::model_sync::Trigger::Manual).await;
    Json(crate::model_sync::status(&state).await).into_response()
}
