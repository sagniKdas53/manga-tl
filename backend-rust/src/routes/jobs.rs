//! `/api/jobs` — port of JobController. SSE fan-out and `requeuePendingJobs` are Phase 3;
//! queue push/pause state (Redis) is fully live here.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::json;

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

    Json(json!({
        "jobs": serde_json::to_value(&jobs).unwrap_or_default(),
        "isPaused": is_paused,
    }))
    .into_response()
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

/// DELETE /api/jobs/clear?force=
pub async fn clear_queue(
    State(state): State<AppState>,
    _user: AuthUser,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> Response {
    let force = params.get("force").map(|v| v == "true").unwrap_or(false);
    let statuses: Vec<&str> = if force {
        vec!["PENDING", "PAUSED", "FAILED", "PROCESSING"]
    } else {
        vec!["PENDING", "PAUSED", "FAILED"]
    };

    let result = sqlx::query("DELETE FROM jobs WHERE status = ANY($1)")
        .bind(&statuses)
        .execute(&state.pool)
        .await;

    match result {
        Ok(res) => {
            if let Some(r) = redis(&state).await {
                for key in queue_keys() {
                    let _ = r.delete(key).await;
                }
            }
            tracing::info!(
                "Cleared queue via API (force={force}): removing {} jobs",
                res.rows_affected()
            );
            let cleared = res.rows_affected() as i64;
            state.sse.emit_event_to_all_users(
                "queue_cleared",
                &json!({ "event": "queue_cleared", "clearedCount": cleared }).to_string(),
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
    let payload = job
        .payload
        .as_deref()
        .map(|p| crate::jobs::coordinator::update_payload_attempt_and_lease(p, 1, &lease_token));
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
