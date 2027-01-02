//! Model sync (manga-tl #440): keep the models the owner picked in step with what the providers
//! still serve.
//!
//! The worker's catalog refresh stores the IDs each fetched catalog lists under
//! [`LIVE_MODELS_KEY`] and announces it on [`SYNCED_CHANNEL`]. Here every model a setting names --
//! the Settings models and fallback lists, each series' and chapter's own models and lists, the
//! refusal lists -- is checked against that list:
//!
//! - A model the catalog no longer lists gets a tombstone (`model_tombstones`) and a heads-up
//!   notification. The worker reads the missing models from [`RETIRED_KEY`] and skips them in a
//!   chain of models while a later one is left.
//! - Once it has been missing for [`retire_after`] (48 h), it is retired: a model it was the pick
//!   for is replaced by the next usable model of that stage's fallback list, and it is taken out of
//!   every fallback list (owner, 2026-12-17). "Sync models now" does this at once instead of
//!   waiting, because the owner is there and asked for it.
//! - With "keep models current" on ([`AUTO_MODELS`], the default), an empty fallback list of a
//!   Settings stage is filled from the provider's free models, and a retired pick with no fallback
//!   left takes the best free one. Nothing paid is ever chosen here. With it off, or with no free
//!   model to offer, the owner is told to pick one (owner, 2027-01-02).
//! - A model that comes back loses its tombstone.
//!
//! Custom model IDs are reported, never changed: a provider can serve a model it does not list.
//! History is never rewritten: jobs, receipts and exports keep the name of the model that ran.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

use crate::providers::{CustomModel, ProviderConfigCache};
use crate::resolve::{is_override, resolve_model};
use crate::settings::{
    FallbackOverrides, FallbackStage, GlobalSettings, PipelineDefaults, TL_REFUSAL_FALLBACK_MODELS,
    load_global_settings, normalize_model_list, resolve_fallback_list, save_model_list,
    save_setting, setting_value,
};
use crate::state::AppState;

/// `{provider: {"fetchedAt": iso, "ids": [...]}}`, written by the worker's catalog refresh.
pub const LIVE_MODELS_KEY: &str = "system:providers:live-models";
/// Published by the worker after each successful catalog refresh.
pub const SYNCED_CHANNEL: &str = "provider:catalog:synced";
/// `{provider: {model: {"missingSince": iso, "retiredAt": iso|null}}}` for the worker. Custom IDs
/// are left out.
pub const RETIRED_KEY: &str = "system:providers:retired";
/// The worker's report of its last catalog refresh.
pub const CATALOG_REPORT_KEY: &str = "system:providers:catalog-refresh";
/// What the last check here found and did.
pub const CHECK_REPORT_KEY: &str = "system:models:check-report";

/// Settings key of "keep models current": whether the check may choose free models itself.
pub const AUTO_MODELS: &str = "autoModels";
/// How many models an empty fallback list is filled with.
const FILL_COUNT: usize = 3;

/// What started a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The hourly tick, a worker refresh, or a saved setting.
    Background,
    /// "Sync models now": missing models are replaced without waiting for [`retire_after`].
    Manual,
}

/// Catalogs are fetched about once a day, never on the same minute; an hour of slack keeps a
/// model missing in three daily fetches from waiting a fourth day.
const RETIRE_SLACK: Duration = Duration::hours(1);

/// How long a model must be missing before it is retired (`MODEL_RETIRE_AFTER_HOURS`, 48).
pub fn retire_after() -> Duration {
    let hours = std::env::var("MODEL_RETIRE_AFTER_HOURS")
        .ok()
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|hours| *hours >= 1)
        .unwrap_or(48);
    Duration::hours(hours)
}

/// One check at a time: the synced message, the hourly tick and "Sync models now" can overlap.
static CHECK_LOCK: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

// ---------------------------------------------------------------------------------------------
// Live catalogs
// ---------------------------------------------------------------------------------------------

/// The IDs one provider's catalog listed at its last fetch.
#[derive(Debug, Clone)]
pub struct LiveCatalog {
    pub fetched_at: DateTime<Utc>,
    pub ids: HashSet<String>,
}

/// Parses [`LIVE_MODELS_KEY`]. A provider with an empty or unreadable entry is left out: an empty
/// list is a broken fetch, not a provider that serves nothing, and must not retire every model.
pub fn parse_live_models(raw: &str) -> HashMap<String, LiveCatalog> {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return HashMap::new();
    };
    map.into_iter()
        .filter_map(|(provider, entry)| {
            let fetched_at = entry
                .get("fetchedAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())?
                .with_timezone(&Utc);
            let ids: HashSet<String> = entry
                .get("ids")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(|id| id.trim().to_string())
                .filter(|id| !id.is_empty())
                .collect();
            (!ids.is_empty()).then(|| {
                (
                    provider.trim().to_lowercase(),
                    LiveCatalog { fetched_at, ids },
                )
            })
        })
        .collect()
}

/// Answers "is this model still served?" against the live catalogs and the custom IDs.
pub struct Checker {
    live: HashMap<String, LiveCatalog>,
    custom: HashSet<(String, String)>,
}

impl Checker {
    pub fn new(live: HashMap<String, LiveCatalog>, custom: &[CustomModel]) -> Self {
        let custom = custom
            .iter()
            .map(|m| (m.provider.trim().to_lowercase(), m.id.trim().to_string()))
            .collect();
        Self { live, custom }
    }

    pub fn is_custom(&self, provider: &str, model: &str) -> bool {
        self.custom
            .contains(&(provider.trim().to_lowercase(), model.trim().to_string()))
    }

    /// The fetch time of the catalog that left `model` out; `None` when it is listed, or when
    /// there is no live catalog for `provider` (nothing to judge by).
    pub fn missing_since_fetch(&self, provider: &str, model: &str) -> Option<DateTime<Utc>> {
        let catalog = self.live.get(&provider.trim().to_lowercase())?;
        (!catalog.ids.contains(model.trim())).then_some(catalog.fetched_at)
    }

    /// Whether `model` is listed again by a live catalog of `provider`.
    pub fn is_listed(&self, provider: &str, model: &str) -> bool {
        self.live
            .get(&provider.trim().to_lowercase())
            .is_some_and(|c| c.ids.contains(model.trim()))
    }

    /// A model a fallback may be moved up to: listed, custom, or on a provider with no live list.
    pub fn usable(&self, provider: &str, model: &str) -> bool {
        self.is_custom(provider, model) || self.missing_since_fetch(provider, model).is_none()
    }

    pub fn live(&self) -> &HashMap<String, LiveCatalog> {
        &self.live
    }
}

// ---------------------------------------------------------------------------------------------
// Where models are named
// ---------------------------------------------------------------------------------------------

/// Which setting of a scope names a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    /// The stage's model.
    Primary(FallbackStage),
    /// The stage's fallback list.
    Fallback(FallbackStage),
    /// The translation refusal list.
    Refusal,
}

fn stage_label(stage: FallbackStage) -> &'static str {
    match stage {
        FallbackStage::Ocr => "OCR",
        FallbackStage::Tl => "translation",
        FallbackStage::QaLlm => "text QA",
        FallbackStage::QaVlm => "vision QA",
    }
}

/// The Settings key of a stage's model.
pub fn primary_key(stage: FallbackStage) -> &'static str {
    match stage {
        FallbackStage::Ocr => "ocrModel",
        FallbackStage::Tl => "tlModel",
        FallbackStage::QaLlm => "qaLlmModel",
        FallbackStage::QaVlm => "qaVlmModel",
    }
}

/// The series/chapters column of a stage's model.
fn primary_column(stage: FallbackStage) -> &'static str {
    match stage {
        FallbackStage::Ocr => "ocr_model",
        FallbackStage::Tl => "tl_model",
        FallbackStage::QaLlm => "qa_llm_model",
        FallbackStage::QaVlm => "qa_vlm_model",
    }
}

impl Slot {
    pub fn field(self) -> &'static str {
        match self {
            Slot::Primary(stage) => primary_key(stage),
            Slot::Fallback(stage) => stage.settings_key(),
            Slot::Refusal => TL_REFUSAL_FALLBACK_MODELS,
        }
    }

    pub fn label(self) -> String {
        match self {
            Slot::Primary(stage) => format!("{} model", stage_label(stage)),
            Slot::Fallback(stage) => format!("{} fallback list", stage_label(stage)),
            Slot::Refusal => "refusal fallback list".to_string(),
        }
    }

    fn from_list_key(key: &str) -> Option<Slot> {
        if key == TL_REFUSAL_FALLBACK_MODELS {
            return Some(Slot::Refusal);
        }
        FallbackStage::ALL
            .into_iter()
            .find(|stage| stage.settings_key() == key)
            .map(Slot::Fallback)
    }
}

/// A series or chapter row, with the columns that name models.
#[derive(Debug, Clone, sqlx::FromRow)]
struct ScopeRow {
    id: Uuid,
    series_id: Option<Uuid>,
    title: Option<String>,
    chapter_number: Option<f64>,
    ocr_model: Option<String>,
    ocr_provider: Option<String>,
    tl_model: Option<String>,
    tl_provider: Option<String>,
    qa_llm_model: Option<String>,
    qa_vlm_model: Option<String>,
    qa_provider: Option<String>,
    tl_refusal_fallback_models: Option<Json<Vec<String>>>,
    fallback_models: Option<Json<FallbackOverrides>>,
}

impl ScopeRow {
    fn model(&self, stage: FallbackStage) -> Option<&str> {
        match stage {
            FallbackStage::Ocr => self.ocr_model.as_deref(),
            FallbackStage::Tl => self.tl_model.as_deref(),
            FallbackStage::QaLlm => self.qa_llm_model.as_deref(),
            FallbackStage::QaVlm => self.qa_vlm_model.as_deref(),
        }
    }

    fn set_model(&mut self, stage: FallbackStage, model: String) {
        let slot = match stage {
            FallbackStage::Ocr => &mut self.ocr_model,
            FallbackStage::Tl => &mut self.tl_model,
            FallbackStage::QaLlm => &mut self.qa_llm_model,
            FallbackStage::QaVlm => &mut self.qa_vlm_model,
        };
        *slot = Some(model);
    }

    fn provider(&self, stage: FallbackStage) -> Option<&str> {
        match stage {
            FallbackStage::Ocr => self.ocr_provider.as_deref(),
            FallbackStage::Tl => self.tl_provider.as_deref(),
            FallbackStage::QaLlm | FallbackStage::QaVlm => self.qa_provider.as_deref(),
        }
    }

    fn overrides(&self) -> Option<&FallbackOverrides> {
        self.fallback_models.as_ref().map(|j| &j.0)
    }
}

/// Where a model is named, as the Settings page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUse {
    /// `settings`, `series` or `chapter`.
    pub scope: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_id: Option<Uuid>,
    /// "Settings", the series title, or "<series title>, chapter <n>".
    pub name: String,
    /// The setting's key, e.g. `tlModel` or `ocrFallbackModels`.
    pub field: &'static str,
    /// e.g. "translation model".
    pub label: String,
}

#[derive(Debug, Clone)]
struct Use {
    provider: String,
    model: String,
    at: ModelUse,
}

fn settings_use(slot: Slot) -> ModelUse {
    ModelUse {
        scope: "settings",
        series_id: None,
        chapter_id: None,
        name: "Settings".to_string(),
        field: slot.field(),
        label: slot.label(),
    }
}

fn series_name(row: &ScopeRow) -> String {
    row.title.clone().unwrap_or_default()
}

fn chapter_name(row: &ScopeRow, series: Option<&ScopeRow>) -> String {
    let number = row.chapter_number.unwrap_or(0.0);
    let number = if number.fract() == 0.0 {
        format!("{number:.0}")
    } else {
        number.to_string()
    };
    match series.and_then(|s| s.title.as_deref()) {
        Some(title) => format!("{title}, chapter {number}"),
        None => format!("Chapter {number}"),
    }
}

fn row_use(row: &ScopeRow, parent: Option<&ScopeRow>, slot: Slot) -> ModelUse {
    let is_chapter = row.series_id.is_some();
    ModelUse {
        scope: if is_chapter { "chapter" } else { "series" },
        series_id: if is_chapter {
            row.series_id
        } else {
            Some(row.id)
        },
        chapter_id: is_chapter.then_some(row.id),
        name: if is_chapter {
            chapter_name(row, parent)
        } else {
            series_name(row)
        },
        field: slot.field(),
        label: slot.label(),
    }
}

/// The provider a series' (no parent) or chapter's stage runs on.
fn row_provider(
    global: &GlobalSettings,
    row: &ScopeRow,
    parent: Option<&ScopeRow>,
    stage: FallbackStage,
) -> String {
    resolve_model(
        row.provider(stage),
        parent.and_then(|p| p.provider(stage)),
        stage.provider(global),
    )
    .trim()
    .to_lowercase()
}

/// Everything that names models, read once per check.
struct Snapshot {
    global: GlobalSettings,
    /// Global lists per (Settings key, provider): saved rows, with the lists in force for each
    /// stage's global provider (env seed included) on top.
    lists: BTreeMap<(&'static str, String), Vec<String>>,
    series: Vec<ScopeRow>,
    chapters: Vec<ScopeRow>,
}

// AssertSqlSafe audit: the dynamic SQL in this module splices only literals -- this column list,
// `series`/`chapters`, and the column names of [`primary_column`]. Every value is a bind.
const ROW_COLUMNS: &str = "ocr_model, ocr_provider, tl_model, tl_provider, qa_llm_model, \
    qa_vlm_model, qa_provider, tl_refusal_fallback_models, fallback_models";

impl Snapshot {
    async fn load(state: &AppState) -> Result<Self, sqlx::Error> {
        let pool = &state.pool;
        let global =
            load_global_settings(pool, &PipelineDefaults::from_env(), &state.providers).await;
        let mut lists = BTreeMap::new();
        let keys = FallbackStage::ALL
            .into_iter()
            .map(FallbackStage::settings_key)
            .chain([TL_REFUSAL_FALLBACK_MODELS]);
        for key in keys {
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT setting_key, setting_value FROM system_settings WHERE setting_key LIKE $1",
            )
            .bind(format!("{key}.%"))
            .fetch_all(pool)
            .await?;
            for (setting_key, value) in rows {
                let provider = setting_key[key.len() + 1..].trim().to_lowercase();
                if let Ok(list) = serde_json::from_str::<Vec<String>>(&value) {
                    lists.insert((key, provider), normalize_model_list(&list));
                }
            }
        }
        for stage in FallbackStage::ALL {
            lists.insert(
                (
                    stage.settings_key(),
                    stage.provider(&global).trim().to_lowercase(),
                ),
                stage.global_list(&global).to_vec(),
            );
        }
        lists.insert(
            (
                TL_REFUSAL_FALLBACK_MODELS,
                global.tl_provider.trim().to_lowercase(),
            ),
            global.tl_refusal_fallback_models.clone(),
        );
        let series = sqlx::query_as::<_, ScopeRow>(AssertSqlSafe(format!(
            "SELECT id, NULL::uuid AS series_id, title, NULL::float8 AS chapter_number, {ROW_COLUMNS} \
             FROM series ORDER BY title"
        )))
        .fetch_all(pool)
        .await?;
        let chapters = sqlx::query_as::<_, ScopeRow>(AssertSqlSafe(format!(
            "SELECT id, series_id, title, chapter_number, {ROW_COLUMNS} FROM chapters \
             ORDER BY series_id, chapter_number"
        )))
        .fetch_all(pool)
        .await?;
        Ok(Self {
            global,
            lists,
            series,
            chapters,
        })
    }

    fn parent(&self, chapter: &ScopeRow) -> Option<&ScopeRow> {
        let id = chapter.series_id?;
        self.series.iter().find(|s| s.id == id)
    }

    fn uses(&self) -> Vec<Use> {
        let mut out = Vec::new();
        let global = &self.global;
        for stage in FallbackStage::ALL {
            let model = stage.model(global).trim();
            if !model.is_empty() {
                out.push(Use {
                    provider: stage.provider(global).trim().to_lowercase(),
                    model: model.to_string(),
                    at: settings_use(Slot::Primary(stage)),
                });
            }
        }
        for ((key, provider), list) in &self.lists {
            let Some(slot) = Slot::from_list_key(key) else {
                continue;
            };
            for model in list {
                out.push(Use {
                    provider: provider.clone(),
                    model: model.clone(),
                    at: settings_use(slot),
                });
            }
        }
        for row in &self.series {
            row_uses(global, row, None, &mut out);
        }
        for row in &self.chapters {
            row_uses(global, row, self.parent(row), &mut out);
        }
        out
    }
}

fn row_uses(
    global: &GlobalSettings,
    row: &ScopeRow,
    parent: Option<&ScopeRow>,
    out: &mut Vec<Use>,
) {
    for stage in FallbackStage::ALL {
        let provider = row_provider(global, row, parent, stage);
        if let Some(model) = row.model(stage).filter(|m| is_override(Some(m))) {
            out.push(Use {
                provider: provider.clone(),
                model: model.trim().to_string(),
                at: row_use(row, parent, Slot::Primary(stage)),
            });
        }
        if let Some(list) = row.overrides().and_then(|o| o.get(stage)) {
            for model in list {
                out.push(Use {
                    provider: provider.clone(),
                    model: model.clone(),
                    at: row_use(row, parent, Slot::Fallback(stage)),
                });
            }
        }
    }
    if let Some(list) = &row.tl_refusal_fallback_models {
        let provider = row_provider(global, row, parent, FallbackStage::Tl);
        for model in list.iter() {
            out.push(Use {
                provider: provider.clone(),
                model: model.clone(),
                at: row_use(row, parent, Slot::Refusal),
            });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tombstones
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Tombstone {
    pub provider: String,
    pub model: String,
    pub first_missing_at: DateTime<Utc>,
    pub last_missing_at: DateTime<Utc>,
    pub retired_at: Option<DateTime<Utc>>,
}

async fn tombstones(pool: &PgPool) -> Result<Vec<Tombstone>, sqlx::Error> {
    sqlx::query_as(
        "SELECT provider, model, first_missing_at, last_missing_at, retired_at \
         FROM model_tombstones ORDER BY provider, model",
    )
    .fetch_all(pool)
    .await
}

/// Records that the catalog fetched at `fetched_at` left the model out. True when it is new.
async fn record_missing(
    pool: &PgPool,
    provider: &str,
    model: &str,
    fetched_at: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "INSERT INTO model_tombstones (provider, model, first_missing_at, last_missing_at) \
         VALUES ($1, $2, $3, $3) \
         ON CONFLICT (provider, model) DO UPDATE \
           SET last_missing_at = GREATEST(model_tombstones.last_missing_at, EXCLUDED.last_missing_at) \
         RETURNING (xmax = 0)",
    )
    .bind(provider)
    .bind(model)
    .bind(fetched_at)
    .fetch_one(pool)
    .await
}

/// The first model of `candidates` a retired `model` may be replaced by.
pub fn pick_replacement(
    checker: &Checker,
    provider: &str,
    model: &str,
    candidates: &[String],
) -> Option<String> {
    candidates
        .iter()
        .map(|m| m.trim())
        .find(|m| !m.is_empty() && *m != model.trim() && checker.usable(provider, m))
        .map(str::to_string)
}

/// The free models the check may choose from by itself: empty when the owner turned that off.
struct AutoPick<'a> {
    on: bool,
    providers: &'a ProviderConfigCache,
}

impl AutoPick<'_> {
    /// Free catalog models of `provider` for the stage that are still served, best first, without
    /// those in `skip`.
    fn candidates(
        &self,
        checker: &Checker,
        provider: &str,
        stage: FallbackStage,
        skip: &[&str],
    ) -> Vec<String> {
        if !self.on {
            return Vec::new();
        }
        self.providers
            .free_models(provider, stage.task())
            .into_iter()
            .filter(|id| !skip.contains(&id.as_str()) && checker.usable(provider, id))
            .collect()
    }
}

fn first_free(
    checker: &Checker,
    auto: &AutoPick<'_>,
    provider: &str,
    stage: FallbackStage,
    model: &str,
) -> Option<String> {
    auto.candidates(checker, provider, stage, &[model])
        .into_iter()
        .next()
}

/// A fallback list the check filled because it was empty.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Filled {
    pub provider: String,
    pub models: Vec<String>,
    #[serde(rename = "use")]
    pub at: ModelUse,
}

/// Fills the empty Settings fallback list of each stage's provider. Series and chapters inherit
/// it; an empty list of their own means "none here" and stays empty.
async fn fill_empty_lists(
    pool: &PgPool,
    snapshot: &mut Snapshot,
    checker: &Checker,
    auto: &AutoPick<'_>,
) -> Result<Vec<Filled>, sqlx::Error> {
    let mut filled = Vec::new();
    for stage in FallbackStage::ALL {
        let provider = stage.provider(&snapshot.global).trim().to_lowercase();
        let key = (stage.settings_key(), provider.clone());
        if snapshot.lists.get(&key).is_some_and(|l| !l.is_empty()) {
            continue;
        }
        let primary = stage.model(&snapshot.global).trim();
        let mut models = auto.candidates(checker, &provider, stage, &[primary]);
        models.truncate(FILL_COUNT);
        if models.is_empty() {
            continue;
        }
        save_model_list(pool, stage.settings_key(), &provider, &models).await?;
        snapshot.lists.insert(key, models.clone());
        filled.push(Filled {
            provider,
            models,
            at: settings_use(Slot::Fallback(stage)),
        });
    }
    Ok(filled)
}

/// What the check did about one use of a retired model.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub provider: String,
    pub model: String,
    /// `promoted` (a fallback took its place), `removed` (taken out of a list) or `needsModel`
    /// (no fallback left: the owner must pick one).
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    #[serde(rename = "use")]
    pub at: ModelUse,
}

type Dead = HashSet<(String, String)>;

fn is_dead(dead: &Dead, provider: &str, model: &str) -> bool {
    dead.contains(&(provider.trim().to_lowercase(), model.trim().to_string()))
}

/// Retired models out of `list`; the removed ones are returned.
fn strip_dead(dead: &Dead, provider: &str, list: &mut Vec<String>) -> Vec<String> {
    let (gone, kept): (Vec<String>, Vec<String>) =
        list.drain(..).partition(|m| is_dead(dead, provider, m));
    *list = kept;
    gone
}

async fn clean_up_settings(
    pool: &PgPool,
    snapshot: &mut Snapshot,
    checker: &Checker,
    auto: &AutoPick<'_>,
    dead: &Dead,
) -> Result<Vec<Action>, sqlx::Error> {
    let mut actions = Vec::new();
    let keys: Vec<(&'static str, String)> = snapshot.lists.keys().cloned().collect();
    for (key, provider) in keys {
        let Some(slot) = Slot::from_list_key(key) else {
            continue;
        };
        let list = snapshot
            .lists
            .get_mut(&(key, provider.clone()))
            .expect("key listed");
        let gone = strip_dead(dead, &provider, list);
        if gone.is_empty() {
            continue;
        }
        save_model_list(pool, key, &provider, list).await?;
        for model in gone {
            actions.push(Action {
                provider: provider.clone(),
                model,
                kind: "removed",
                replacement: None,
                at: settings_use(slot),
            });
        }
    }
    for stage in FallbackStage::ALL {
        let provider = stage.provider(&snapshot.global).trim().to_lowercase();
        let model = stage.model(&snapshot.global).trim().to_string();
        if model.is_empty() || !is_dead(dead, &provider, &model) {
            continue;
        }
        let key = (stage.settings_key(), provider.clone());
        let list = snapshot.lists.get(&key).cloned().unwrap_or_default();
        let replacement = pick_replacement(checker, &provider, &model, &list)
            .or_else(|| first_free(checker, auto, &provider, stage, &model));
        if let Some(next) = &replacement {
            save_setting(pool, primary_key(stage), next).await?;
            let rest: Vec<String> = list.into_iter().filter(|m| m != next).collect();
            save_model_list(pool, stage.settings_key(), &provider, &rest).await?;
            snapshot.lists.insert(key, rest);
        }
        actions.push(Action {
            provider,
            model,
            kind: if replacement.is_some() {
                "promoted"
            } else {
                "needsModel"
            },
            replacement,
            at: settings_use(Slot::Primary(stage)),
        });
    }
    Ok(actions)
}

/// Cleans one series (no parent) or chapter row; writes it back when anything changed.
async fn clean_up_row(
    pool: &PgPool,
    global: &GlobalSettings,
    checker: &Checker,
    auto: &AutoPick<'_>,
    dead: &Dead,
    row: &mut ScopeRow,
    parent: Option<&ScopeRow>,
) -> Result<Vec<Action>, sqlx::Error> {
    let table = if row.series_id.is_some() {
        "chapters"
    } else {
        "series"
    };
    let mut actions = Vec::new();
    let mut overrides = row.overrides().cloned();
    let mut lists_changed = false;
    for stage in FallbackStage::ALL {
        let provider = row_provider(global, row, parent, stage);
        if let Some(list) = overrides.as_mut().and_then(|o| o.get_mut(stage).as_mut()) {
            for model in strip_dead(dead, &provider, list) {
                lists_changed = true;
                actions.push(Action {
                    provider: provider.clone(),
                    model,
                    kind: "removed",
                    replacement: None,
                    at: row_use(row, parent, Slot::Fallback(stage)),
                });
            }
        }
    }
    let mut refusal = row.tl_refusal_fallback_models.as_ref().map(|j| j.0.clone());
    let mut refusal_changed = false;
    if let Some(list) = refusal.as_mut() {
        let provider = row_provider(global, row, parent, FallbackStage::Tl);
        for model in strip_dead(dead, &provider, list) {
            refusal_changed = true;
            actions.push(Action {
                provider: provider.clone(),
                model,
                kind: "removed",
                replacement: None,
                at: row_use(row, parent, Slot::Refusal),
            });
        }
    }
    for stage in FallbackStage::ALL {
        let Some(model) = row
            .model(stage)
            .filter(|m| is_override(Some(m)))
            .map(|m| m.trim().to_string())
        else {
            continue;
        };
        let provider = row_provider(global, row, parent, stage);
        if !is_dead(dead, &provider, &model) {
            continue;
        }
        let own = overrides.as_ref().and_then(|o| o.get(stage)).is_some();
        let candidates = resolve_fallback_list(
            pool,
            global,
            stage,
            &provider,
            if parent.is_some() {
                overrides.as_ref()
            } else {
                None
            },
            if parent.is_some() {
                parent.and_then(ScopeRow::overrides)
            } else {
                overrides.as_ref()
            },
        )
        .await;
        let replacement = pick_replacement(checker, &provider, &model, &candidates)
            .or_else(|| first_free(checker, auto, &provider, stage, &model));
        if let Some(next) = &replacement {
            sqlx::query(AssertSqlSafe(format!(
                "UPDATE {table} SET {} = $2 WHERE id = $1",
                primary_column(stage)
            )))
            .bind(row.id)
            .bind(next)
            .execute(pool)
            .await?;
            row.set_model(stage, next.clone());
            if own && let Some(list) = overrides.as_mut().and_then(|o| o.get_mut(stage).as_mut()) {
                list.retain(|m| m != next);
                lists_changed = true;
            }
        }
        actions.push(Action {
            provider,
            model,
            kind: if replacement.is_some() {
                "promoted"
            } else {
                "needsModel"
            },
            replacement,
            at: row_use(row, parent, Slot::Primary(stage)),
        });
    }
    if lists_changed {
        // `[]` stays `[]` ("none at this level"): a list emptied here is not turned into "inherit".
        let stored = overrides.as_ref().and_then(FallbackOverrides::normalized);
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} SET fallback_models = $2 WHERE id = $1"
        )))
        .bind(row.id)
        .bind(stored.clone().map(Json))
        .execute(pool)
        .await?;
        row.fallback_models = stored.map(Json);
    }
    if refusal_changed {
        sqlx::query(AssertSqlSafe(format!(
            "UPDATE {table} SET tl_refusal_fallback_models = $2 WHERE id = $1"
        )))
        .bind(row.id)
        .bind(refusal.clone().map(Json))
        .execute(pool)
        .await?;
        row.tl_refusal_fallback_models = refusal.map(Json);
    }
    Ok(actions)
}

async fn clean_up(
    state: &AppState,
    snapshot: &mut Snapshot,
    checker: &Checker,
    auto: &AutoPick<'_>,
    dead: &Dead,
) -> Result<Vec<Action>, sqlx::Error> {
    let pool = &state.pool;
    let mut actions = clean_up_settings(pool, snapshot, checker, auto, dead).await?;
    // Series and chapters inherit the Settings lists just cleaned.
    snapshot.global =
        load_global_settings(pool, &PipelineDefaults::from_env(), &state.providers).await;
    let global = snapshot.global.clone();
    for i in 0..snapshot.series.len() {
        let mut row = snapshot.series[i].clone();
        actions.extend(clean_up_row(pool, &global, checker, auto, dead, &mut row, None).await?);
        snapshot.series[i] = row;
    }
    for i in 0..snapshot.chapters.len() {
        let mut row = snapshot.chapters[i].clone();
        let parent = snapshot.parent(&row).cloned();
        actions.extend(
            clean_up_row(
                pool,
                &global,
                checker,
                auto,
                dead,
                &mut row,
                parent.as_ref(),
            )
            .await?,
        );
        snapshot.chapters[i] = row;
    }
    Ok(actions)
}

// ---------------------------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------------------------

fn provider_name(provider: &str) -> String {
    match provider {
        "openrouter" => "OpenRouter".to_string(),
        "nvidia" => "NVIDIA".to_string(),
        other => other.to_string(),
    }
}

/// "translation model in Settings, OCR fallback list in Series A and 2 more".
fn describe_uses(uses: &[&ModelUse]) -> String {
    let mut parts: Vec<String> = uses
        .iter()
        .map(|u| format!("{} in {}", u.label, u.name))
        .collect();
    parts.dedup();
    if parts.len() > 3 {
        let more = parts.len() - 3;
        parts.truncate(3);
        parts.push(format!("{more} more"));
    }
    parts.join(", ")
}

/// The message for a model that has just been retired: after `hours` missing, or at once.
pub fn retired_message(
    provider: &str,
    model: &str,
    hours: Option<i64>,
    actions: &[&Action],
) -> String {
    let provider = provider_name(provider);
    let mut lines = vec![match hours {
        Some(hours) => format!("{provider} has not listed {model} for {hours} hours."),
        None => format!("{provider} no longer lists {model}."),
    }];
    for action in actions.iter().filter(|a| a.kind == "promoted") {
        lines.push(format!(
            "{} in {} is now {}.",
            capitalize(&action.at.label),
            action.at.name,
            action.replacement.as_deref().unwrap_or_default()
        ));
    }
    let removed = actions.iter().filter(|a| a.kind == "removed").count();
    if removed > 0 {
        lines.push(format!(
            "Removed from {removed} fallback list{}.",
            if removed == 1 { "" } else { "s" }
        ));
    }
    let needs: Vec<&ModelUse> = actions
        .iter()
        .filter(|a| a.kind == "needsModel")
        .map(|a| &a.at)
        .collect();
    if !needs.is_empty() {
        lines.push(format!(
            "No fallback left, pick a new model: {}.",
            describe_uses(&needs)
        ));
    }
    lines.join(" ")
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

async fn notify_editors(state: &AppState, kind: &str, title: &str, message: &str) {
    let users: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM users WHERE lower(role) IN ('admin', 'translator')")
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
    for user in users {
        state
            .sse
            .emit_notification_to_user(user, kind, title, message)
            .await;
    }
}

/// Checks every model a setting names against the live catalogs, retires those missing long
/// enough, cleans up after them and tells the owner. Returns the report also stored under
/// [`CHECK_REPORT_KEY`].
pub async fn check_models(state: &AppState, trigger: Trigger) -> Value {
    let _guard = CHECK_LOCK.lock().await;
    match check_models_locked(state, trigger).await {
        Ok(report) => report,
        Err(err) => {
            tracing::error!("Model check failed: {err}");
            json!({ "checkedAt": Utc::now().to_rfc3339(), "ok": false, "error": err.to_string() })
        }
    }
}

async fn check_models_locked(state: &AppState, trigger: Trigger) -> Result<Value, sqlx::Error> {
    let pool = &state.pool;
    let Some(redis) = &state.redis else {
        return Ok(json!({ "checkedAt": Utc::now().to_rfc3339(), "ok": false,
                          "error": "Redis is not configured" }));
    };
    let live = match redis.get(LIVE_MODELS_KEY).await {
        Ok(Some(raw)) => parse_live_models(&raw),
        _ => HashMap::new(),
    };
    let checker = Checker::new(live, &state.providers.custom_models());
    let auto = AutoPick {
        on: setting_value(pool, AUTO_MODELS, "true").await != "false",
        providers: &state.providers,
    };
    let mut snapshot = Snapshot::load(state).await?;
    let uses = snapshot.uses();

    // 1. Note every named model the live catalog leaves out.
    let mut named: HashSet<(String, String)> = HashSet::new();
    let mut newly_missing: Vec<(String, String)> = Vec::new();
    for u in &uses {
        if !named.insert((u.provider.clone(), u.model.clone())) {
            continue;
        }
        if let Some(fetched_at) = checker.missing_since_fetch(&u.provider, &u.model)
            && record_missing(pool, &u.provider, &u.model, fetched_at).await?
        {
            newly_missing.push((u.provider.clone(), u.model.clone()));
        }
    }

    // 2. Forget models that are listed again, and missing ones nothing names any more.
    let mut returned = Vec::new();
    for t in tombstones(pool).await? {
        let back = checker.is_listed(&t.provider, &t.model);
        let unnamed =
            t.retired_at.is_none() && !named.contains(&(t.provider.clone(), t.model.clone()));
        if back || unnamed {
            sqlx::query("DELETE FROM model_tombstones WHERE provider = $1 AND model = $2")
                .bind(&t.provider)
                .bind(&t.model)
                .execute(pool)
                .await?;
            if back {
                returned.push(json!({ "provider": t.provider, "model": t.model }));
            }
        }
    }

    // 3. Retire those missing long enough; on a manual sync, every missing one but custom IDs.
    let after = retire_after();
    let now = trigger == Trigger::Manual && auto.on;
    let custom: Vec<String> = state
        .providers
        .custom_models()
        .iter()
        .map(|m| format!("{}/{}", m.provider.trim().to_lowercase(), m.id.trim()))
        .collect();
    let newly_retired: Vec<(String, String)> = sqlx::query_as(
        "UPDATE model_tombstones SET retired_at = now() \
         WHERE retired_at IS NULL AND (last_missing_at - first_missing_at >= $1 \
           OR ($2 AND provider || '/' || model <> ALL($3))) \
         RETURNING provider, model",
    )
    .bind(after - RETIRE_SLACK)
    .bind(now)
    .bind(&custom)
    .fetch_all(pool)
    .await?;

    // 4. Clean up after every retired model that is not a custom ID (idempotent).
    let all = tombstones(pool).await?;
    let dead: Dead = all
        .iter()
        .filter(|t| t.retired_at.is_some() && !checker.is_custom(&t.provider, &t.model))
        .map(|t| (t.provider.clone(), t.model.clone()))
        .collect();
    let actions = if dead.is_empty() {
        Vec::new()
    } else {
        clean_up(state, &mut snapshot, &checker, &auto, &dead).await?
    };

    let filled = fill_empty_lists(pool, &mut snapshot, &checker, &auto).await?;

    // 5. Tell the owner: a heads-up when a model goes missing, and what was done once retired.
    for (provider, model) in newly_missing
        .iter()
        .filter(|missing| !newly_retired.contains(missing))
    {
        let at: Vec<&ModelUse> = uses
            .iter()
            .filter(|u| &u.provider == provider && &u.model == model)
            .map(|u| &u.at)
            .collect();
        let message = if checker.is_custom(provider, model) {
            format!(
                "{} does not list {model}, a custom model ID ({}). Custom IDs are never changed \
                 automatically: check that it still works.",
                provider_name(provider),
                describe_uses(&at)
            )
        } else {
            let due = all
                .iter()
                .find(|t| &t.provider == provider && &t.model == model)
                .map(|t| t.first_missing_at + after)
                .unwrap_or_else(|| Utc::now() + after);
            format!(
                "{} no longer lists {model} ({}). If it is still missing on {} UTC, the next \
                 model in its fallback list takes its place; where there is none {}.",
                provider_name(provider),
                describe_uses(&at),
                due.format("%Y-%m-%d %H:%M"),
                if auto.on {
                    "a free model is chosen"
                } else {
                    "you will be asked to pick one"
                }
            )
        };
        notify_editors(state, "WARNING", "Model no longer listed", &message).await;
    }
    let mut changed_models: Vec<(String, String)> = newly_retired
        .iter()
        .filter(|(p, m)| !checker.is_custom(p, m))
        .cloned()
        .collect();
    for action in actions.iter().filter(|a| a.kind != "needsModel") {
        let key = (action.provider.clone(), action.model.clone());
        if !changed_models.contains(&key) {
            changed_models.push(key);
        }
    }
    for (provider, model) in &changed_models {
        let mine: Vec<&Action> = actions
            .iter()
            .filter(|a| &a.provider == provider && &a.model == model)
            .collect();
        let kind = if mine.iter().any(|a| a.kind == "needsModel") {
            "WARNING"
        } else {
            "INFO"
        };
        let message = retired_message(provider, model, (!now).then_some(after.num_hours()), &mine);
        notify_editors(state, kind, &format!("Model retired: {model}"), &message).await;
    }

    if !filled.is_empty() {
        let lists: Vec<String> = filled
            .iter()
            .map(|f| format!("{}: {}", capitalize(&f.at.label), f.models.join(", ")))
            .collect();
        let message = format!(
            "These lists were empty and now hold free models. {}. Change them in Settings.",
            lists.join(". ")
        );
        notify_editors(state, "INFO", "Fallback models filled in", &message).await;
    }

    // 6. Hand the worker the models to skip.
    let mut retired: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    for t in &all {
        if checker.is_custom(&t.provider, &t.model) {
            continue;
        }
        retired.entry(t.provider.clone()).or_default().insert(
            t.model.clone(),
            json!({
                "missingSince": t.first_missing_at.to_rfc3339(),
                "retiredAt": t.retired_at.map(|r| r.to_rfc3339()),
            }),
        );
    }
    if let Ok(json) = serde_json::to_string(&retired)
        && let Err(err) = redis.set(RETIRED_KEY, &json).await
    {
        tracing::warn!("Could not publish {RETIRED_KEY}: {err}");
    }

    let report = json!({
        "checkedAt": Utc::now().to_rfc3339(),
        "ok": true,
        "live": live_summary(&checker),
        "newlyMissing": newly_missing.iter().map(|(p, m)| json!({"provider": p, "model": m})).collect::<Vec<_>>(),
        "newlyRetired": newly_retired.iter().map(|(p, m)| json!({"provider": p, "model": m})).collect::<Vec<_>>(),
        "returned": returned,
        "actions": actions,
        "filled": filled,
    });
    if let Err(err) = redis.set(CHECK_REPORT_KEY, &report.to_string()).await {
        tracing::warn!("Could not store {CHECK_REPORT_KEY}: {err}");
    }
    if !newly_missing.is_empty()
        || !newly_retired.is_empty()
        || !actions.is_empty()
        || !filled.is_empty()
    {
        tracing::info!(
            "Model check: {} newly missing, {} retired, {} clean-up actions, {} lists filled",
            newly_missing.len(),
            newly_retired.len(),
            actions.len(),
            filled.len()
        );
    }
    Ok(report)
}

fn live_summary(checker: &Checker) -> Value {
    let mut out = serde_json::Map::new();
    let mut providers: Vec<&String> = checker.live().keys().collect();
    providers.sort();
    for provider in providers {
        let catalog = &checker.live()[provider];
        out.insert(
            provider.clone(),
            json!({ "fetchedAt": catalog.fetched_at.to_rfc3339(), "count": catalog.ids.len() }),
        );
    }
    Value::Object(out)
}

/// What the Settings page shows: the last catalog refresh, the last check, and every model a
/// setting names that a provider no longer lists, with where it is named.
pub async fn status(state: &AppState) -> Value {
    let read = |key: &'static str| async move {
        match &state.redis {
            Some(redis) => redis
                .get(key)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .unwrap_or(Value::Null),
            None => Value::Null,
        }
    };
    let catalog_refresh = read(CATALOG_REPORT_KEY).await;
    let last_check = read(CHECK_REPORT_KEY).await;
    let live = match &state.redis {
        Some(redis) => match redis.get(LIVE_MODELS_KEY).await {
            Ok(Some(raw)) => parse_live_models(&raw),
            _ => HashMap::new(),
        },
        None => HashMap::new(),
    };
    let checker = Checker::new(live, &state.providers.custom_models());
    let uses = match Snapshot::load(state).await {
        Ok(snapshot) => Some(snapshot.uses()),
        Err(err) => {
            tracing::warn!("Model status: could not read settings: {err}");
            None
        }
    };
    let after = retire_after();
    let models: Vec<Value> = tombstones(&state.pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| {
            let at: Vec<&ModelUse> = uses
                .iter()
                .flatten()
                .filter(|u| u.provider == t.provider && u.model == t.model)
                .map(|u| &u.at)
                .collect();
            // Replaced everywhere since the last check: nothing left to tell the owner.
            if at.is_empty() && uses.is_some() {
                return None;
            }
            Some(json!({
                "provider": t.provider,
                "model": t.model,
                "missingSince": t.first_missing_at.to_rfc3339(),
                "retiresAt": t.retired_at.is_none().then(|| (t.first_missing_at + after).to_rfc3339()),
                "retiredAt": t.retired_at.map(|r| r.to_rfc3339()),
                "custom": checker.is_custom(&t.provider, &t.model),
                "uses": at,
            }))
        })
        .collect();
    json!({
        "catalogRefresh": catalog_refresh,
        "lastCheck": last_check,
        "live": live_summary(&checker),
        "retireAfterHours": after.num_hours(),
        "models": models,
    })
}

// ---------------------------------------------------------------------------------------------
// Sync now
// ---------------------------------------------------------------------------------------------

/// Asks a worker to refresh the provider catalogs now (`POST /api/v1/catalog/sync`) and returns
/// its report. Workers are tried in `WORKER_URLS` order until one answers.
pub async fn request_worker_sync() -> Result<Value, String> {
    let urls: Vec<String> = std::env::var("WORKER_URLS")
        .unwrap_or_else(|_| "http://worker:8000".to_string())
        .split(',')
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(|url| url.trim_end_matches('/').to_string())
        .collect();
    let mut problems = Vec::new();
    let secret = crate::config::resolve_credential("WORKER_API_SECRET", &mut problems);
    let http = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(3))
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .map_err(|err| err.to_string())?;
    let mut last_error = "no worker is configured".to_string();
    for url in urls {
        let mut request = http.post(format!("{url}/api/v1/catalog/sync"));
        if let Some(secret) = &secret {
            request = request.header("WORKER_API_SECRET", secret);
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => {
                return response
                    .json::<Value>()
                    .await
                    .map_err(|err| err.to_string());
            }
            Ok(response) => {
                last_error = format!("worker {url} answered {}", response.status().as_u16());
            }
            Err(err) => last_error = format!("worker {url} is unreachable: {err}"),
        }
        tracing::warn!("Catalog sync: {last_error}");
    }
    Err(last_error)
}

/// Runs a check after every catalog refresh the worker announces, and once an hour (a model's
/// two days can run out between refreshes).
pub fn spawn_model_sync(state: AppState) {
    let Some(redis) = state.redis.clone() else {
        return;
    };
    let listener_state = state.clone();
    tokio::spawn(async move {
        loop {
            match redis.subscribe(SYNCED_CHANNEL).await {
                Ok(mut pubsub) => {
                    use futures_util::StreamExt;
                    while pubsub.on_message().next().await.is_some() {
                        check_models(&listener_state, Trigger::Background).await;
                    }
                }
                Err(err) => {
                    tracing::error!("model-sync subscribe failed, retrying in 5s: {err}");
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
            }
            tracing::warn!("model-sync subscription ended, resubscribing...");
        }
    });
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(120)).await;
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            check_models(&state, Trigger::Background).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(ids: &[&str], custom: &[(&str, &str)]) -> Checker {
        let live = HashMap::from([(
            "openrouter".to_string(),
            LiveCatalog {
                fetched_at: Utc::now(),
                ids: ids.iter().map(|s| s.to_string()).collect(),
            },
        )]);
        let custom: Vec<CustomModel> = custom
            .iter()
            .map(|(p, id)| CustomModel {
                provider: p.to_string(),
                task: "tl".to_string(),
                id: id.to_string(),
            })
            .collect();
        Checker::new(live, &custom)
    }

    #[test]
    fn live_models_parse_and_skip_empty_catalogs() {
        let live = parse_live_models(
            r#"{"OpenRouter": {"fetchedAt": "2026-12-17T03:59:01.552128+00:00", "ids": ["a/b", " c/d "]},
                "nvidia": {"fetchedAt": "2026-12-17T03:59:01+00:00", "ids": []},
                "broken": {"ids": ["x"]}}"#,
        );
        assert_eq!(live.len(), 1, "an empty or undated catalog judges nothing");
        let catalog = &live["openrouter"];
        assert!(catalog.ids.contains("a/b") && catalog.ids.contains("c/d"));
        assert!(parse_live_models("not json").is_empty());
    }

    #[test]
    fn checker_judges_only_providers_with_a_live_list() {
        let c = checker(&["live/model"], &[("openrouter", "custom/model")]);
        assert!(c.missing_since_fetch("openrouter", "gone/model").is_some());
        assert!(c.missing_since_fetch("OpenRouter", "live/model").is_none());
        assert!(c.missing_since_fetch("google", "anything").is_none());
        assert!(
            c.usable("openrouter", "custom/model"),
            "custom IDs stay usable"
        );
        assert!(!c.usable("openrouter", "gone/model"));
        assert!(c.usable("local", "paddle"));
    }

    #[test]
    fn replacement_skips_the_model_itself_and_missing_models() {
        let c = checker(&["b", "c"], &[]);
        let list = vec!["a".to_string(), "gone".into(), "b".into(), "c".into()];
        assert_eq!(
            pick_replacement(&c, "openrouter", "a", &list).as_deref(),
            Some("b")
        );
        assert_eq!(
            pick_replacement(&c, "openrouter", "a", &["gone".into()]),
            None
        );
        assert_eq!(pick_replacement(&c, "openrouter", "a", &[]), None);
    }

    #[test]
    fn strip_dead_keeps_order_and_returns_removed() {
        let dead: Dead = [("openrouter".to_string(), "x".to_string())].into();
        let mut list = vec!["a".to_string(), "x".into(), "b".into()];
        assert_eq!(
            strip_dead(&dead, "OpenRouter", &mut list),
            vec!["x".to_string()]
        );
        assert_eq!(list, vec!["a".to_string(), "b".into()]);
    }

    #[test]
    fn retired_message_says_what_was_done_and_what_is_left() {
        let at = |label: &str, name: &str| ModelUse {
            scope: "settings",
            series_id: None,
            chapter_id: None,
            name: name.to_string(),
            field: "tlModel",
            label: label.to_string(),
        };
        let actions = [
            Action {
                provider: "openrouter".into(),
                model: "m".into(),
                kind: "promoted",
                replacement: Some("next".into()),
                at: at("translation model", "Settings"),
            },
            Action {
                provider: "openrouter".into(),
                model: "m".into(),
                kind: "removed",
                replacement: None,
                at: at("OCR fallback list", "Settings"),
            },
            Action {
                provider: "openrouter".into(),
                model: "m".into(),
                kind: "needsModel",
                replacement: None,
                at: at("OCR model", "Series A"),
            },
        ];
        let refs: Vec<&Action> = actions.iter().collect();
        assert_eq!(
            retired_message("openrouter", "m", Some(48), &refs),
            "OpenRouter has not listed m for 48 hours. Translation model in Settings is now next. \
             Removed from 1 fallback list. No fallback left, pick a new model: OCR model in Series A."
        );
    }

    #[test]
    fn slots_map_to_their_settings_keys() {
        assert_eq!(
            Slot::from_list_key("tlRefusalFallbackModels"),
            Some(Slot::Refusal)
        );
        assert_eq!(
            Slot::from_list_key("ocrFallbackModels"),
            Some(Slot::Fallback(FallbackStage::Ocr))
        );
        assert_eq!(Slot::from_list_key("tlModel"), None);
        assert_eq!(Slot::Primary(FallbackStage::QaVlm).field(), "qaVlmModel");
    }
}
