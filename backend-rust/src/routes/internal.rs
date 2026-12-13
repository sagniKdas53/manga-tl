//! `/api/internal/**` — port of InternalJobController: the worker-facing surface.
//!
//! Security (SecurityConfig + InternalAuthFilter): these paths are EXEMPT from JWT
//! authentication but MUST carry `X-Internal-Token` — a wrong or missing header is
//! 401 with the exact body `{"error": "Unauthorized: Invalid internal token"}`.
//!
//! Error shape on handler failure: Spring returned
//! `ResponseEntity.internalServerError().body(e.getMessage())`, i.e. 500 text/plain
//! carrying the exception message.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::HashMap;
use uuid::Uuid;

use crate::auth::{InternalAuth, check_internal_token, unauthorized_internal_token};
use crate::jobs::coordinator;
use crate::models::{Chapter, Image, Job, Layer, OcrRegion, Page, Panel, Series};
use crate::state::AppState;

const JOB_STATUSES: [&str; 5] = ["PENDING", "PROCESSING", "COMPLETED", "FAILED", "PAUSED"];

/// Every handler starts with this guard.
fn guard(state: &AppState, headers: &HeaderMap) -> Option<Response> {
    let header = headers
        .get("X-Internal-Token")
        .and_then(|v| v.to_str().ok());
    match check_internal_token(state.config.internal_api_token.as_deref(), header) {
        InternalAuth::Ok => None,
        InternalAuth::Invalid => Some(unauthorized_internal_token()),
    }
}

fn internal_error_text(message: impl std::fmt::Display) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        [(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_static("text/plain;charset=UTF-8"),
        )],
        message.to_string(),
    )
        .into_response()
}

/// The four headers that identify which job attempt is speaking.
///
/// The authority is deliberately header-bound rather than read out of the callback JSON. Each
/// stage's body has its own shape and its own history; a body field would also be the thing a
/// superseded attempt happily re-sends verbatim. Headers are set once, by `process_job_rq`, from
/// the payload the backend dispatched, and `backend_headers()` attaches them to every request the
/// attempt makes — so an attempt cannot lend its authority to a newer one, or keep it after the
/// backend has moved on.
///
/// A missing or mismatched header is 409, not 400: to the worker it means "you are not the
/// current attempt", which is terminal for its retry wrapper.
fn callback_identity(
    headers: &HeaderMap,
    expected_job_id: Option<&str>,
) -> Result<coordinator::CallbackIdentity, (StatusCode, String)> {
    let read = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let conflict = |message: String| (StatusCode::CONFLICT, message);
    let job_id = read("X-Job-Id").ok_or_else(|| conflict("Missing X-Job-Id".into()))?;
    if expected_job_id.is_some_and(|expected| expected != job_id) {
        return Err(conflict(
            "X-Job-Id does not match the jobId in the callback body".into(),
        ));
    }
    let parse = |name: &str| {
        read(name)
            .and_then(|v| v.parse::<i32>().ok())
            .ok_or_else(|| conflict(format!("Missing or invalid {name}")))
    };
    Ok(coordinator::CallbackIdentity {
        job_id: job_id.to_owned(),
        attempt: parse("X-Job-Attempt")?,
        input_generation: parse("X-Input-Generation")?,
        lease_token: read("X-Lease-Token")
            .ok_or_else(|| conflict("Missing X-Lease-Token".into()))?
            .to_owned(),
    })
}

// ---------------------------------------------------------------------------
// Job status + fetch
// ---------------------------------------------------------------------------

/// PATCH /api/internal/jobs/{jobId}/status
pub async fn update_job_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
    body: Result<Json<HashMap<String, String>>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, Some(&job_id)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/{jobId}/status");
    };

    if let Some(status) = payload.get("status") {
        // AUDIT-B8: reject unknown status words rather than persisting them. A non-408/429
        // 4xx is terminal for the worker's retry wrapper — which is what a typo deserves.
        if !JOB_STATUSES.contains(&status.as_str()) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("Unknown job status: {status}"),
                    "allowed": format!("[{}]", JOB_STATUSES.join(", ")),
                })),
            )
                .into_response();
        }
    }

    let Some(job): Option<Job> = sqlx::query_as(
        "SELECT * FROM jobs WHERE id = $1 AND attempt = $2 AND input_generation = $3 AND lease_token = $4 FOR UPDATE",
    )
        .bind(&job_id)
        .bind(identity.attempt)
        .bind(identity.input_generation)
        .bind(&identity.lease_token)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::CONFLICT, "Stale or unknown job attempt").into_response();
    };

    // R3 transition contract. The row the identity headers matched is the *current* attempt; this
    // table is what that attempt is still allowed to do to it. Anything else is 409 — the worker
    // treats a non-408/429 4xx as terminal, so a superseded attempt stops instead of writing.
    //
    //   PENDING    -> PROCESSING   the start compare-and-swap. Redis may redeliver the same
    //                              payload; only the first delivery wins this transition.
    //   PROCESSING -> PROCESSING   heartbeat only, and only inside JOB_MAX_RUNTIME_SECS of the
    //                              stamped start. A heartbeat thread must not be able to keep a
    //                              hung inference alive forever (handoff, "Liveness bounds").
    //   PROCESSING -> PENDING      the worker's own bounded retry; `attempt` must advance by one
    //                              and the row is re-armed with a fresh lease below.
    //   PROCESSING -> FAILED       attempts exhausted, or a callback the backend rejected.
    //   PROCESSING -> COMPLETED    the ordinary end of a stage.
    //   COMPLETED  -> COMPLETED    idempotent: `claim_callback*` already completed the row inside
    //                              the result transaction, and the worker's own COMPLETED PATCH
    //                              arrives afterwards. Accepting it keeps that PATCH from looking
    //                              like a rejection to the worker.
    //   FAILED     -> PENDING      re-arm after a rejected/failed delivery, same attempt rule.
    //
    // COMPLETED -> PENDING is deliberately absent: a finished stage is not re-armable by a worker.
    let heartbeat = payload
        .get("heartbeat")
        .is_some_and(|value| value == "true");
    let requested_status = payload.get("status").map(String::as_str);

    // Refusal plan §5, one terminal writer. The result callback already finished this row inside
    // its own transaction. A heartbeat of the same identity that arrives afterwards is told the
    // stored outcome and stops; it is not a conflict and it writes nothing. A trailing COMPLETED
    // on a run that finished as NEEDS_REVIEW is the same delivery, so it is acknowledged without
    // turning the outcome back into a plain completion.
    let terminal = matches!(job.status.as_str(), "COMPLETED" | "FAILED" | "NEEDS_REVIEW");
    if terminal
        && ((heartbeat && requested_status == Some("PROCESSING"))
            || (!heartbeat
                && requested_status == Some("COMPLETED")
                && job.status == "NEEDS_REVIEW"))
    {
        return Json(serde_json::json!({ "status": job.status, "terminal": true })).into_response();
    }

    // §5 deferral: every route the remaining work could use is parked. The job goes back to
    // PENDING without spending an attempt, under a new lease, and is not dispatched before
    // `not_before`. Bounded per job so a provider that never comes back cannot hold it forever.
    if let Some(raw) = payload.get("retryAfterSeconds") {
        return defer_job(&state, &job, &identity, &payload, raw).await;
    }

    // A deferred job is not started early, whichever delivery of its payload arrives first.
    if requested_status == Some("PROCESSING")
        && !heartbeat
        && job.not_before.is_some_and(|due| due > chrono::Utc::now())
    {
        return (
            StatusCode::CONFLICT,
            format!("Job {job_id} is deferred until {}", job.not_before.unwrap()),
        )
            .into_response();
    }

    let allowed = match (requested_status, heartbeat, job.status.as_str()) {
        (Some("PROCESSING"), false, "PENDING") => true,
        (Some("PROCESSING"), true, "PROCESSING") => job.started_at.is_some_and(|started| {
            started
                > chrono::Utc::now() - chrono::Duration::seconds(coordinator::JOB_MAX_RUNTIME_SECS)
        }),
        (Some("PENDING"), false, "PROCESSING" | "FAILED") => true,
        (Some("FAILED"), false, "PROCESSING") => true,
        (Some("COMPLETED"), false, "PROCESSING" | "COMPLETED") => true,
        _ => false,
    };
    if !allowed {
        return (
            StatusCode::CONFLICT,
            format!(
                "Illegal or expired transition {} -> {} for job {job_id}",
                job.status,
                requested_status.unwrap_or("(none)")
            ),
        )
            .into_response();
    }

    let mut new_status = job.status.clone();
    // A retry re-arms the row for a NEW attempt, so everything the abandoned attempt left behind
    // goes with it: its start timestamp (which must not charge the retry), its lease, and its
    // callback claim. Leaving `callback_applied_at` stamped would make the retry's own result
    // look like a duplicate delivery and drop it silently — which is how a cleanup that failed
    // once could never succeed on its second attempt.
    let re_arming = payload
        .get("status")
        .map(|s| s == "PENDING")
        .unwrap_or(false);
    if let Some(status) = payload.get("status") {
        new_status = status.clone();
    }

    // Attempt updates also rewrite the stored payload so retries carry the right number.
    let requested_attempt = payload.get("attempt").and_then(|a| a.parse::<i32>().ok());
    if new_status == "PENDING" && requested_attempt != Some(identity.attempt + 1) {
        return (StatusCode::CONFLICT, "Retry must advance attempt by one").into_response();
    }
    let new_lease = if new_status == "PENDING" {
        Some(Uuid::new_v4().to_string())
    } else {
        None
    };
    let attempt_update =
        requested_attempt
            .zip(job.payload.clone())
            .map(|(attempt, old_payload)| {
                (
                    attempt,
                    new_lease
                        .as_deref()
                        .map(|token| {
                            coordinator::update_payload_attempt_and_lease(
                                &old_payload,
                                attempt,
                                token,
                            )
                        })
                        .unwrap_or_else(|| {
                            coordinator::update_payload_attempt(&old_payload, attempt)
                        }),
                )
            });

    // Liveness and progress are read separately. `heartbeat_at` only says the worker answered;
    // `progress_count`/`progress_at` move when the job reports a unit of work done — one cleanup
    // region, one OCR stage. An inference that hangs keeps heartbeating and stops progressing,
    // and only the second of those can tell them apart. Nothing acts on it automatically yet;
    // it is the operator-visible reading behind the runtime cap.
    let reported_progress = payload
        .get("progress")
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(0);

    let result = sqlx::query(
        "UPDATE jobs SET \
           status = COALESCE($2, status), \
           error = COALESCE($3, error), \
           attempt = COALESCE($4, attempt), \
           payload = COALESCE($5, payload), \
           started_at = CASE WHEN $6 THEN NULL WHEN $7 = 'PROCESSING' AND started_at IS NULL THEN now() ELSE started_at END, \
           lease_token = COALESCE($8, lease_token), \
           callback_applied_at = CASE WHEN $6 THEN NULL ELSE callback_applied_at END, \
           heartbeat_at = CASE WHEN $9 THEN now() ELSE heartbeat_at END, \
           progress_count = CASE WHEN $14 > progress_count THEN $14 ELSE progress_count END, \
           progress_at = CASE WHEN $14 > progress_count THEN now() ELSE progress_at END, \
           lease_expires_at = CASE WHEN $9 OR $7 = 'PROCESSING' \
                                    THEN now() + make_interval(secs => $13) \
                                    ELSE lease_expires_at END, \
           updated_at = now() \
         WHERE id = $1 AND attempt = $10 AND input_generation = $11 AND lease_token = $12 \
           AND status = $15",
    )
    .bind(&job_id)
    .bind(payload.get("status").map(String::as_str))
    .bind(payload.get("error").map(String::as_str))
    .bind(attempt_update.as_ref().map(|(attempt, _)| *attempt))
    .bind(attempt_update.as_ref().map(|(_, payload)| payload))
    .bind(re_arming)
    .bind(new_status.as_str())
    .bind(new_lease.as_deref())
    .bind(heartbeat)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .bind(coordinator::JOB_LEASE_SECS as f64)
    .bind(reported_progress)
    // The compare in compare-and-swap. The SELECT ... FOR UPDATE above runs outside a
    // transaction, so its lock is gone by now: two deliveries of one start could both read
    // PENDING and both pass `allowed`. Only the one whose UPDATE still sees that status wins.
    .bind(job.status.as_str())
    .execute(&state.pool)
    .await;
    if matches!(&result, Ok(done) if done.rows_affected() == 0) {
        return (StatusCode::CONFLICT, "Job attempt changed concurrently").into_response();
    }

    if result.is_ok() && job.job_type == "render" {
        let ledger_status = match new_status.as_str() {
            "PENDING" => Some("queued"),
            "PROCESSING" => Some("running"),
            "FAILED" => Some("failed"),
            // Completion means the worker delivered bytes; only the callback may attest the
            // immutable artifact and advance the page pointer.
            "COMPLETED" | "PAUSED" => None,
            _ => None,
        };
        if let Some(ledger_status) = ledger_status
            && let Err(err) = sqlx::query(
                "UPDATE page_render_jobs SET status = $2 WHERE job_id = $1 AND status <> 'succeeded'",
            )
            .bind(&job_id)
            .bind(ledger_status)
            .execute(&state.pool)
            .await
        {
            tracing::error!("Could not mirror render job {job_id} status to immutable ledger: {err}");
        }
    }

    match result {
        Ok(_) => {
            if new_status == "PENDING" {
                let refreshed: Option<Job> = sqlx::query_as("SELECT * FROM jobs WHERE id = $1")
                    .bind(&job_id)
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten();
                if let Some(refreshed) = refreshed
                    && let Some(payload_json) = &refreshed.payload
                {
                    coordinator::push_job_to_redis(&state, &refreshed.job_type, payload_json).await;
                }
            }
            if let Some(image_id) = job.image_id {
                let refreshed: Option<Job> = sqlx::query_as("SELECT * FROM jobs WHERE id = $1")
                    .bind(&job_id)
                    .fetch_optional(&state.pool)
                    .await
                    .ok()
                    .flatten();
                if let Some(refreshed) = refreshed {
                    state
                        .sse
                        .emit_event_for_image(
                            image_id,
                            "job_update",
                            &serde_json::to_string(&refreshed).unwrap_or_default(),
                        )
                        .await;
                }

                // AUDIT-B12 follow-up. QA hands the "Page Processing Complete" notification to its
                // final render, so if that render dies here nobody ever says anything — the page
                // just stops, silently, with layers the export does not match. Say so instead.
                if new_status == "FAILED" && job.job_type == "render" && completes_pipeline(&job) {
                    let ctx = resolve_notification_context(&state, image_id, job.page_id).await;
                    emit_qa_notification(
                        &state,
                        image_id,
                        "ERROR",
                        "Re-render Failed",
                        "QA corrected this page, but re-rendering it failed. The exported image \
                         still shows the uncorrected version.",
                        &ctx,
                    )
                    .await;
                }
            }
            StatusCode::OK.into_response()
        }
        Err(err) => internal_error_text(err),
    }
}

/// Longest single deferral the worker may ask for: the provider park is 300 s.
pub const MAX_DEFERRAL_SECS: i64 = 900;
/// Deferrals one job may take before its ordinary retries decide (an hour of 300 s parks).
pub const MAX_DEFERRALS: i64 = 12;

/// PATCH .../status with `retryAfterSeconds`: PROCESSING -> PENDING with the same attempt, a new
/// lease, and `not_before` set. The payload is not pushed to the queue here; the dispatcher
/// releases it when it is due ([`crate::jobs::coordinator::release_due_deferrals`]).
async fn defer_job(
    state: &AppState,
    job: &Job,
    identity: &coordinator::CallbackIdentity,
    payload: &HashMap<String, String>,
    raw_seconds: &str,
) -> Response {
    let seconds = match raw_seconds.trim().parse::<i64>() {
        Ok(secs) if (1..=MAX_DEFERRAL_SECS).contains(&secs) => secs,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                format!("retryAfterSeconds must be 1-{MAX_DEFERRAL_SECS}"),
            )
                .into_response();
        }
    };
    if job.status != "PROCESSING" || payload.get("status").map(String::as_str) != Some("PENDING") {
        return (
            StatusCode::CONFLICT,
            format!("Only a running job can be deferred (job is {})", job.status),
        )
            .into_response();
    }
    // A deferral spends no attempt: one that names any other attempt is not this one.
    if let Some(requested) = payload.get("attempt").and_then(|a| a.parse::<i32>().ok())
        && requested != identity.attempt
    {
        return (StatusCode::CONFLICT, "A deferral keeps its attempt").into_response();
    }
    let Some(old_payload) = job.payload.clone() else {
        return (StatusCode::CONFLICT, "Job has no payload to defer").into_response();
    };
    let mut body: Value = serde_json::from_str(&old_payload).unwrap_or_else(|_| json!({}));
    let deferrals = body.get("deferrals").and_then(Value::as_i64).unwrap_or(0);
    if deferrals >= MAX_DEFERRALS {
        return (
            StatusCode::CONFLICT,
            format!("Job {} has used its {MAX_DEFERRALS} deferrals", job.id),
        )
            .into_response();
    }
    let lease = Uuid::new_v4().to_string();
    let rewritten =
        coordinator::update_payload_attempt_and_lease(&old_payload, identity.attempt, &lease);
    body = serde_json::from_str(&rewritten).unwrap_or(body);
    if let Some(obj) = body.as_object_mut() {
        obj.insert("deferrals".into(), json!(deferrals + 1));
    }
    let result = sqlx::query(
        "UPDATE jobs SET status = 'PENDING', error = COALESCE($2, error), payload = $3,            lease_token = $4, started_at = NULL, callback_applied_at = NULL,            not_before = now() + make_interval(secs => $5), updated_at = now()          WHERE id = $1 AND status = 'PROCESSING' AND attempt = $6 AND input_generation = $7            AND lease_token = $8",
    )
    .bind(&job.id)
    .bind(payload.get("error").map(String::as_str))
    .bind(body.to_string())
    .bind(&lease)
    .bind(seconds as f64)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .execute(&state.pool)
    .await;
    match result {
        Ok(done) if done.rows_affected() == 1 => {
            tracing::info!(
                "Job {} deferred {seconds}s ({} of {MAX_DEFERRALS}): its routes are parked",
                job.id,
                deferrals + 1
            );
            if let Some(image_id) = job.image_id
                && let Ok(Some(refreshed)) =
                    sqlx::query_as::<_, Job>("SELECT * FROM jobs WHERE id = $1")
                        .bind(&job.id)
                        .fetch_optional(&state.pool)
                        .await
            {
                state
                    .sse
                    .emit_event_for_image(
                        image_id,
                        "job_update",
                        &serde_json::to_string(&refreshed).unwrap_or_default(),
                    )
                    .await;
            }
            StatusCode::OK.into_response()
        }
        Ok(_) => (StatusCode::CONFLICT, "Job attempt changed concurrently").into_response(),
        Err(err) => internal_error_text(err),
    }
}

/// Whether a job's stored payload carries QA's `completesPipeline` marker.
fn completes_pipeline(job: &Job) -> bool {
    job.payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            value
                .get("completesPipeline")
                .and_then(serde_json::Value::as_bool)
        })
        .unwrap_or(false)
}

/// POST /api/internal/jobs/{jobId}/late-usage — refusal plan §6.
///
/// The usage of one LLM call that finished after its deadline: the worker abandoned it, so its
/// reply was never applied and its cost missed the job's own report. Body:
/// `{"imageId", "attempt", "callId", "usage": {<one cost breakdown entry>}}`.
///
/// Writes one `job_costs` row and nothing else (never job, verdict or layer state), so it is
/// accepted after the job has finished, failed or been superseded by a later attempt. It must
/// still be bound to what was issued: the job must exist with that image, and the attempt must be
/// one the backend handed out (1..=the job's current attempt). The call ID is the dedupe key it
/// shares with the on-time breakdown, so a call reported both ways is recorded once.
///
/// 201 `{"recorded": true}` for a new row; 200 `{"recorded": false}` for a call already recorded;
/// 400 for a malformed body; 404 when the job is gone (the worker stops retrying); 409 when the
/// image or attempt does not match the job.
pub async fn late_usage(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let Ok(Json(body)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/{jobId}/late-usage");
    };
    let bad = |message: &str| {
        (StatusCode::BAD_REQUEST, Json(json!({ "error": message }))).into_response()
    };
    let Some(image_id) = body
        .get("imageId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return bad("imageId must be a UUID");
    };
    let Some(attempt) = body
        .get("attempt")
        .and_then(Value::as_i64)
        .filter(|a| (1..=i64::from(i32::MAX)).contains(a))
    else {
        return bad("attempt must be a positive integer");
    };
    let Some(call_id) = body
        .get("callId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && id.len() <= coordinator::MAX_CALL_ID_LEN)
    else {
        return bad("callId must be a non-empty string of at most 128 characters");
    };
    let Some(usage) = body.get("usage").and_then(Value::as_object) else {
        return bad("usage must be an object");
    };
    // The key is the one the body names at the top level, whatever the entry itself carries.
    let mut entry = usage.clone();
    entry.insert("call_id".into(), json!(call_id));

    let job = match sqlx::query_as::<_, (Option<Uuid>, Option<i32>)>(
        "SELECT image_id, attempt FROM jobs WHERE id = $1",
    )
    .bind(&job_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(Some(job)) => job,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(err) => return internal_error_text(err),
    };
    let conflict =
        |message: &str| (StatusCode::CONFLICT, Json(json!({ "error": message }))).into_response();
    if job.0 != Some(image_id) {
        return conflict("imageId does not match the job");
    }
    if attempt > i64::from(job.1.unwrap_or(0)) {
        return conflict("attempt was never issued for this job");
    }
    match coordinator::save_late_usage(&state, image_id, &job_id, &entry).await {
        Ok(true) => {
            tracing::info!(
                "[late-usage] recorded call {call_id} for job {job_id} (attempt {attempt})"
            );
            (StatusCode::CREATED, Json(json!({ "recorded": true }))).into_response()
        }
        Ok(false) => (StatusCode::OK, Json(json!({ "recorded": false }))).into_response(),
        Err(err) => internal_error_text(err),
    }
}

/// GET /api/internal/jobs/{jobId}
pub async fn get_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
) -> Response {
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    match sqlx::query_as::<_, Job>("SELECT * FROM jobs WHERE id = $1")
        .bind(&job_id)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(job)) => Json(&job).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(err) => internal_error_text(err),
    }
}

// ---------------------------------------------------------------------------
// Worker image metadata
// ---------------------------------------------------------------------------

/// HEAD /api/internal/images/{imageId} — the stale-job guard's existence check.
pub async fn image_exists(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(image_id): Path<Uuid>,
) -> Response {
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM images WHERE id = $1)")
        .bind(image_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);
    if exists {
        StatusCode::OK.into_response()
    } else {
        StatusCode::NOT_FOUND.into_response()
    }
}

/// GET /api/internal/images/{imageId}?chapterId=&pageId= — everything the worker needs
/// for one page: presigned URL, panels, active OCR regions, layer elements, series
/// context and conversation groupings.
pub async fn get_image_info(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(image_id): Path<Uuid>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }

    let image: Option<Image> = sqlx::query_as("SELECT * FROM images WHERE id = $1")
        .bind(image_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    let Some(image) = image else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let chapter_id = params
        .get("chapterId")
        .and_then(|v| Uuid::parse_str(v).ok());
    let page_id = params.get("pageId").and_then(|v| Uuid::parse_str(v).ok());

    // Java's PageRepository.findByImageId is unordered; note pages has NO created_at
    // column — ordering by it errors and unwrap_or_default would silently hide that.
    let pages: Vec<Page> =
        sqlx::query_as("SELECT * FROM pages WHERE image_id = $1 ORDER BY page_number ASC")
            .bind(image_id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_else(|e| {
                tracing::error!("image-info pages query failed for {image_id}: {e}");
                Vec::new()
            });

    let page = page_id
        .and_then(|pid| pages.iter().find(|p| p.id == pid))
        .or_else(|| chapter_id.and_then(|cid| pages.iter().find(|p| p.chapter_id == cid)))
        .or_else(|| pages.first());

    // OCR regions come only from the LATEST ocr layer's elements (backwards-compat:
    // all regions when no OCR layer exists yet).
    let layers: Vec<Layer> = match page {
        Some(page) => {
            sqlx::query_as("SELECT * FROM layers WHERE page_id = $1 ORDER BY z_order ASC")
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default()
        }
        None => Vec::new(),
    };
    // The latest *complete* OCR pass: the filter below treats whatever this picks as the
    // definitive set of regions for the page, and an overlay is one bubble.
    let latest_ocr_layer = coordinator::latest_complete_layer(&layers, "ocr");

    let all_regions: Vec<OcrRegion> = match page {
        Some(page) => sqlx::query_as("SELECT * FROM ocr_regions WHERE page_id = $1")
            .bind(page.id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };

    let ocr_regions: Vec<&OcrRegion> = match latest_ocr_layer {
        Some(layer) => {
            let active_ids: Vec<Uuid> = sqlx::query_scalar::<_, Option<Uuid>>(
                "SELECT region_id FROM layer_elements WHERE layer_id = $1 AND region_id IS NOT NULL",
            )
            .bind(layer.id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .collect();
            all_regions
                .iter()
                .filter(|r| active_ids.contains(&r.id))
                .collect()
        }
        None => all_regions.iter().collect(),
    };

    let layer_elements: Value = match page {
        Some(page) => {
            let elements: Vec<crate::models::LayerElement> =
                sqlx::query_as::<_, crate::models::LayerElement>(
                    "SELECT * FROM layer_elements WHERE layer_id IN (SELECT id FROM layers WHERE page_id = $1)",
                )
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default();
            // Java's LayerElement entity exposes derived getters the worker's
            // renderer relies on (render.py fail-closes without them): flatten
            // layerType/layerVisible/regionType onto every element.
            let layer_map: std::collections::HashMap<Uuid, (&str, bool)> = layers
                .iter()
                .map(|l| (l.id, (l.layer_type.as_str(), l.visible.unwrap_or(true))))
                .collect();
            let region_types: std::collections::HashMap<Uuid, String> =
                sqlx::query_as::<_, (Uuid, Option<String>)>(
                    "SELECT id, region_type FROM ocr_regions WHERE page_id = $1 AND region_type IS NOT NULL",
                )
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(id, rt)| rt.map(|rt| (id, rt)))
                .collect();
            Value::Array(
                elements
                    .into_iter()
                    .map(|el| {
                        let mut v = serde_json::to_value(&el).unwrap_or_default();
                        if let Some(obj) = v.as_object_mut() {
                            if let Some((layer_type, layer_visible)) = layer_map.get(&el.layer_id) {
                                obj.insert("layerType".into(), json!(layer_type));
                                obj.insert("layerVisible".into(), json!(layer_visible));
                            }
                            if let Some(region_type) =
                                el.region_id.and_then(|rid| region_types.get(&rid))
                            {
                                obj.insert("regionType".into(), json!(region_type));
                            }
                        }
                        v
                    })
                    .collect(),
            )
        }
        None => serde_json::json!([]),
    };

    let panels: Vec<Panel> = sqlx::query_as("SELECT * FROM panels WHERE image_id = $1")
        .bind(image_id)
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();

    let mut map = serde_json::Map::new();
    map.insert("filename".into(), json!(image.filename));
    map.insert("storagePath".into(), json!(image.storage_path));
    map.insert("id".into(), json!(image.id));
    map.insert(
        "presignedUrl".into(),
        json!(
            state
                .storage
                .presigned_get_url(&image.storage_path)
                .await
                .unwrap_or_default()
        ),
    );
    map.insert(
        "panels".into(),
        serde_json::to_value(&panels).unwrap_or_default(),
    );
    map.insert(
        "ocrRegions".into(),
        serde_json::to_value(&ocr_regions).unwrap_or_default(),
    );
    map.insert("layerElements".into(), layer_elements);

    // Series context for translation memory assembly.
    if let Some(page) = &page {
        let chapter: Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
            .bind(page.chapter_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
        if let Some(chapter) = &chapter {
            let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
                .bind(chapter.series_id)
                .fetch_optional(&state.pool)
                .await
                .ok()
                .flatten();
            if let Some(series) = &series {
                map.insert(
                    "seriesMetadata".into(),
                    json!({
                        "title": series.title,
                        "originalLanguage": series.original_language,
                        "readingDirection": series.reading_direction,
                        "metadataJson": series.metadata_json,
                    }),
                );

                if chapter.use_context_memory {
                    if page.page_number > 1 {
                        let prev_text: Vec<String> = sqlx::query_scalar(
                            "SELECT COALESCE(translated_text, text) FROM ocr_regions \
                             WHERE page_id = (SELECT id FROM pages WHERE chapter_id=$1 AND page_number=$2 LIMIT 1)",
                        )
                        .bind(page.chapter_id)
                        .bind(page.page_number - 1)
                        .fetch_all(&state.pool)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter_map(|t: Option<String>| t.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()))
                        .collect();
                        if !prev_text.is_empty() {
                            map.insert("previousPageText".into(), json!(prev_text.join(" | ")));
                        }
                    }
                    if chapter.chapter_number > 1.0 {
                        let summary: Option<Value> = sqlx::query_scalar(
                            "SELECT summary_json FROM chapters WHERE series_id=$1 AND chapter_number=$2 LIMIT 1",
                        )
                        .bind(chapter.series_id)
                        .bind(chapter.chapter_number - 1.0)
                        .fetch_optional(&state.pool)
                        .await
                        .ok()
                        .flatten();
                        if let Some(summary) = summary {
                            map.insert("chapterSummary".into(), summary);
                        }
                    }
                }
            }
        }

        // Conversations + their ordered regions.
        let conversations: Vec<(Uuid, String)> =
            sqlx::query_as("SELECT id, scene_type FROM conversations WHERE page_id = $1")
                .bind(page.id)
                .fetch_all(&state.pool)
                .await
                .unwrap_or_default();

        let mut conv_list: Vec<Value> = Vec::with_capacity(conversations.len());
        for (id, scene) in &conversations {
            let regions: Vec<(Uuid, i32)> = sqlx::query_as(
                "SELECT region_id, position FROM conversation_regions WHERE conversation_id = $1 ORDER BY position ASC",
            )
            .bind(id)
            .fetch_all(&state.pool)
            .await
            .unwrap_or_default();
            conv_list.push(json!({
                "id": id.to_string(),
                "sceneType": scene,
                "regions": regions.iter()
                    .map(|(rid, pos)| json!({"regionId": rid.to_string(), "position": pos}))
                    .collect::<Vec<_>>(),
            }));
        }
        map.insert("conversations".into(), Value::Array(conv_list));
    }

    Json(Value::Object(map)).into_response()
}

// ---------------------------------------------------------------------------
// Callbacks
// ---------------------------------------------------------------------------

fn job_id_of(payload: &Value) -> Option<&str> {
    payload
        .get("jobId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn page_id_of(payload: &Value) -> Option<Uuid> {
    match payload.get("pageId") {
        Some(Value::String(s)) => Uuid::parse_str(s).ok(),
        Some(Value::Null) | None => None,
        Some(other) => other.as_str().and_then(|s| Uuid::parse_str(s).ok()),
    }
}

fn string_array<'a>(payload: &'a Value, key: &str) -> Vec<&'a Value> {
    payload
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default()
}

/// POST /api/internal/jobs/callback/panel
pub async fn panel_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(dto)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/panel");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&dto)) {
        Ok(v) => v,
        Err(rejection) => return rejection.into_response(),
    };
    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity.clone(),
            coordinator::handle_panel_callback(&state, &dto),
        )
        .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(err) => {
            tracing::error!("Error processing panel callback: {err}");
            coordinator::mark_claimed_callback_failed(&state, &identity.job_id, &err).await;
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/jobs/callback/ocr
pub async fn ocr_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(dto)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/ocr");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&dto)) {
        Ok(v) => v,
        Err(rejection) => return rejection.into_response(),
    };
    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity.clone(),
            coordinator::handle_ocr_callback(&state, &dto),
        )
        .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(err) => {
            tracing::error!("Error processing OCR callback: {err}");
            coordinator::mark_claimed_callback_failed(&state, &identity.job_id, &err).await;
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/jobs/callback/layout
pub async fn layout_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/layout");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(v) => v,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };
    let region_types = string_array(&payload, "regionTypes")
        .into_iter()
        .cloned()
        .collect::<Vec<Value>>();
    let conversations = string_array(&payload, "conversations")
        .into_iter()
        .cloned()
        .collect::<Vec<Value>>();

    let combined = serde_json::json!({
        "regionTypes": region_types,
        "conversations": conversations,
    });
    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            coordinator::handle_layout_callback(
                &state,
                job_id_of(&payload),
                image_id,
                page_id_of(&payload),
                &combined,
            ),
        )
        .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(err) => {
            tracing::error!("Error processing layout callback: {err}");
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/jobs/callback/translation
pub async fn translation_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/translation");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(v) => v,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };

    let page_uuid = payload
        .get("pageId")
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok());
    // Inject the echoed pageId into the first translation entry so the coordinator can
    // resolve the right page (an image may back pages in several chapters).
    let raw_page_id = payload
        .get("pageId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mut translations: Vec<Value> = string_array(&payload, "translations")
        .into_iter()
        .cloned()
        .collect();
    if translations.is_empty() {
        translations.push(serde_json::json!({}));
    }
    if let Some(raw_page_id) = raw_page_id.filter(|p| p != "null" && !p.is_empty())
        && let Some(first) = translations.first_mut()
    {
        first
            .as_object_mut()
            .map(|obj| obj.insert("pageId".into(), Value::String(raw_page_id)));
    }

    let cost = payload.get("cost").cloned();
    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity.clone(),
            coordinator::handle_translation_callback(
                &state,
                job_id_of(&payload),
                image_id,
                &translations,
                cost.as_ref(),
            ),
        )
        .await
    {
        Ok(()) => {
            if let Some(record) = payload.get("refusalAb") {
                record_refusal_run(&state, &identity, image_id, page_uuid, record).await;
            }
            settle_translation_outcome(&state, &identity, page_uuid, &translations).await;
            StatusCode::OK.into_response()
        }
        Err(err) => {
            tracing::error!("Error processing translation callback: {err}");
            coordinator::mark_claimed_callback_failed(&state, &identity.job_id, &err).await;
            internal_error_text(err)
        }
    }
}

/// The translation stage's verdict once its callback has committed (refusal plan §7).
///
/// Failure rate = regions that exhausted operational or format recovery ("unavailable",
/// "rejected", and "delivery_uncertain": a reply lost in transit, which the worker never re-sends
/// on its own) over the regions that were translated or failed that way. Declines, blocks and
/// unreadable sources are explained work for a person, not a failed stage, so they are in neither
/// count; settled and skipped regions are not in the callback at all. At half or more of a nonzero
/// denominator the stage is FAILED (retryable from the Queue). Below it, a page left with open
/// review work finishes as NEEDS_REVIEW. With no denominator there is no rate: an all-declined
/// page is review work, and nothing to translate is simply done.
pub fn translation_stage_failed(translations: &[Value]) -> Option<(usize, usize)> {
    let mut translated = 0usize;
    let mut exhausted = 0usize;
    for entry in translations {
        let failed = entry
            .get("translationFailed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !failed {
            if entry.get("regionId").is_some() {
                translated += 1;
            }
            continue;
        }
        match entry.get("failureReason").and_then(Value::as_str) {
            Some("unavailable") | Some("rejected") | Some("delivery_uncertain") | None => {
                exhausted += 1
            }
            _ => {}
        }
    }
    let eligible = translated + exhausted;
    (eligible > 0 && exhausted * 2 >= eligible).then_some((exhausted, eligible))
}

async fn settle_translation_outcome(
    state: &AppState,
    identity: &coordinator::CallbackIdentity,
    page_id: Option<Uuid>,
    translations: &[Value],
) {
    if let Some((exhausted, eligible)) = translation_stage_failed(translations) {
        let message = format!(
            "Translation failed for {exhausted} of {eligible} regions (no usable answer after \
             retries); retry the stage"
        );
        // Fenced like mark_needs_review: only the attempt whose callback was applied settles its
        // own outcome. A stale callback whose claim was refused writes nothing here.
        if let Ok(Some(job)) = sqlx::query_as::<_, Job>(
            "UPDATE jobs SET status = 'FAILED', error = $2, updated_at = now() \
             WHERE id = $1 AND status = 'COMPLETED' AND callback_applied_at IS NOT NULL \
               AND attempt = $3 AND input_generation = $4 AND lease_token = $5 RETURNING *",
        )
        .bind(&identity.job_id)
        .bind(&message)
        .bind(identity.attempt)
        .bind(identity.input_generation)
        .bind(&identity.lease_token)
        .fetch_optional(&state.pool)
        .await
            && let Some(image_id) = job.image_id
        {
            state
                .sse
                .emit_event_for_image(
                    image_id,
                    "job_update",
                    &serde_json::to_string(&job).unwrap_or_default(),
                )
                .await;
        }
        return;
    }
    if let Some(page_id) = page_id
        && coordinator::page_has_open_review(&state.pool, page_id).await
    {
        coordinator::mark_needs_review(state, identity).await;
    }
}

/// POST /api/internal/jobs/callback/cleanup — per-region cleanup outcomes for one page.
///
/// Translation is dispatched from inside this callback's own transaction, so the decision "every
/// required region was dealt with" and the decision "the next stage exists" cannot disagree. The
/// accounting is against the region list the *backend* dispatched, not the list the worker chose
/// to report: a response that silently omits regions, repeats one, or names a region from another
/// page is a failed cleanup, not a short pass. (That is the same mistake the QA stage made when it
/// logged a pass on 38 verdicts for 63 regions; it is not repeated here.)
pub async fn cleanup_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/cleanup");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };

    let result = coordinator::CALLBACK_IDENTITY
        .scope(identity, apply_cleanup_callback(&state, image_id, &payload))
        .await;
    match result {
        Ok(()) => StatusCode::OK.into_response(),
        Err(CleanupCallbackError::Superseded) => (
            StatusCode::CONFLICT,
            "This cleanup attempt has been superseded; its result was not applied",
        )
            .into_response(),
        Err(CleanupCallbackError::Failed(err)) => {
            tracing::error!("Error processing cleanup callback: {err}");
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/jobs/callback/manual-cleanup — the mask editor's repaint landed (or failed).
pub async fn manual_cleanup_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/manual-cleanup");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };
    let result = coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            super::manual_cleanup::apply_callback(&state, image_id, page_id_of(&payload), &payload),
        )
        .await;
    match result {
        Ok(()) => StatusCode::OK.into_response(),
        Err(super::manual_cleanup::CallbackError::Superseded) => (
            StatusCode::CONFLICT,
            "This manual repaint has been superseded; its result was not applied",
        )
            .into_response(),
        Err(super::manual_cleanup::CallbackError::Failed(err)) => {
            tracing::error!("Error processing manual-cleanup callback: {err}");
            internal_error_text(err)
        }
    }
}

/// Why a cleanup callback was not applied. The distinction reaches the worker as the status code,
/// because the two want opposite things from it: a superseded attempt must stop, while a failure
/// to apply a current attempt's result is worth another delivery.
enum CleanupCallbackError {
    Superseded,
    Failed(String),
}

impl From<String> for CleanupCallbackError {
    fn from(message: String) -> Self {
        CleanupCallbackError::Failed(message)
    }
}

impl From<&str> for CleanupCallbackError {
    fn from(message: &str) -> Self {
        CleanupCallbackError::Failed(message.to_string())
    }
}

/// Every region the cleanup job was dispatched with, as `regionId -> inputDigest`.
fn dispatched_cleanup_regions(parent: &Job) -> HashMap<Uuid, String> {
    parent
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            value
                .get("cleanupRegions")
                .and_then(Value::as_array)
                .cloned()
        })
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| {
            let id = entry
                .get("regionId")
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())?;
            let digest = entry.get("inputDigest").and_then(Value::as_str)?.to_owned();
            Some((id, digest))
        })
        .collect()
}

/// The region a cleanup job was queued for on its own, when its callback should translate just
/// that region: `{"followUp": {"type": "region-redo-tl", "regionId": ...}}` in the job payload.
fn region_redo_follow_up(parent: &Job) -> Option<Uuid> {
    let payload: Value = serde_json::from_str(parent.payload.as_deref()?).ok()?;
    let follow_up = payload.get("followUp")?;
    if follow_up.get("type").and_then(Value::as_str) != Some("region-redo-tl") {
        return None;
    }
    follow_up
        .get("regionId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// Whether a cleanup job was queued by `coordinator::queue_late_patches`: patches for regions QA
/// kept, after the page was already translated and judged.
fn is_late_patch(parent: &Job) -> bool {
    parent
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|payload| {
            payload
                .get("followUp")
                .and_then(|follow_up| follow_up.get("type"))
                .and_then(Value::as_str)
                .map(|kind| kind == coordinator::LATE_PATCH_FOLLOW_UP)
        })
        .unwrap_or(false)
}

async fn apply_cleanup_callback(
    state: &AppState,
    image_id: Uuid,
    payload: &Value,
) -> Result<(), CleanupCallbackError> {
    let job_id = job_id_of(payload).ok_or("cleanup callback missing jobId")?;
    let page = coordinator::resolve_page_for_callback(&state.pool, image_id, page_id_of(payload))
        .await
        .ok_or("cleanup callback page no longer exists")?;

    let mut tx = state.pool.begin().await.map_err(|e| e.to_string())?;
    let parent: Job = sqlx::query_as("SELECT * FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(job_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    match coordinator::claim_callback_tx(&mut tx, Some(job_id), image_id, "cleanup")
        .await
        .map_err(|e| e.to_string())?
    {
        coordinator::ClaimOutcome::Claimed => {}
        // A re-sent delivery of the attempt that already landed: the patches are on the page and
        // translation was dispatched. Acknowledging it is correct.
        coordinator::ClaimOutcome::AlreadyApplied => {
            tx.rollback().await.map_err(|e| e.to_string())?;
            return Ok(());
        }
        // A superseded attempt. Nothing of its work is usable, and telling it "OK" would send it
        // on to report COMPLETED for a stage it no longer owns.
        coordinator::ClaimOutcome::NotCurrent => {
            tx.rollback().await.map_err(|e| e.to_string())?;
            return Err(CleanupCallbackError::Superseded);
        }
    }

    let mut expected = dispatched_cleanup_regions(&parent);
    let late_patch = is_late_patch(&parent);
    let mut problems: Vec<String> = Vec::new();
    // Regions whose cleanup columns this callback rewrote: the pass the Inpainting layer records.
    let mut settled: Vec<Uuid> = Vec::new();

    // The digest the worker echoes binds its whole run to the exact list it was handed. A
    // mismatch means it worked from something else, whatever its per-region statuses say.
    let dispatched_digest = parent
        .payload
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|value| {
            value
                .get("cleanupInputDigest")
                .and_then(Value::as_str)
                .map(str::to_owned)
        });
    if dispatched_digest.is_some()
        && dispatched_digest.as_deref() != payload.get("cleanupInputDigest").and_then(Value::as_str)
    {
        problems.push("cleanupInputDigest does not match the dispatched region list".into());
    }

    for outcome in string_array(payload, "regions") {
        let Some(region_id) = outcome
            .get("regionId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            problems.push("a cleanup outcome carried no usable regionId".into());
            continue;
        };
        // `remove` is what makes a repeat detectable: the second copy finds nothing left.
        let Some(dispatched_digest) = expected.remove(&region_id) else {
            problems.push(format!(
                "region {region_id} was reported but was not dispatched (or was reported twice)"
            ));
            continue;
        };
        if outcome.get("inputDigest").and_then(Value::as_str) != Some(dispatched_digest.as_str()) {
            problems.push(format!(
                "region {region_id} reported a different inputDigest"
            ));
            continue;
        }
        match outcome.get("status").and_then(Value::as_str).unwrap_or("") {
            // A policy exclusion is a complete outcome, not a missing one.  It can also be the
            // resolution of a prior cleanup review, so clear that marker and any old patch.
            "excluded" => {
                sqlx::query(
                    "UPDATE ocr_regions SET cleanup_mask_asset_id = NULL, cleanup_mask_sha256 = NULL, \
                       cleanup_mask_byte_length = NULL, cleanup_patch_asset_id = NULL, \
                       cleanup_patch_sha256 = NULL, cleanup_patch_byte_length = NULL, \
                       cleanup_bounds = NULL, cleanup_generator_sha256 = NULL, \
                       cleanup_diagnostics = $2, qa_status = CASE WHEN qa_status = 'cleanup_review' THEN NULL ELSE qa_status END, \
                       qa_feedback = CASE WHEN qa_status = 'cleanup_review' THEN NULL ELSE qa_feedback END \
                     WHERE id = $1 AND page_id = $3",
                )
                .bind(region_id)
                .bind(outcome.get("diagnostics").cloned())
                .bind(page.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
                settled.push(region_id);
            }
            status @ ("complete" | "degraded") => {
                let changed = sqlx::query(
                    "UPDATE ocr_regions SET cleanup_mask_asset_id = $2, cleanup_mask_sha256 = $3, \
                       cleanup_mask_byte_length = $4, cleanup_patch_asset_id = $5, \
                       cleanup_patch_sha256 = $6, cleanup_patch_byte_length = $7, \
                       cleanup_bounds = $8, cleanup_generator_sha256 = $9, \
                       cleanup_diagnostics = $10, \
                       qa_status = CASE WHEN qa_status = 'cleanup_review' THEN NULL ELSE qa_status END, \
                       qa_feedback = CASE WHEN qa_status = 'cleanup_review' THEN NULL ELSE qa_feedback END \
                     WHERE id = $1 AND page_id = $11",
                )
                .bind(region_id)
                .bind(outcome.get("cleanupMaskAssetId").and_then(Value::as_str))
                .bind(outcome.get("cleanupMaskSha256").and_then(Value::as_str))
                .bind(outcome.get("cleanupMaskByteLength").and_then(Value::as_i64))
                .bind(outcome.get("cleanupPatchAssetId").and_then(Value::as_str))
                .bind(outcome.get("cleanupPatchSha256").and_then(Value::as_str))
                .bind(
                    outcome
                        .get("cleanupPatchByteLength")
                        .and_then(Value::as_i64),
                )
                .bind(outcome.get("cleanupBounds").cloned())
                .bind(
                    outcome
                        .get("cleanupGeneratorSha256")
                        .and_then(Value::as_str),
                )
                .bind(outcome.get("diagnostics").cloned())
                .bind(page.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
                if changed.rows_affected() != 1 {
                    problems.push(format!(
                        "region {region_id} reported {status} but no longer belongs to page {}",
                        page.id
                    ));
                } else {
                    settled.push(region_id);
                }
            }
            // For a late patch, QA has already judged the region and kept it. Finding no
            // lettering only means there is no patch to draw: the region keeps its verdict and its
            // plate rather than being sent back to review, which would hide what QA kept.
            "uncertain" if late_patch => {
                sqlx::query(
                    "UPDATE ocr_regions SET cleanup_diagnostics = $2 WHERE id = $1 AND page_id = $3",
                )
                .bind(region_id)
                .bind(outcome.get("diagnostics").cloned())
                .bind(page.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            }
            // `uncertain` is a deterministic content finding, not an infrastructure failure:
            // retain the source pixels, make the review state visible, and continue the other
            // regions through translation.  It is deliberately distinct from QA's
            // `manual_review`, which remains the result of a QA verdict.
            "uncertain" => {
                let changed = sqlx::query(
                    "UPDATE ocr_regions SET cleanup_mask_asset_id = NULL, cleanup_mask_sha256 = NULL, \
                       cleanup_mask_byte_length = NULL, cleanup_patch_asset_id = NULL, \
                       cleanup_patch_sha256 = NULL, cleanup_patch_byte_length = NULL, \
                       cleanup_bounds = NULL, cleanup_generator_sha256 = NULL, \
                       cleanup_diagnostics = $2, qa_status = 'cleanup_review', \
                       qa_feedback = $4 \
                     WHERE id = $1 AND page_id = $3",
                )
                .bind(region_id)
                .bind(outcome.get("diagnostics").cloned())
                .bind(page.id)
                .bind(format!(
                    "Cleanup review required: source pixels preserved. {}",
                    outcome.get("diagnostics").and_then(Value::as_array)
                        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("; "))
                        .unwrap_or_default()
                ))
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
                if changed.rows_affected() != 1 {
                    problems.push(format!(
                        "region {region_id} reported uncertain cleanup but no longer belongs to page {}",
                        page.id
                    ));
                } else {
                    settled.push(region_id);
                }
            }
            "failed" => {
                let changed = sqlx::query(
                    "UPDATE ocr_regions SET cleanup_diagnostics = $2 \
                     WHERE id = $1 AND page_id = $3",
                )
                .bind(region_id)
                .bind(outcome.get("diagnostics").cloned())
                .bind(page.id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
                if changed.rows_affected() != 1 {
                    problems.push(format!(
                        "region {region_id} failed cleanup but no longer belongs to page {}",
                        page.id
                    ));
                } else {
                    problems.push(format!("region {region_id} failed cleanup"));
                }
            }
            other => problems.push(format!(
                "region {region_id} reported unknown status {other:?}"
            )),
        }
    }
    for missing in expected.keys() {
        problems.push(format!(
            "region {missing} was dispatched but never reported"
        ));
    }

    // Tracker R7: this pass's patches become a new Inpainting layer; the regions' older patches
    // are retired to history (user decisions R7-D2/D2b).
    crate::inpainting::record_cleanup_pass(&mut tx, page.id, &settled)
        .await
        .map_err(|e| e.to_string())?;

    // A cleanup queued for one merged region (see `merge_ocr_regions`) carries on into that
    // region's translation, not the page's: the rest of the page is already translated and paid for.
    let region_follow_up = region_redo_follow_up(&parent);

    // A failed cleanup withholds translation rather than translating a page whose Japanese is
    // still on it. The job is FAILED explicitly so it shows up as one, and the worker's bounded
    // retry (or a manual page redo) is what tries again.
    let dispatch = if late_patch {
        // The page is translated and judged already: no translation follows. Whatever patches
        // did land are drawn (the final-pass render after commit); a region that failed keeps
        // its plate and is not tried again.
        if !settled.is_empty() {
            crate::page_freshness::advance_page_revision(&mut tx, page.id)
                .await
                .map_err(|e| e.to_string())?;
        }
        if !problems.is_empty() {
            tracing::warn!(
                "Late cleanup for page {} left {} region(s) without a patch: {}",
                page.id,
                problems.len(),
                problems.join("; ")
            );
        }
        None
    } else if problems.is_empty() && region_follow_up.is_some() {
        // The new patch changes what the page draws even before its translation lands.
        crate::page_freshness::advance_page_revision(&mut tx, page.id)
            .await
            .map_err(|e| e.to_string())?;
        None
    } else if problems.is_empty() {
        Some(
            coordinator::persist_next_job_tx(
                &mut tx,
                &parent,
                "translation",
                image_id,
                &page,
                |_| {},
            )
            .await
            .map_err(|e| e.to_string())?,
        )
    } else {
        tracing::error!(
            "Cleanup for page {} is incomplete; withholding translation: {}",
            page.id,
            problems.join("; ")
        );
        sqlx::query(
            "UPDATE jobs SET status = 'FAILED', error = $2, updated_at = now() WHERE id = $1",
        )
        .bind(job_id)
        .bind(format!(
            "Cleanup incomplete ({} problem(s)); translation withheld. First: {}",
            problems.len(),
            problems[0]
        ))
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        None
    };
    tx.commit().await.map_err(|e| e.to_string())?;

    if late_patch && !settled.is_empty() {
        coordinator::render_after_late_patch(state, image_id, page.id).await;
    }

    if problems.is_empty()
        && let Some(region_id) = region_follow_up
        && let Err(err) = coordinator::trigger_redo(
            state,
            region_id,
            "translation",
            coordinator::RedoOptions::default(),
        )
        .await
    {
        tracing::error!(
            "Region {region_id} was cleaned after a merge but its translation could not be queued: {err}"
        );
    }

    // Redis publication happens only after the row is durable. A crash in between leaves a PENDING
    // row that startup recovery and `requeue_orphaned_pending_jobs` republish.
    if let Some((next_id, next_payload)) = dispatch {
        coordinator::push_persisted_job_if_queue_running(
            state,
            &next_id,
            "translation",
            &next_payload,
        )
        .await;
    }
    Ok(())
}

/// POST /api/internal/jobs/callback/qa-re-ocr
pub async fn qa_re_ocr_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/qa-re-ocr");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };
    let results = string_array(&payload, "results")
        .into_iter()
        .cloned()
        .collect::<Vec<Value>>();

    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity.clone(),
            coordinator::handle_qa_re_ocr_callback(
                &state,
                job_id_of(&payload),
                image_id,
                page_id_of(&payload),
                &results,
                payload.get("cost"),
            ),
        )
        .await
    {
        Ok(()) => StatusCode::OK.into_response(),
        Err(err) => {
            tracing::error!("Error processing QA Re-OCR callback: {err}");
            coordinator::mark_claimed_callback_failed(&state, &identity.job_id, &err).await;
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/images/{imageId}/qa-hybrid-prepare
pub async fn qa_hybrid_prepare(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(image_id): Path<Uuid>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/images/{imageId}/qa-hybrid-prepare");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    // Prepare edits layers and advances the page revision, so only the current attempt of this
    // image's QA job may call it: a superseded attempt must not rewrite a newer run's page.
    let identity = match callback_identity(&headers, None) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let current: Result<Option<i32>, sqlx::Error> = sqlx::query_scalar(
        "SELECT 1 FROM jobs WHERE id = $1 AND type = 'qa' AND image_id = $2 \
           AND status = 'PROCESSING' AND attempt = $3 AND lease_token = $4 \
           AND callback_applied_at IS NULL",
    )
    .bind(&identity.job_id)
    .bind(image_id)
    .bind(identity.attempt)
    .bind(&identity.lease_token)
    .fetch_optional(&state.pool)
    .await;
    match current {
        Ok(Some(_)) => {}
        Ok(None) => {
            return (
                StatusCode::CONFLICT,
                "Hybrid QA prepare is not from the current QA attempt",
            )
                .into_response();
        }
        Err(err) => return internal_error_text(err.to_string()),
    }
    let qa_results = string_array(&payload, "qaResults")
        .into_iter()
        .cloned()
        .collect::<Vec<Value>>();

    match coordinator::prepare_hybrid_qa(&state, image_id, page_id_of(&payload), &qa_results).await
    {
        Ok(Some(render_payload)) => Json(render_payload).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => {
            tracing::error!("Error preparing hybrid QA: {err}");
            internal_error_text(err)
        }
    }
}

/// POST /api/internal/jobs/callback/qa — verdict drives the SSE notification text.
pub async fn qa_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/qa");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };

    let ctx = resolve_notification_context(&state, image_id, page_id_of(&payload)).await;

    let qa_results = string_array(&payload, "qaResults")
        .into_iter()
        .cloned()
        .collect::<Vec<Value>>();
    let cost = payload.get("cost").cloned();

    let result = coordinator::CALLBACK_IDENTITY
        .scope(
            identity.clone(),
            coordinator::handle_qa_callback(
                &state,
                job_id_of(&payload),
                image_id,
                page_id_of(&payload),
                &qa_results,
                cost.as_ref(),
                &payload,
            ),
        )
        .await;
    // §7: a QA run that leaves explained manual work on the page (its own manual verdicts, or
    // declines nothing settled) finishes as NEEDS_REVIEW. An incomplete QA run is a failure,
    // decided inside the handler, and is not touched here.
    if let Ok(outcome) = &result
        && *outcome != "QA_INCOMPLETE"
        && let Some(page_id) = page_id_of(&payload)
        && coordinator::page_has_open_review(&state.pool, page_id).await
    {
        coordinator::mark_needs_review(&state, &identity).await;
    }
    match result {
        Ok("COMPLETED") => {
            emit_qa_notification(
                &state,
                image_id,
                "SUCCESS",
                "Page Processing Complete",
                "All processing steps finished successfully.",
                &ctx,
            )
            .await;
            StatusCode::OK.into_response()
        }
        // The final render will emit "Page Processing Complete" once it lands; saying it here
        // would announce corrections the exported PNG does not carry yet.
        Ok("COMPLETED_PENDING_RENDER") => StatusCode::OK.into_response(),
        Ok("COMPLETED_NO_QA") => {
            emit_qa_notification(
                &state,
                image_id,
                "WARNING",
                "Processing Complete, QA Skipped",
                "Processing finished, but QA returned no usable results and was not applied.",
                &ctx,
            )
            .await;
            StatusCode::OK.into_response()
        }
        Ok("QA_INCOMPLETE") => {
            emit_qa_notification(
                &state,
                image_id,
                "WARNING",
                "QA Incomplete — Review Needed",
                "QA did not return a complete, valid verdict for every translated region. No verdict \
                 was applied and the page is not marked as passed; retry the failed QA job from the queue \
                 or review the page by hand.",
                &ctx,
            )
            .await;
            StatusCode::OK.into_response()
        }
        Ok("COMPLETED_WITH_FAILURES") => {
            emit_qa_notification(
                &state,
                image_id,
                "WARNING",
                "Processing Finished With QA Failures",
                "QA still rejected some regions after the retry limit. Review the flagged regions.",
                &ctx,
            )
            .await;
            StatusCode::OK.into_response()
        }
        Ok("MANUAL_REVIEW") => {
            emit_qa_notification(
                &state,
                image_id,
                "WARNING",
                "Manual Review Needed",
                "QA pipeline halted because some regions require manual intervention.",
                &ctx,
            )
            .await;
            StatusCode::OK.into_response()
        }
        Ok(_) => StatusCode::OK.into_response(),
        Err(err) => {
            tracing::error!("Error processing QA callback: {err}");
            coordinator::mark_claimed_callback_failed(&state, &identity.job_id, &err).await;
            emit_qa_notification(
                &state,
                image_id,
                "ERROR",
                "QA Failed",
                "An error occurred during QA checks.",
                &ctx,
            )
            .await;
            internal_error_text(err)
        }
    }
}

/// Series/chapter/page labels appended to callback notifications (" (Series Ch.2 p.14)").
async fn resolve_notification_context(
    state: &AppState,
    image_id: Uuid,
    callback_page_id: Option<Uuid>,
) -> HashMap<String, String> {
    let mut context = HashMap::new();
    let pages: Vec<Page> = sqlx::query_as("SELECT * FROM pages WHERE image_id = $1")
        .bind(image_id)
        .fetch_all(&state.pool)
        .await
        .unwrap_or_default();
    let Some(page) = callback_page_id
        .and_then(|pid| pages.iter().find(|p| p.id == pid))
        .or_else(|| pages.first())
    else {
        return context;
    };
    context.insert("pageNumber".into(), page.page_number.to_string());

    let chapter: Option<Chapter> = sqlx::query_as("SELECT * FROM chapters WHERE id = $1")
        .bind(page.chapter_id)
        .fetch_optional(&state.pool)
        .await
        .ok()
        .flatten();
    if let Some(chapter) = chapter {
        context.insert("chapterNumber".into(), chapter.chapter_number.to_string());
        context.insert("chapterTitle".into(), chapter.title.unwrap_or_default());
        let series: Option<Series> = sqlx::query_as("SELECT * FROM series WHERE id = $1")
            .bind(chapter.series_id)
            .fetch_optional(&state.pool)
            .await
            .ok()
            .flatten();
        if let Some(series) = series {
            context.insert("seriesTitle".into(), series.title);
        }
    }
    context
}

fn format_message(base: &str, ctx: &HashMap<String, String>) -> String {
    if ctx.is_empty() {
        return base.to_string();
    }
    let series = ctx.get("seriesTitle").map(String::as_str).unwrap_or("");
    let ch_num = ctx.get("chapterNumber").map(String::as_str).unwrap_or("");
    let p_num = ctx.get("pageNumber").map(String::as_str).unwrap_or("");

    let mut out = String::from(base);
    out.push_str(" (");
    if !series.is_empty() {
        out.push_str(series);
        out.push(' ');
    }
    if !ch_num.is_empty() {
        out.push_str("Ch.");
        out.push_str(ch_num);
        out.push(' ');
    }
    if !p_num.is_empty() {
        out.push_str("p.");
        out.push_str(p_num);
    }
    let formatted = format!("{out})");
    formatted.replace(" )", ")").trim().to_string()
}

async fn emit_qa_notification(
    state: &AppState,
    image_id: Uuid,
    kind: &str,
    title: &str,
    base_message: &str,
    ctx: &HashMap<String, String>,
) {
    let message = format_message(base_message, ctx);
    state
        .sse
        .emit_notification_for_image(image_id, kind, title, &message, Some(ctx))
        .await;
}

/// One row per translation run for the refusal-channel A/B (`translation_refusal_runs`).
///
/// Written only for the attempt whose result was applied. The translation handler answers `Ok`
/// for a stale attempt and for a repeated delivery too, applying nothing, so `Ok` alone does not
/// say this run counted; the job row does. The first applied record stands -- a repeat of the same
/// attempt carries the same record anyway.
///
/// Never fails the callback: the translations are already applied, and losing a measurement must
/// not make the worker retry a page.
async fn record_refusal_run(
    state: &AppState,
    identity: &coordinator::CallbackIdentity,
    image_id: Uuid,
    page_id: Option<Uuid>,
    record: &Value,
) {
    let Some(fields) = record.as_object() else {
        return;
    };
    let text = |key: &str| {
        fields
            .get(key)
            .and_then(Value::as_str)
            .map(|value| value.chars().take(255).collect::<String>())
    };
    let outcome = |key: &str| {
        fields
            .get("outcomes")
            .and_then(|outcomes| outcomes.get(key))
            .and_then(Value::as_i64)
            .and_then(|count| i32::try_from(count).ok())
            .unwrap_or(0)
    };
    let regions = fields
        .get("regions")
        .and_then(Value::as_i64)
        .and_then(|count| i32::try_from(count).ok())
        .unwrap_or(0);
    let refusals = fields
        .get("refusals")
        .filter(|list| list.is_array())
        .cloned()
        .unwrap_or_else(|| serde_json::json!([]));
    // The ladder's record (worker refusal plan §1/§3), kept whole: it is ids, models, stages and
    // counts by construction. Absent on a run from an older worker, which stays NULL (unknown).
    let refusal_alternates = fields
        .get("refusalAlternates")
        .filter(|v| v.is_array())
        .cloned();
    let recovery = fields.get("recovery").filter(|v| v.is_object()).cloned();
    let job_id = identity.job_id.as_str();
    let result = sqlx::query(
        "INSERT INTO translation_refusal_runs (job_id, image_id, page_id, channel, tl_provider, \
           tl_model, use_fallback_models, response_format, regions, translated, refused, \
           unreadable, unavailable, rejected, refusals, provider_blocked, refusal_alternates, \
           recovery) \
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$19,$20,$21 \
         WHERE EXISTS (SELECT 1 FROM jobs WHERE id = $1 AND callback_applied_at IS NOT NULL \
                         AND attempt = $16 AND input_generation = $17 AND lease_token = $18) \
         ON CONFLICT (job_id) DO NOTHING",
    )
    .bind(job_id)
    .bind(image_id)
    .bind(page_id)
    .bind(text("channel").unwrap_or_else(|| "off".into()))
    .bind(text("tlProvider"))
    .bind(text("tlModel"))
    .bind(fields.get("useFallbackModels").and_then(Value::as_bool))
    .bind(text("responseFormat"))
    .bind(regions)
    .bind(outcome("translated"))
    .bind(outcome("refused"))
    .bind(outcome("unreadable"))
    .bind(outcome("unavailable"))
    .bind(outcome("rejected"))
    .bind(refusals)
    .bind(identity.attempt)
    .bind(identity.input_generation)
    .bind(&identity.lease_token)
    .bind(outcome("provider_blocked"))
    .bind(refusal_alternates)
    .bind(recovery)
    .execute(&state.pool)
    .await;
    if let Err(err) = result {
        tracing::warn!("Could not record the refusal A/B run for job {job_id}: {err}");
    }
}

/// POST /api/internal/ocr-regions/{id}/callback — single-region redo result.
pub async fn region_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(region_id): Path<Uuid>,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/ocr-regions/{id}/callback");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    // Identity is required only when the body names a job. A region result with no `jobId` is a
    // shape the worker still produces (`handlers/redo.py` sets the field only when it has one),
    // and it is the same shape that already skips the claim below — there is nothing for the
    // identity to fence. A body that DOES name a job must prove it is the current attempt.
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => Some(identity),
        Err(rejection) => {
            if job_id_of(&payload).is_some() {
                return rejection.into_response();
            }
            None
        }
    };

    let obj = payload.as_object();
    let Some(fields) = obj else {
        return internal_error_text("payload must be an object");
    };

    // Which redo this callback belongs to, and -- separately -- whether it produced anything.
    //
    // These were one flag (`contains_key("translatedText")`), which made them impossible to tell
    // apart: the worker had to send the key even on failure, or the claim below would look up a
    // `region-redo-ocr` job, mismatch the real `region-redo-tl` one and return NotCurrent (see
    // claim_callback_tx), answer 409, and send the worker into an RQ retry. So the worker sends
    // `redoType` now; `contains_key` stays as the fallback for a worker that predates it.
    let redo_type = fields.get("redoType").and_then(Value::as_str);
    let translated = match redo_type {
        Some(kind) => kind.eq_ignore_ascii_case("translation"),
        None => fields.contains_key("translatedText"),
    };
    let translation_failed_flag = fields
        .get("translationFailed")
        .and_then(Value::as_str)
        .map(|s| s.eq_ignore_ascii_case("true"))
        .or_else(|| fields.get("translationFailed").and_then(Value::as_bool))
        .unwrap_or(false);
    // A refusal, a provider failure or an empty string are all "this attempt said nothing".
    let produced = translated
        && !translation_failed_flag
        && fields
            .get("translatedText")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty());

    // Resolved once and reused: the claim below and the cost write both need it.
    let image_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT p.image_id FROM ocr_regions r JOIN pages p ON p.id = r.page_id WHERE r.id = $1",
    )
    .bind(region_id)
    .fetch_optional(&state.pool)
    .await
    .ok()
    .flatten();

    // Claim, region write and history layer go in together or not at all.
    //
    // Claiming first and failing left the delivery flagged applied with nothing written, so the
    // worker's retry was dropped as a duplicate and the result lost. Claiming afterwards was worse
    // in a different way: a stale redelivery of an older job overwrote the canonical text *before*
    // being recognised as a duplicate, so the region carried an old reading while the visible
    // overlay showed the newer one — and the next translation redo read the stale value. A rollback
    // now releases the claim, so a retry can do the work properly.
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(err) => {
            tracing::error!("Region {region_id} callback could not open a transaction: {err}");
            return internal_error_text(err);
        }
    };

    // Only deduplicate a delivery that names its job: without one there is no safe way to tell
    // which of several in-flight region redos on this image it belongs to.
    let claim_job_id = fields
        .get("jobId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    if let (Some(image_id), Some(job_id), Some(identity)) = (image_id, claim_job_id, identity) {
        let job_type = if translated {
            "region-redo-tl"
        } else {
            "region-redo-ocr"
        };
        match coordinator::CALLBACK_IDENTITY
            .scope(
                identity,
                coordinator::claim_callback_tx(&mut tx, Some(job_id), image_id, job_type),
            )
            .await
        {
            Ok(coordinator::ClaimOutcome::Claimed) => {}
            Ok(coordinator::ClaimOutcome::AlreadyApplied) => {
                // Already applied; the first delivery did the work. Nothing written, nothing to undo.
                let _ = tx.rollback().await;
                return StatusCode::OK.into_response();
            }
            Ok(coordinator::ClaimOutcome::NotCurrent) => {
                let _ = tx.rollback().await;
                return (
                    StatusCode::CONFLICT,
                    "This attempt has been superseded; its result was not applied",
                )
                    .into_response();
            }
            Err(err) => {
                tracing::error!("Region {region_id} callback could not claim its job: {err}");
                let _ = tx.rollback().await;
                return internal_error_text(err);
            }
        }
    }

    // A redo that produced nothing leaves the previous translation exactly as it was.
    //
    // Why a redo produced nothing, for the Reader to show. This route has its own UPDATE -- the
    // page-translation path in `coordinator.rs` is a different statement -- so the reason has to
    // be written here too, or a refused redo reports nothing and looks exactly like a redo that
    // quietly did nothing. Written only on a translation redo (`$6`), because an OCR redo says
    // nothing about translation, and cleared whenever the redo produced text (`$4`). A redo that
    // fails without stating a reason keeps the last one stated.
    let failure_reason = fields
        .get("failureReason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(|reason| reason.chars().take(32).collect::<String>());
    let refusal_detail = fields
        .get("refusalDetail")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
        .map(|detail| detail.chars().take(500).collect::<String>());

    // This used to write `translated_text = $5` whenever the key was present and, in the same
    // breath, `translation_failed = FALSE` -- so a failed redo nulled a good translation *and*
    // cleared the flag that marks it unusable. One click on "Redo TL" against a model that
    // refuses was enough to lose the text, which is what made the bare and no-fallback variants
    // unsafe to offer. `translation_failed` is raised only when there is nothing to fall back on.
    if let Err(err) = sqlx::query(
        "UPDATE ocr_regions SET \
           text = COALESCE($2, text), \
           detected_language = COALESCE($3, detected_language), \
           translated_text = CASE WHEN $4 THEN $5 ELSE translated_text END, \
           translation_failed = CASE WHEN $4 THEN FALSE \
                                     WHEN $6 AND (translated_text IS NULL OR translated_text = '') THEN TRUE \
                                     ELSE translation_failed END, \
           confidence = COALESCE($7, confidence), \
           translation_failure_reason = CASE WHEN $4 THEN NULL \
                                            WHEN $6 THEN $8 \
                                            ELSE translation_failure_reason END, \
           translation_refusal_detail = CASE WHEN $4 THEN NULL \
                                            WHEN $6 THEN COALESCE($9, translation_refusal_detail) \
                                            ELSE translation_refusal_detail END \
         WHERE id = $1",
    )
    .bind(region_id)
    .bind(fields.get("text").and_then(Value::as_str))
    .bind(fields.get("detectedLanguage").and_then(Value::as_str))
    .bind(produced)
    .bind(fields.get("translatedText").and_then(Value::as_str))
    .bind(translated)
    .bind(fields.get("confidence").and_then(Value::as_f64))
    .bind(&failure_reason)
    .bind(&refusal_detail)
    .execute(&mut *tx)
    .await
    {
        tracing::error!("Error processing region callback: {err}");
        let _ = tx.rollback().await;
        return internal_error_text(err);
    }

    // Record the redo as a one-element layer stacked on top rather than overwriting the element in
    // place. The old text used to be destroyed here — the only step in the editor that could not be
    // undone, in the one place a user is most likely to want to compare two readings.
    let (layer_type, new_text) = if translated {
        (
            "translation",
            fields.get("translatedText").and_then(Value::as_str),
        )
    } else {
        ("ocr", fields.get("text").and_then(Value::as_str))
    };
    // No overlay for a redo that produced nothing. The overlay is a new layer at the top of the
    // stack, visible for a translation, carrying this redo's text -- so writing one with no text
    // would cover the reading it was meant to replace with a blank, which is the same data loss
    // the UPDATE above now avoids, arriving by a different route. There is also nothing to record:
    // an overlay exists to let someone compare two readings, and a refusal is not a reading.
    //
    // Only the overlay is skipped. The attempt was still paid for, and its cost is saved below in
    // the same transaction as the claim: returning here, as this once did, committed the claim and
    // dropped the cost, and a redelivery could not repair it because the callback was applied.
    // A translation redo writes history only when it *produced* a translation: a reply flagged
    // failed (a decline, a rejected or truncated answer) is not a reading even when the worker
    // sent text along with the flag. An OCR redo has no such flag; its text is the reading.
    let has_text = if translated {
        produced
    } else {
        new_text.is_some_and(|text| !text.trim().is_empty())
    };
    if !has_text {
        tracing::info!(
            "Region {region_id} {layer_type} redo produced no text; keeping the previous reading \
             and writing no overlay"
        );
    }

    // Ok(None) means there was nothing to supersede, which is fine. An Err means the history layer
    // genuinely failed to write, and acknowledging that would leave the canonical text changed with
    // no record of what it replaced and no retry able to repair it.
    let overlay = if has_text {
        coordinator::create_region_redo_overlay(
            &mut tx,
            region_id,
            new_text,
            layer_type,
            claim_job_id,
        )
        .await
    } else {
        Ok(None)
    };
    match overlay {
        // A new overlay changes what the page draws, so the page advances with it; otherwise the
        // render and export kept showing the reading this redo replaced.
        Ok(Some(_)) => {
            let advanced = async {
                let page_id: Uuid =
                    sqlx::query_scalar("SELECT page_id FROM ocr_regions WHERE id = $1")
                        .bind(region_id)
                        .fetch_one(&mut *tx)
                        .await?;
                crate::page_freshness::advance_page_revision(&mut tx, page_id).await
            }
            .await;
            if let Err(err) = advanced {
                tracing::error!("Region {region_id} redo could not advance its page: {err}");
                let _ = tx.rollback().await;
                return internal_error_text(err);
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::error!("Region {region_id} redo overlay could not be written: {err}");
            let _ = tx.rollback().await;
            return internal_error_text(err);
        }
    }

    // The callback claim and its paid-model spend are one delivery. If the cost insert fails,
    // rolling this transaction back leaves the job unclaimed so the worker can retry everything.
    if let Some(cost) = fields.get("cost").filter(|cost| !cost.is_null()) {
        match image_id {
            Some(image_id) => {
                if let Err(err) = coordinator::save_job_costs_tx(
                    &mut tx,
                    image_id,
                    fields.get("jobId").and_then(Value::as_str),
                    cost,
                )
                .await
                {
                    tracing::error!(
                        "Region {region_id} callback could not persist its cost: {err}"
                    );
                    let _ = tx.rollback().await;
                    return internal_error_text(err);
                }
            }
            None => tracing::warn!(
                "Region {region_id} callback carried a cost but no image could be resolved for it"
            ),
        }
    }

    if let Err(err) = tx.commit().await {
        tracing::error!("Region {region_id} callback could not commit: {err}");
        return internal_error_text(err);
    }

    // A re-read invalidates the translation that was made from the old text, so redoing the
    // OCR carries on into a redo of that bubble's translation: one new OCR layer, then one
    // new translation layer. The translation job reads the region's current text, which is
    // why the in-place write above is kept — the layers are the history, `ocr_regions` is
    // what the next stage reads.
    //
    // Redoing a translation on its own does not come back the other way. Asking for a new
    // wording is not a claim that the source text was misread, and re-running OCR would
    // throw away the reading the user was working from.
    //
    // Enqueued after the commit, so it cannot be rolled back once queued. The cost of that
    // ordering is that a failure here leaves a re-read page with its old translation and no
    // retry to fix it — logged loudly, and recoverable by redoing the translation by hand.
    // Only after a re-read that produced text: an empty one changed nothing to re-translate.
    if has_text
        && !translated
        && let Err(err) = coordinator::trigger_redo(
            &state,
            region_id,
            "translation",
            coordinator::RedoOptions::default(),
        )
        .await
    {
        tracing::error!(
            "Region {region_id} was re-read but its translation could not be requeued ({err}) \
             — the page now shows a new reading with its previous translation, redo the \
             translation for this bubble to resolve it"
        );
    }
    StatusCode::OK.into_response()
}

/// Sub-router mounted under `/api/internal`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/jobs/{jobId}/status",
            axum::routing::patch(update_job_status),
        )
        .route("/jobs/{jobId}", get(get_job))
        .route("/jobs/{jobId}/late-usage", axum::routing::post(late_usage))
        .route("/images/{imageId}", get(get_image_info).head(image_exists))
        .route(
            "/images/{imageId}/qa-hybrid-prepare",
            axum::routing::post(qa_hybrid_prepare),
        )
        .route("/jobs/callback/panel", axum::routing::post(panel_callback))
        .route("/jobs/callback/ocr", axum::routing::post(ocr_callback))
        .route(
            "/jobs/callback/cleanup",
            axum::routing::post(cleanup_callback),
        )
        .route(
            "/jobs/callback/manual-cleanup",
            axum::routing::post(manual_cleanup_callback),
        )
        .route(
            "/jobs/callback/layout",
            axum::routing::post(layout_callback),
        )
        .route(
            "/jobs/callback/translation",
            axum::routing::post(translation_callback),
        )
        .route("/jobs/callback/qa", axum::routing::post(qa_callback))
        .route(
            "/jobs/callback/qa-re-ocr",
            axum::routing::post(qa_re_ocr_callback),
        )
        .route(
            "/jobs/callback/render",
            axum::routing::post(render_callback_route),
        )
        .route(
            "/ocr-regions/{id}/callback",
            axum::routing::post(region_callback),
        )
}

async fn render_callback_route(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Value>, axum::extract::rejection::JsonRejection>,
) -> Response {
    // Was `HashMap<String, String>`; the browser-render callback (tracker R1) also carries the
    // integer page revision and the renderer's layout diagnostics array.
    let Ok(Json(payload)) = body else {
        return crate::error::unreadable_body("/api/internal/jobs/callback/render");
    };
    if let Some(denied) = guard(&state, &headers) {
        return denied;
    }
    let identity = match callback_identity(&headers, job_id_of(&payload)) {
        Ok(identity) => identity,
        Err(rejection) => return rejection.into_response(),
    };
    let Some(image_id) = payload
        .get("imageId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
    else {
        return internal_error_text("imageId missing or unparsable");
    };
    let page_id = payload
        .get("pageId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let diagnostics = payload
        .get("diagnostics")
        .filter(|d| d.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));
    // Resolved layout per text object (font px, line breaks); tracker R2 (c).
    let layout = payload
        .get("layout")
        .filter(|l| l.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));

    let expected: Option<(i32, String)> = match sqlx::query_as(
        "SELECT page_revision, logical_scene_sha256 FROM page_render_jobs WHERE job_id=$1",
    )
    .bind(&identity.job_id)
    .fetch_optional(&state.pool)
    .await
    {
        Ok(row) => row,
        Err(err) => return internal_error_text(err.to_string()),
    };
    let Some((revision, digest)) = expected else {
        return (
            StatusCode::CONFLICT,
            "Render job has no immutable scene ledger",
        )
            .into_response();
    };
    if payload.get("pageRevision").and_then(Value::as_i64) != Some(i64::from(revision))
        || payload.get("logicalSceneSha256").and_then(Value::as_str) != Some(digest.as_str())
        || payload.get("renderedPngSha256") != payload.get("artifact").and_then(|a| a.get("sha256"))
    {
        return (
            StatusCode::CONFLICT,
            "Render callback identity does not match its queued scene",
        )
            .into_response();
    }

    match coordinator::CALLBACK_IDENTITY
        .scope(
            identity,
            coordinator::handle_render_callback(
                &state,
                payload.get("jobId").and_then(Value::as_str),
                image_id,
                page_id,
                diagnostics,
                layout,
                payload.get("artifact").cloned().unwrap_or(Value::Null),
            ),
        )
        .await
    {
        Ok(outcome) => {
            // A callback for an old revision may be valid for its own job, but it must not
            // refresh image-level freshness, regenerate a mutable-path thumbnail, or announce
            // completion for the page's newer scene.
            if outcome.artifact_current {
                let _ = sqlx::query("UPDATE images SET last_rendered_at = now() WHERE id = $1")
                    .bind(image_id)
                    .execute(&state.pool)
                    .await;
            }
            if outcome.completes_pipeline {
                let ctx = resolve_notification_context(&state, image_id, page_id).await;
                emit_qa_notification(
                    &state,
                    image_id,
                    "SUCCESS",
                    "Page Processing Complete",
                    "All processing steps finished successfully.",
                    &ctx,
                )
                .await;
            }
            StatusCode::OK.into_response()
        }
        Err(err) => {
            tracing::error!("Error processing render callback: {err}");
            internal_error_text(err)
        }
    }
}

#[cfg(test)]
mod stage_verdict_tests {
    use super::translation_stage_failed;
    use serde_json::json;

    fn ok() -> serde_json::Value {
        json!({"regionId": "r", "translationFailed": false})
    }
    fn failed(reason: &str) -> serde_json::Value {
        json!({"regionId": "r", "translationFailed": true, "failureReason": reason})
    }

    #[test]
    fn half_or_more_exhausted_fails_the_stage() {
        // Just below, exactly at, and above half.
        let below = [ok(), ok(), ok(), failed("unavailable"), failed("rejected")];
        assert_eq!(translation_stage_failed(&below), None);
        let at = [ok(), failed("unavailable")];
        assert_eq!(translation_stage_failed(&at), Some((1, 2)));
        let above = [ok(), failed("unavailable"), failed("rejected")];
        assert_eq!(translation_stage_failed(&above), Some((2, 3)));
        // A lost reply is operational too: the stage fails, and a retry is the user's call.
        let lost = [ok(), failed("delivery_uncertain")];
        assert_eq!(translation_stage_failed(&lost), Some((1, 2)));
    }

    #[test]
    fn declines_blocks_and_unreadables_are_in_neither_count() {
        let mixed = [
            ok(),
            failed("refused"),
            failed("provider_blocked"),
            failed("unreadable"),
            failed("refused"),
        ];
        assert_eq!(translation_stage_failed(&mixed), None);
        // All declined: no denominator, so no rate and no false pass or fail.
        let all_declined = [failed("refused"), failed("refused")];
        assert_eq!(translation_stage_failed(&all_declined), None);
        // Nothing to translate.
        assert_eq!(translation_stage_failed(&[json!({})]), None);
    }
}
