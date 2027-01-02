//! `/api/jobs` — port of JobController. SSE fan-out and `requeuePendingJobs` are Phase 3;
//! queue push/pause state (Redis) is fully live here.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::auth::AuthUser;
use crate::models::Job;
use crate::redis_service::RedisService;
use crate::state::AppState;

const ACTIVE_STATUSES: [&str; 4] = ["PENDING", "PROCESSING", "FAILED", "PAUSED"];

async fn redis(state: &AppState) -> Option<std::sync::Arc<RedisService>> {
    state.redis.clone()
}

/// GET /api/jobs — active jobs + global pause flag.
pub async fn get_jobs(State(state): State<AppState>, _user: AuthUser) -> Response {
    let jobs: Vec<Job> =
        sqlx::query_as("SELECT * FROM jobs WHERE status = ANY($1) ORDER BY created_at ASC")
            .bind(ACTIVE_STATUSES)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();

    let is_paused = match redis(&state).await {
        Some(r) => r.queue_paused().await.unwrap_or(false),
        None => false,
    };

    // Current review work, alongside job history: a review row comes from unresolved regions,
    // not from a job's status, so a page whose job completed long ago still shows while it has
    // open issues, and resolving the page never rewrites the job. `null` when the query failed,
    // so a client can tell "could not load" from "nothing to review".
    let review_pages = match review_pages(&state.pool).await {
        Ok(pages) => Value::Array(pages),
        Err(err) => {
            tracing::warn!("Could not load the review pages: {err}");
            Value::Null
        }
    };

    Json(json!({
        "jobs": serde_json::to_value(&jobs).unwrap_or_default(),
        "isPaused": is_paused,
        "reviewPages": review_pages,
    }))
    .into_response()
}

/// Pages with unresolved regions, one entry per page (keyed by page, not image: two pages may
/// share an image), with where the page is, how many distinct regions need a person, and which
/// ones (`regions`: ID, Reader number and kind), so the notification drawer can tell new review
/// work from work already seen and redo those regions without opening the Reader.
///
/// A region is open when QA or cleanup asked for a person (`failed`, `manual_review`,
/// `cleanup_review`) or its translation failed (a decline, a block, an unreadable source, no
/// usable answer) -- the server-side half of the Reader's issue list. Settled decisions
/// (`rejected`, `reject_sfx`: keep original, a sound effect left as drawn) are not work. A region
/// with two causes counts once, under the kind the Reader shows first. Locations, counts and kinds
/// only, never page text.
pub async fn review_pages(pool: &sqlx::PgPool) -> Result<Vec<Value>, sqlx::Error> {
    #[derive(sqlx::FromRow)]
    struct Row {
        page_id: uuid::Uuid,
        page_number: i32,
        chapter_id: uuid::Uuid,
        chapter_number: Option<f64>,
        chapter_title: Option<String>,
        series_id: uuid::Uuid,
        series_title: Option<String>,
        region_id: uuid::Uuid,
        bubble_reading_order: Option<i32>,
        qa_status: Option<String>,
        translation_failure_reason: Option<String>,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT p.id AS page_id, p.page_number, c.id AS chapter_id, \
                c.chapter_number::float8 AS chapter_number, c.title AS chapter_title, \
                s.id AS series_id, s.title AS series_title, r.id AS region_id, \
                r.bubble_reading_order, r.qa_status, r.translation_failure_reason \
         FROM ocr_regions r \
         JOIN pages p ON p.id = r.page_id \
         JOIN chapters c ON c.id = p.chapter_id \
         JOIN series s ON s.id = c.series_id \
         WHERE COALESCE(r.qa_status, '') NOT IN ('rejected', 'reject_sfx') \
           AND (r.qa_status IN ('failed', 'manual_review', 'cleanup_review') \
                OR r.translation_failed IS TRUE) \
         ORDER BY s.title, c.chapter_number, p.page_number, p.id, \
                  r.bubble_reading_order NULLS LAST, r.id",
    )
    .fetch_all(pool)
    .await?;

    let mut pages: Vec<(Row, Vec<Value>)> = Vec::new();
    for row in rows {
        let region = json!({
            "id": row.region_id,
            "bubbleReadingOrder": row.bubble_reading_order,
            "kind": review_kind(row.qa_status.as_deref(), row.translation_failure_reason.as_deref()),
        });
        match pages.last_mut() {
            Some((page, regions)) if page.page_id == row.page_id => regions.push(region),
            _ => pages.push((row, vec![region])),
        }
    }
    Ok(pages
        .into_iter()
        .map(|(row, regions)| {
            json!({
                "pageId": row.page_id,
                "pageNumber": row.page_number,
                "chapterId": row.chapter_id,
                "chapterNumber": row.chapter_number,
                "chapterTitle": row.chapter_title,
                "seriesId": row.series_id,
                "seriesTitle": row.series_title,
                "openRegions": regions.len(),
                "regions": regions,
            })
        })
        .collect())
}

/// What an open region needs, in the Reader's words (`regionIssues.ts`): a QA or cleanup verdict
/// comes first, then the reason a translation failed.
fn review_kind(qa_status: Option<&str>, failure_reason: Option<&str>) -> &'static str {
    match qa_status {
        Some("cleanup_review") => "cleanup",
        Some("failed" | "manual_review") => "qa",
        _ => match failure_reason {
            Some("refused") => "declined",
            Some("provider_blocked") => "blocked",
            Some("unreadable") => "unreadable",
            _ => "failed",
        },
    }
}

/// The SSE event that tells every open tab a page's review rows may have changed.
pub const REVIEW_CHANGED_EVENT: &str = "review_changed";

/// Tell every open tab that a page's review state may have changed: a region accepted, rejected,
/// masked, deleted, merged or retyped, or the page removed. Sent after the change commits. A job
/// settling already says so through `job_update`; this covers the edits a person makes, so the
/// notification drawer's "Needs review" rows in another tab (or on another device) refetch without a reopen.
///
/// Every connected user gets it, because the review rows are not filtered per user
/// ([`review_pages`]). Live only, never queued: a tab that connects later fetches anyway. The
/// payload is the page ID and nothing else.
pub fn announce_review_change(state: &AppState, page_id: uuid::Uuid) {
    state.sse.emit_event_to_all_users(
        REVIEW_CHANGED_EVENT,
        &json!({ "pageId": page_id }).to_string(),
    );
}

/// POST /api/jobs/pause
pub async fn pause_queue(State(state): State<AppState>, _user: AuthUser) -> Response {
    if let Some(r) = redis(&state).await {
        let _ = r.set_queue_paused(true).await;
    }
    state
        .sse
        .emit_event_to_all_users("queue_paused", r#"{"event":"queue_paused"}"#);
    StatusCode::OK.into_response()
}

/// POST /api/jobs/resume
pub async fn resume_queue(State(state): State<AppState>, _user: AuthUser) -> Response {
    if let Some(r) = redis(&state).await {
        let _ = r.set_queue_paused(false).await;
    }
    // Java resumeQueue: requeuePendingJobs() then broadcast queue_resumed.
    crate::jobs::coordinator::requeue_pending_jobs(&state).await;
    state
        .sse
        .emit_event_to_all_users("queue_resumed", r#"{"event":"queue_resumed"}"#);
    StatusCode::OK.into_response()
}

/// Every queue the dispatcher drains, plus the retired `queue:region-redo` a long-lived Redis may
/// still hold. Derived, not listed: a hand-kept list missed `queue:cleanup`, so a clear deleted
/// cleanup rows and left their payloads for workers to pop.
fn queue_keys() -> impl Iterator<Item = &'static str> {
    use crate::jobs::coordinator::{HEAVY_QUEUES, LIGHT_QUEUES};
    HEAVY_QUEUES
        .into_iter()
        .chain(LIGHT_QUEUES)
        .chain(["queue:region-redo"])
}

/// Which jobs a queue clear removes (#421). `waiting` is PENDING and PAUSED, `failed` is FAILED,
/// `all` adds the running jobs. No scope keeps the old meaning, waiting and failed together, and
/// `force=true` (the old spelling) is `all`.
fn clear_statuses(scope: Option<&str>, force: bool) -> Option<Vec<&'static str>> {
    match scope {
        Some("waiting") => Some(vec!["PENDING", "PAUSED"]),
        Some("failed") => Some(vec!["FAILED"]),
        Some("all") => Some(vec!["PENDING", "PAUSED", "FAILED", "PROCESSING"]),
        Some(_) => None,
        None if force => Some(vec!["PENDING", "PAUSED", "FAILED", "PROCESSING"]),
        None => Some(vec!["PENDING", "PAUSED", "FAILED"]),
    }
}

/// DELETE /api/jobs/clear?scope=waiting|failed|all (or the older `?force=true`)
///
/// A clear that removes waiting jobs also empties the Redis queues, so no worker pops a payload
/// whose row is gone. Clearing only failed jobs leaves the queues alone: a failed job has no
/// payload there, and the waiting jobs' payloads must stay.
///
/// The `queue_cleared` event lists the statuses it removed, so every open Queue drops the same
/// rows.
pub async fn clear_queue(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let force = params.get("force").map(|v| v == "true").unwrap_or(false);
    let scope = params.get("scope").map(String::as_str);
    let Some(statuses) = clear_statuses(scope, force) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "scope must be waiting, failed or all" })),
        )
            .into_response();
    };

    let result = sqlx::query("DELETE FROM jobs WHERE status = ANY($1)")
        .bind(&statuses)
        .execute(&state.pool)
        .await;

    match result {
        Ok(res) => {
            if statuses.contains(&"PENDING")
                && let Some(r) = redis(&state).await
            {
                for key in queue_keys() {
                    let _ = r.delete(key).await;
                }
            }
            tracing::info!(
                "Cleared queue via API ({statuses:?}): removing {} jobs",
                res.rows_affected()
            );
            let cleared = res.rows_affected() as i64;
            state.sse.emit_event_to_all_users(
                "queue_cleared",
                &json!({
                    "event": "queue_cleared",
                    "clearedCount": cleared,
                    "statuses": statuses,
                })
                .to_string(),
            );
            StatusCode::OK.into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": err.to_string() })),
        )
            .into_response(),
    }
}

/// GET /api/jobs/review-pages — the pages that need a person, on their own (#421).
///
/// The same rows as `reviewPages` on `GET /api/jobs` ([`review_pages`]), for the notification
/// drawer, which lists review work without loading the queue. A failed query is a 500, so a client
/// can tell "could not load" from "nothing to review".
pub async fn get_review_pages(State(state): State<AppState>, _user: AuthUser) -> Response {
    match review_pages(&state.pool).await {
        Ok(pages) => Json(json!({ "reviewPages": pages })).into_response(),
        Err(err) => {
            tracing::warn!("Could not load the review pages: {err}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Could not load the review pages" })),
            )
                .into_response()
        }
    }
}

async fn find_job(pool: &sqlx::PgPool, id: &str) -> Option<Job> {
    sqlx::query_as("SELECT * FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
}

/// Re-enqueues a PENDING job's payload onto its type queue when the gate is open.
async fn push_if_unpaused(state: &AppState, job: &Job) {
    let Some(redis) = redis(state).await else {
        return;
    };
    match redis.queue_paused().await {
        Ok(true) => {}
        _ => {
            if let Some(payload) = &job.payload {
                let queue = format!("queue:{}", job.job_type);
                if let Err(err) = redis.push_to_queue(&queue, payload).await {
                    tracing::error!("Failed to push job {} to Redis: {err}", job.id);
                }
            }
        }
    }
    if let Some(image_id) = job.image_id {
        state
            .sse
            .emit_event_for_image(
                image_id,
                "job_update",
                &serde_json::to_string(job).unwrap_or_default(),
            )
            .await;
    }
}

/// POST /api/jobs/{id}/retry — reset to PENDING/error-null/attempt=1.
pub async fn retry_job(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Response {
    let Some(job) = find_job(&state.pool, &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // Re-arm exactly as stale recovery does: a fresh lease fences out any earlier attempt, and the
    // callback claim is cleared so the retried attempt's result is applied, not read as a
    // duplicate of the result that made the job fail (e.g. an incomplete QA verdict set).
    let lease_token = uuid::Uuid::new_v4().to_string();
    // A retry runs with today's global switches (reasoning efforts and the like), not the ones the
    // failed run was queued with: see `refresh_global_switches`.
    let defaults = crate::settings::PipelineDefaults::from_env();
    let settings =
        crate::settings::load_global_settings(&state.pool, &defaults, &state.providers).await;
    let payload = job.payload.as_deref().map(|p| {
        crate::jobs::coordinator::update_payload_attempt_and_lease(
            &crate::jobs::coordinator::refresh_global_switches(p, &settings),
            1,
            &lease_token,
        )
    });
    sqlx::query(
        "UPDATE jobs SET status = 'PENDING', error = NULL, attempt = 1, started_at = NULL, \
           payload = COALESCE($2, payload), lease_token = $3, lease_expires_at = NULL, \
           heartbeat_at = NULL, callback_applied_at = NULL, updated_at = now() \
         WHERE id = $1",
    )
    .bind(&id)
    .bind(payload)
    .bind(&lease_token)
    .execute(&state.pool)
    .await
    .expect("job retry update");

    let refreshed = find_job(&state.pool, &id).await.unwrap_or(job);
    push_if_unpaused(&state, &refreshed).await;
    StatusCode::OK.into_response()
}

/// POST /api/jobs/{id}/pause — only PENDING may pause (400 text otherwise).
pub async fn pause_job(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Response {
    let Some(job) = find_job(&state.pool, &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if job.status != "PENDING" {
        return (
            StatusCode::BAD_REQUEST,
            "Only PENDING jobs can be paused".to_string(),
        )
            .into_response();
    }
    sqlx::query("UPDATE jobs SET status = 'PAUSED' WHERE id = $1")
        .bind(&id)
        .execute(&state.pool)
        .await
        .expect("job pause");
    StatusCode::OK.into_response()
}

/// POST /api/jobs/{id}/resume — PAUSED back to PENDING and re-enqueued.
pub async fn resume_job(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Response {
    let Some(job) = find_job(&state.pool, &id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if job.status != "PAUSED" {
        return (
            StatusCode::BAD_REQUEST,
            "Only PAUSED jobs can be resumed".to_string(),
        )
            .into_response();
    }
    sqlx::query("UPDATE jobs SET status = 'PENDING' WHERE id = $1")
        .bind(&id)
        .execute(&state.pool)
        .await
        .expect("job resume");
    let refreshed = find_job(&state.pool, &id).await.unwrap_or(job);
    push_if_unpaused(&state, &refreshed).await;
    StatusCode::OK.into_response()
}

/// DELETE /api/jobs/{id}
pub async fn delete_job(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Response {
    let result = sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(&id)
        .execute(&state.pool)
        .await;
    match result {
        Ok(res) if res.rows_affected() > 0 => StatusCode::OK.into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// GET /api/jobs/{id} — the minimal receipt of one job, terminal ones included.
///
/// What a client that started a job (a region redo answers with its `jobId`) needs to wait for
/// exactly that job: its type, page, region and status. Never the payload, lease token or
/// heartbeat fields. Visible to the same users as `GET /api/jobs`.
pub async fn get_job_receipt(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Response {
    let job: Option<Job> = sqlx::query_as("SELECT * FROM jobs WHERE id = $1")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    let Some(job) = job else {
        return crate::error::not_found(
            &format!("Job not found: {id}"),
            &format!("/api/jobs/{id}"),
        );
    };
    Json(job_receipt(&job)).into_response()
}

/// The receipt fields of a job row; see [`get_job_receipt`].
pub fn job_receipt(job: &Job) -> serde_json::Value {
    let payload = job
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
    let region_id = payload
        .as_ref()
        .and_then(|p| p.get("regionId"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    json!({
        "id": job.id,
        "type": job.job_type,
        "status": job.status,
        "pageId": job.page_id,
        "imageId": job.image_id,
        "regionId": region_id,
        "attempt": job.attempt,
        "maxAttempts": job.max_attempts,
        "error": job.error,
        "createdAt": job.created_at,
        "updatedAt": job.updated_at,
    })
}

/// Sub-router mounted under `/api/jobs`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get_jobs_route())
        .route("/pause", post(pause_queue))
        .route("/resume", post(resume_queue))
        .route("/clear", axum::routing::delete(clear_queue))
        .route("/review-pages", get(get_review_pages))
        .route("/{id}/retry", post(retry_job))
        .route("/{id}/pause", post(pause_job))
        .route("/{id}/resume", post(resume_job))
        .route(
            "/{id}",
            axum::routing::get(get_job_receipt).delete(delete_job),
        )
}

fn get_jobs_route() -> axum::routing::MethodRouter<AppState> {
    axum::routing::get(get_jobs)
}

#[cfg(test)]
mod tests {
    use super::clear_statuses;

    #[test]
    fn clear_scopes_name_their_statuses() {
        assert_eq!(
            clear_statuses(Some("waiting"), false),
            Some(vec!["PENDING", "PAUSED"])
        );
        assert_eq!(clear_statuses(Some("failed"), true), Some(vec!["FAILED"]));
        assert_eq!(
            clear_statuses(Some("all"), false),
            Some(vec!["PENDING", "PAUSED", "FAILED", "PROCESSING"])
        );
        assert_eq!(clear_statuses(Some("running"), false), None);
        // The older spellings keep their meaning.
        assert_eq!(
            clear_statuses(None, true),
            Some(vec!["PENDING", "PAUSED", "FAILED", "PROCESSING"])
        );
        assert_eq!(
            clear_statuses(None, false),
            Some(vec!["PENDING", "PAUSED", "FAILED"])
        );
    }
}
