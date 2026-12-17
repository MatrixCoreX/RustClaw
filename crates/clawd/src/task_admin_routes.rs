use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use claw_core::conversation_control::{
    CancelCurrentConversationTaskRequest, CancelCurrentConversationTaskStatus,
    CONVERSATION_CONTROL_SCHEMA_VERSION,
};
use claw_core::conversation_input::OwnedConversationInputScope;
use claw_core::types::{ApiResponse, AuthIdentity};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tracing::{error, info};

use crate::AppState;

#[path = "task_admin_session_scope.rs"]
mod session_scope;

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ActiveTasksScope {
    #[default]
    Accessible,
    CurrentSession,
}

#[derive(Debug, Deserialize)]
pub(super) struct CancelTasksRequest {
    #[serde(default)]
    scope: ActiveTasksScope,
    user_id: i64,
    chat_id: i64,
    exclude_task_id: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ActiveTasksRequest {
    #[serde(default)]
    scope: ActiveTasksScope,
    user_id: i64,
    chat_id: i64,
    exclude_task_id: Option<String>,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct TaskHistoryRequest {
    user_id: i64,
    chat_id: i64,
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct AutomationRunsRequest {
    user_id: i64,
    chat_id: i64,
    job_id: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub(super) struct CancelOneTaskRequest {
    #[serde(default)]
    scope: ActiveTasksScope,
    expected_task_id: Option<String>,
    user_id: i64,
    chat_id: i64,
    index: usize,
    exclude_task_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CancelTaskByIdRequest {
    task_id: String,
    #[serde(default)]
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResumeTaskByIdRequest {
    task_id: String,
    checkpoint_id: Option<String>,
    resume_reason: Option<String>,
    user_message: Option<String>,
    new_constraints: Option<Value>,
    approval_request_id: Option<String>,
    approval_decision: Option<String>,
    #[serde(default)]
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PauseTaskByIdRequest {
    task_id: String,
    pause_seconds: Option<u64>,
    expected_control_seq: Option<i64>,
    #[serde(default)]
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SteerTaskByIdRequest {
    task_id: String,
    user_message: Option<String>,
    new_constraints: Option<Value>,
    expected_control_seq: Option<i64>,
    #[serde(default)]
    idempotency_key: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct RetryChildTaskByIdRequest {
    parent_task_id: String,
    child_task_id: String,
    revised_goal: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct StopChildTasksByParentRequest {
    parent_task_id: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct CloseChildTaskByIdRequest {
    parent_task_id: String,
    child_task_id: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct GoalByTaskIdRequest {
    task_id: String,
    operation: String,
    goal: Option<Value>,
}

#[derive(Debug, Deserialize)]
pub(super) struct RevokeApprovalScopeGrantRequest {
    grant_id: String,
}

fn task_admin_sensitive_field_name(field: &str) -> bool {
    let normalized = field.trim().to_ascii_lowercase().replace(['-', '.'], "_");
    normalized == "key"
        || normalized == "auth"
        || normalized.ends_with("_key")
        || normalized.contains("token")
        || normalized.contains("secret")
        || normalized.contains("password")
        || normalized.contains("passwd")
        || normalized.contains("cookie")
        || normalized.contains("credential")
        || normalized.contains("ticket")
        || normalized.contains("signature")
        || normalized.contains("authorization")
}

fn task_admin_public_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                let value = if task_admin_sensitive_field_name(key) {
                    json!("[REDACTED]")
                } else {
                    task_admin_public_json(child)
                };
                out.insert(key.clone(), value);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(task_admin_public_json).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

fn authorize_task_admin_request(
    state: &AppState,
    headers: &HeaderMap,
    requested_user_id: i64,
) -> Result<i64, (StatusCode, Json<ApiResponse<serde_json::Value>>)> {
    let provided_key = crate::auth_key_from_headers(headers)
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(raw_key) = provided_key {
        match crate::resolve_auth_identity_by_key(state, raw_key) {
            Ok(Some(identity)) => return Ok(identity.user_id),
            Ok(None) => {
                return Err(super::api_err::<serde_json::Value>(
                    StatusCode::UNAUTHORIZED,
                    "auth_key_invalid",
                ));
            }
            Err(err) => {
                error!("Resolve task admin actor failed: {}", err);
                return Err(super::api_err::<serde_json::Value>(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Auth lookup failed",
                ));
            }
        }
    }
    if crate::is_user_allowed(state, requested_user_id) {
        Ok(requested_user_id)
    } else {
        Err(super::api_err::<serde_json::Value>(
            StatusCode::FORBIDDEN,
            "Unauthorized user",
        ))
    }
}

fn require_task_admin_identity(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(AuthIdentity, String), (StatusCode, Json<ApiResponse<serde_json::Value>>)> {
    let Some(raw_key) = crate::auth_key_from_headers(headers)
        .map(str::trim)
        .filter(|v| !v.is_empty())
    else {
        return Err(super::api_err::<serde_json::Value>(
            StatusCode::UNAUTHORIZED,
            "auth_key_required",
        ));
    };
    let normalized_key = crate::normalize_user_key(raw_key);
    match crate::resolve_auth_identity_by_key(state, &normalized_key) {
        Ok(Some(identity)) => Ok((identity, normalized_key)),
        Ok(None) => Err(super::api_err::<serde_json::Value>(
            StatusCode::UNAUTHORIZED,
            "auth_key_invalid",
        )),
        Err(err) => {
            error!("Resolve task admin identity failed: {}", err);
            Err(super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "auth_lookup_failed",
            ))
        }
    }
}

fn task_admin_target_matches_identity(
    target: &crate::TaskAdminTarget,
    identity: &AuthIdentity,
    normalized_key: &str,
) -> bool {
    if identity.role == "admin" || target.user_id == identity.user_id {
        return true;
    }
    target
        .user_key
        .as_deref()
        .map(crate::normalize_user_key)
        .is_some_and(|task_key| task_key == normalized_key)
}

fn authorized_task_admin_target_by_id(
    state: &AppState,
    headers: &HeaderMap,
    task_id: &str,
) -> Result<crate::TaskAdminTarget, (StatusCode, Json<ApiResponse<serde_json::Value>>)> {
    let (identity, normalized_key) = require_task_admin_identity(state, headers)?;
    let task_id = task_id.trim();
    if task_id.is_empty() {
        return Err(super::api_err::<serde_json::Value>(
            StatusCode::BAD_REQUEST,
            "task_id_required",
        ));
    }
    let target = match crate::get_task_admin_target(state, task_id) {
        Ok(Some(target)) => target,
        Ok(None) => {
            return Err(super::api_err::<serde_json::Value>(
                StatusCode::NOT_FOUND,
                "task_not_found",
            ));
        }
        Err(err) => {
            error!("task_admin_target_lookup_failed err={}", err);
            return Err(super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_lookup_failed",
            ));
        }
    };
    if !task_admin_target_matches_identity(&target, &identity, &normalized_key) {
        return Err(super::api_err::<serde_json::Value>(
            StatusCode::FORBIDDEN,
            "task_owner_mismatch",
        ));
    }
    Ok(target)
}

type TaskAdminApiResponse = (StatusCode, Json<ApiResponse<Value>>);

enum RouteMutationStart<'a> {
    Guard(RouteMutationGuard<'a>),
    Replay(TaskAdminApiResponse),
}

struct RouteMutationGuard<'a> {
    state: &'a AppState,
    lease: Option<crate::repo::task_admin_mutation_receipts::TaskAdminMutationLease>,
}

impl RouteMutationGuard<'_> {
    fn complete(mut self, response: TaskAdminApiResponse) -> TaskAdminApiResponse {
        let Some(lease) = self.lease.take() else {
            return response;
        };
        let data = response.1 .0.data.as_ref();
        if !response.0.is_success() || !response.1 .0.ok || data.is_none() {
            let _ = crate::repo::task_admin_mutation_receipts::release_task_admin_mutation(
                self.state, &lease,
            );
            return response;
        }
        if let Err(error) = crate::repo::task_admin_mutation_receipts::complete_task_admin_mutation(
            self.state,
            &lease,
            data.expect("checked mutation response data"),
        ) {
            error!(error = %error, "task_admin_mutation_receipt_finalize_failed");
            return super::api_err::<Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_mutation_receipt_finalize_failed",
            );
        }
        response
    }
}

impl Drop for RouteMutationGuard<'_> {
    fn drop(&mut self) {
        let Some(lease) = self.lease.take() else {
            return;
        };
        if let Err(error) = crate::repo::task_admin_mutation_receipts::release_task_admin_mutation(
            self.state, &lease,
        ) {
            error!(error = %error, "task_admin_mutation_receipt_release_failed");
        }
    }
}

fn begin_route_mutation<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    idempotency_key: &str,
    action: &str,
    target_id: &str,
    payload: &Value,
) -> Result<RouteMutationStart<'a>, TaskAdminApiResponse> {
    let actor_key = crate::auth_key_from_headers(headers)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| super::api_err::<Value>(StatusCode::UNAUTHORIZED, "auth_key_required"))?;
    match crate::repo::task_admin_mutation_receipts::claim_task_admin_mutation(
        state,
        actor_key,
        idempotency_key,
        action,
        target_id,
        payload,
    ) {
        Ok(crate::repo::task_admin_mutation_receipts::TaskAdminMutationClaim::Acquired(lease)) => {
            Ok(RouteMutationStart::Guard(RouteMutationGuard {
                state,
                lease: Some(lease),
            }))
        }
        Ok(crate::repo::task_admin_mutation_receipts::TaskAdminMutationClaim::Replay(data)) => {
            Ok(RouteMutationStart::Replay(super::api_ok(data)))
        }
        Ok(crate::repo::task_admin_mutation_receipts::TaskAdminMutationClaim::InProgress) => Err(
            super::api_err::<Value>(StatusCode::CONFLICT, "task_mutation_in_progress"),
        ),
        Ok(crate::repo::task_admin_mutation_receipts::TaskAdminMutationClaim::OutcomeUnknown) => {
            Err(super::api_err::<Value>(
                StatusCode::CONFLICT,
                "task_mutation_outcome_unconfirmed",
            ))
        }
        Ok(crate::repo::task_admin_mutation_receipts::TaskAdminMutationClaim::Conflict) => Err(
            super::api_err::<Value>(StatusCode::CONFLICT, "idempotency_key_payload_conflict"),
        ),
        Err(error) if error.to_string() == "task_mutation_idempotency_key_invalid" => Err(
            super::api_err::<Value>(StatusCode::BAD_REQUEST, "idempotency_key_invalid"),
        ),
        Err(error) => {
            error!(error = %error, "task_admin_mutation_receipt_claim_failed");
            Err(super::api_err::<Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_mutation_receipt_claim_failed",
            ))
        }
    }
}

pub(super) async fn cancel_current_conversation_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut request): Json<CancelCurrentConversationTaskRequest>,
) -> TaskAdminApiResponse {
    let identity = match crate::require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    if !request.validate() {
        return super::api_err(
            StatusCode::BAD_REQUEST,
            "conversation_control_request_invalid",
        );
    }
    let Some(agent_id) = state.normalize_known_agent_id(Some(&request.scope.agent_id)) else {
        return super::api_err(StatusCode::BAD_REQUEST, "conversation_input_agent_unknown");
    };
    request.scope.agent_id = agent_id;
    if crate::http::conversation_inputs::parse_channel(&request.scope.channel).is_none() {
        return super::api_err(
            StatusCode::BAD_REQUEST,
            "conversation_input_channel_unknown",
        );
    }
    let owned_scope = OwnedConversationInputScope {
        owner_principal_id: identity.principal_id,
        conversation: request.scope.clone(),
    };
    let scope_bytes = match serde_json::to_vec(&request.scope) {
        Ok(bytes) => bytes,
        Err(_) => {
            return super::api_err(
                StatusCode::BAD_REQUEST,
                "conversation_control_request_invalid",
            )
        }
    };
    let mutation_target = format!("conversation:{:x}", Sha256::digest(scope_bytes));
    let mutation_payload = json!({
        "schema_version": CONVERSATION_CONTROL_SCHEMA_VERSION,
        "scope": request.scope,
        "expected_task_id": request.expected_task_id,
    });
    let mutation = match begin_route_mutation(
        &state,
        &headers,
        &request.client_request_id,
        "cancel_current_conversation_task",
        &mutation_target,
        &mutation_payload,
    ) {
        Ok(RouteMutationStart::Guard(guard)) => guard,
        Ok(RouteMutationStart::Replay(response)) | Err(response) => return response,
    };
    let selected_task_id = if let Some(explicit_task_id) = request.expected_task_id {
        // An explicit machine task reference may target another conversation
        // owned by the same authenticated principal. The authorization check
        // below remains authoritative; an omitted reference is always scoped
        // to the current conversation focus.
        explicit_task_id
    } else {
        let active_task_id = match crate::repo::conversation_inputs::active_conversation_task(
            &state.core.db,
            &owned_scope,
        ) {
            Ok(task_id) => task_id,
            Err(error) => {
                error!(error = %error, "conversation_current_task_lookup_failed");
                return super::api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "conversation_current_task_lookup_failed",
                );
            }
        };
        let Some(active_task_id) = active_task_id else {
            return mutation.complete(super::api_ok(json!({
                "schema_version": CONVERSATION_CONTROL_SCHEMA_VERSION,
                "status": CancelCurrentConversationTaskStatus::NoActiveTask,
                "task_id": null,
                "canceled": 0,
            })));
        };
        active_task_id
    };
    let task_id = selected_task_id.to_string();
    if let Err(response) = authorized_task_admin_target_by_id(&state, &headers, &task_id) {
        return response;
    }
    match crate::cancel_task_by_id(&state, &task_id) {
        Ok(canceled) if canceled > 0 => mutation.complete(super::api_ok(json!({
            "schema_version": CONVERSATION_CONTROL_SCHEMA_VERSION,
            "status": CancelCurrentConversationTaskStatus::CancelRequested,
            "task_id": selected_task_id,
            "canceled": u64::try_from(canceled).unwrap_or_default(),
        }))),
        Ok(_) => super::api_err(StatusCode::CONFLICT, "task_not_active"),
        Err(error) => {
            error!(error = %error, "conversation_current_task_cancel_failed");
            super::api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "conversation_current_task_cancel_failed",
            )
        }
    }
}

pub(super) async fn list_active_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ActiveTasksRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let limit = req.limit.unwrap_or(100).clamp(1, 100);
    let offset = req.offset.unwrap_or(0).min(100_000);
    if req.scope == ActiveTasksScope::CurrentSession {
        return session_scope::list(
            &state,
            &headers,
            req.exclude_task_id.as_deref(),
            limit,
            offset,
        );
    }
    let provided_key = crate::auth_key_from_headers(&headers)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let tasks = if provided_key.is_some() {
        let (identity, _) = match require_task_admin_identity(&state, &headers) {
            Ok(identity) => identity,
            Err(response) => return response,
        };
        if identity.role == "admin" {
            crate::list_all_active_tasks_page_internal(
                &state,
                req.exclude_task_id.as_deref(),
                limit,
                offset,
            )
        } else {
            crate::list_active_tasks_for_user_page_internal(
                &state,
                identity.user_id,
                req.exclude_task_id.as_deref(),
                limit,
                offset,
            )
        }
    } else {
        let effective_user_id = match authorize_task_admin_request(&state, &headers, req.user_id) {
            Ok(user_id) => user_id,
            Err(resp) => return resp,
        };
        crate::list_active_tasks_page_internal(
            &state,
            effective_user_id,
            req.chat_id,
            req.exclude_task_id.as_deref(),
            limit,
            offset,
        )
    };
    match tasks {
        Ok(page) => super::api_ok(json!({
            "count": page.tasks.len(),
            "total": page.total,
            "limit": page.limit,
            "offset": page.offset,
            "has_more": page.has_more,
            "tasks": page.tasks,
        })),
        Err(err) => {
            error!("List active tasks failed: {}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "List active tasks failed",
            )
        }
    }
}

pub(super) async fn list_task_history(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TaskHistoryRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let limit = req.limit.unwrap_or(20).clamp(1, 50);
    let offset = req.offset.unwrap_or(0).min(100_000);
    let provided_key = crate::auth_key_from_headers(&headers)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let history = if provided_key.is_some() {
        let (identity, _) = match require_task_admin_identity(&state, &headers) {
            Ok(identity) => identity,
            Err(response) => return response,
        };
        if identity.role == "admin" {
            crate::list_all_task_history_internal(&state, limit, offset)
        } else {
            crate::list_task_history_for_user_internal(&state, identity.user_id, limit, offset)
        }
    } else {
        let effective_user_id = match authorize_task_admin_request(&state, &headers, req.user_id) {
            Ok(user_id) => user_id,
            Err(response) => return response,
        };
        crate::list_task_history_internal(&state, effective_user_id, req.chat_id, limit, offset)
    };
    match history {
        Ok((tasks, total)) => super::api_ok(json!({
            "count": tasks.len(),
            "total": total,
            "limit": limit,
            "offset": offset,
            "has_more": offset.saturating_add(tasks.len()) < total,
            "tasks": tasks,
        })),
        Err(error) => {
            error!("List task history failed: {}", error);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "List task history failed",
            )
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TriggerAutomationRunRequest {
    job_id: String,
    request_id: uuid::Uuid,
    #[serde(default)]
    preview: bool,
}

pub(super) async fn list_automation_plans(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> TaskAdminApiResponse {
    match tokio::task::spawn_blocking(move || {
        let identity = match crate::require_auth_identity_for_api::<Value>(&state, &headers) {
            Ok(identity) => identity,
            Err(response) => return response,
        };
        let plans = (|| -> anyhow::Result<Vec<Value>> {
            let db = state.core.db.get()?;
            let mut query = db.prepare(
                "SELECT job_id, schedule_type, time_of_day, enabled, every_minutes, last_run_at,
                        CASE WHEN json_valid(task_payload_json) THEN
                            substr(COALESCE(json_extract(task_payload_json, '$.text'),
                                            json_extract(task_payload_json, '$.skill_name'),
                                            json_extract(task_payload_json, '$.skill')), 1, 96)
                        END
                 FROM scheduled_jobs
                 WHERE principal_id=?1 OR (principal_id IS NULL AND user_key=?2)
                 ORDER BY id DESC LIMIT 100",
            )?;
            let rows = query.query_map(
                rusqlite::params![identity.principal_id, identity.user_key],
                |row| {
                    Ok(json!({
                        "job_id": row.get::<_, String>(0)?,
                        "schedule_type": row.get::<_, String>(1)?,
                        "time_of_day": row.get::<_, Option<String>>(2)?,
                        "enabled": row.get::<_, i64>(3)? != 0,
                        "every_minutes": row.get::<_, Option<i64>>(4)?,
                        "last_run_at": row.get::<_, Option<String>>(5)?,
                        "summary": row.get::<_, Option<String>>(6)?,
                    }))
                },
            )?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })();
        match plans {
            Ok(plans) => super::api_ok(json!({"plans": plans})),
            Err(error) => {
                error!(%error, "automation_plans_query_failed");
                super::api_err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "automation_plans_unavailable",
                )
            }
        }
    })
    .await
    {
        Ok(result) => result,
        Err(_) => super::api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "automation_plans_unavailable",
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateSkillAutomationPlanRequest {
    request_id: uuid::Uuid,
    every_minutes: u32,
    skill_name: String,
    args: Value,
}

pub(super) async fn create_skill_automation_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateSkillAutomationPlanRequest>,
) -> TaskAdminApiResponse {
    match tokio::task::spawn_blocking(move || {
        let identity = match crate::require_auth_identity_for_api::<Value>(&state, &headers) {
            Ok(identity) => identity,
            Err(response) => return response,
        };
        if !(1..=1440).contains(&req.every_minutes) {
            return super::api_err(StatusCode::BAD_REQUEST, "schedule_interval_invalid");
        }
        let payload = match crate::schedule_service::validate_schedule_run_skill(
            &state,
            &json!({"skill_name":req.skill_name,"args":req.args}),
        ) {
            Ok(payload) => payload.to_string(),
            Err(_) => return super::api_err(StatusCode::BAD_REQUEST, "scheduled_skill_contract_invalid"),
        };
        let result = (|| -> anyhow::Result<(String, bool, bool)> {
            let key = serde_json::to_vec(&(&identity.principal_id, req.request_id))?;
            let job_id = format!("job_ui_{:x}", Sha256::digest(key));
            let now = crate::now_ts_u64();
            let next = now.saturating_add(u64::from(req.every_minutes).saturating_mul(60));
            let db = state.core.db.get()?;
            let inserted = db.execute(
                "INSERT INTO scheduled_jobs (
                    job_id,user_id,chat_id,channel,user_key,principal_id,schedule_type,every_minutes,
                    timezone,task_kind,task_payload_json,enabled,notify_on_success,notify_on_failure,
                    next_run_at,isolation_profile,permission_policy_json,thread_resume_enabled,created_at,updated_at
                 ) VALUES (?1,?2,?3,'ui',?4,?5,'interval',?6,'UTC','run_skill',?7,1,0,0,?8,
                           'local_current_workspace','{}',0,?9,?9)
                 ON CONFLICT(job_id) DO NOTHING",
                rusqlite::params![job_id, identity.user_id, identity.chat_id, identity.user_key,
                    identity.principal_id, req.every_minutes, payload, next.to_string(), now.to_string()],
            )?;
            let same = inserted == 1 || db.query_row(
                "SELECT EXISTS(SELECT 1 FROM scheduled_jobs WHERE job_id=?1 AND principal_id=?2
                               AND every_minutes=?3 AND task_payload_json=?4)",
                rusqlite::params![job_id,identity.principal_id,req.every_minutes,payload],
                |row| row.get::<_, bool>(0),
            )?;
            Ok((job_id, inserted == 0, same))
        })();
        match result {
            Ok((job_id, replayed, true)) => super::api_ok(json!({"job_id":job_id,"replayed":replayed})),
            Ok((_, _, false)) => super::api_err(StatusCode::CONFLICT, "schedule_request_changed"),
            Err(error) => {
                error!(%error, "automation_plan_create_failed");
                super::api_err(StatusCode::INTERNAL_SERVER_ERROR, "automation_plan_create_failed")
            }
        }
    })
    .await
    {
        Ok(result) => result,
        Err(_) => super::api_err(StatusCode::INTERNAL_SERVER_ERROR, "automation_plan_create_failed"),
    }
}

pub(super) async fn trigger_automation_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<TriggerAutomationRunRequest>,
) -> TaskAdminApiResponse {
    use crate::worker::runtime_support::{trigger_scheduled_run, ManualScheduledRun};
    let identity = match crate::require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    match tokio::task::spawn_blocking(move || {
        trigger_scheduled_run(&state, &identity, &req.job_id, req.request_id, req.preview)
    })
    .await
    {
        Ok(Ok(ManualScheduledRun::Queued {
            task_id,
            run_id,
            replayed,
        })) => super::api_ok(json!({"task_id":task_id,"run_id":run_id,"replayed":replayed})),
        Ok(Ok(ManualScheduledRun::NotFound)) => {
            super::api_err(StatusCode::NOT_FOUND, "scheduled_job_not_found")
        }
        Ok(Ok(ManualScheduledRun::Active)) => {
            super::api_err(StatusCode::CONFLICT, "scheduled_job_already_active")
        }
        Ok(Err(error)) if error.is::<crate::repo::task_admission::TaskQueueFull>() => {
            super::api_err(StatusCode::TOO_MANY_REQUESTS, "task_queue_full")
        }
        Ok(Err(error)) => {
            error!(%error, "scheduled_run_trigger_failed");
            super::api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "scheduled_run_trigger_failed",
            )
        }
        Err(error) => {
            error!(%error, "scheduled_run_trigger_join_failed");
            super::api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "scheduled_run_trigger_failed",
            )
        }
    }
}

pub(super) async fn list_automation_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<AutomationRunsRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    use crate::scheduled_run_contract::ScheduleHistoryOwner;
    let identity;
    let owner = if crate::auth_key_from_headers(&headers).is_some() {
        identity = match crate::require_auth_identity_for_api::<Value>(&state, &headers) {
            Ok(identity) => identity,
            Err(response) => return response,
        };
        ScheduleHistoryOwner::Authenticated(&identity)
    } else {
        match authorize_task_admin_request(&state, &headers, req.user_id) {
            Ok(user_id) => ScheduleHistoryOwner::LocalUser(user_id),
            Err(response) => return response,
        }
    };
    let db = match state.core.db.get() {
        Ok(db) => db,
        Err(err) => {
            error!("automation_runs_db_pool_failed err={}", err);
            return super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation_runs_db_pool_failed",
            );
        }
    };
    match crate::scheduled_run_contract::list_scheduled_run_history(
        &db,
        owner,
        req.chat_id,
        req.job_id.as_deref(),
        req.limit.unwrap_or(20),
    ) {
        Ok(runs) => super::api_ok(json!({
            "count": runs.len(),
            "runs": runs,
        })),
        Err(err) => {
            error!("automation_runs_query_failed err={}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation_runs_query_failed",
            )
        }
    }
}

pub(super) async fn cancel_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CancelTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let target = match authorized_task_admin_target_by_id(&state, &headers, &req.task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let mutation = match begin_route_mutation(
        &state,
        &headers,
        &req.idempotency_key,
        "cancel",
        &target.task_id,
        &json!({}),
    ) {
        Ok(RouteMutationStart::Guard(guard)) => guard,
        Ok(RouteMutationStart::Replay(response)) | Err(response) => return response,
    };
    if matches!(target.status.as_str(), "canceled" | "cancelled") {
        return mutation.complete(super::api_ok(json!({
            "status": "task_already_cancelled",
            "canceled": 0,
            "already_terminal": true,
            "task_id": target.task_id,
            "user_id": target.user_id,
            "chat_id": target.chat_id,
            "channel": target.channel,
        })));
    }
    if !matches!(target.status.as_str(), "queued" | "running") {
        return super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_active");
    }
    let response = match crate::cancel_task_by_id(&state, &target.task_id) {
        Ok(count) if count > 0 => super::api_ok(json!({
            "status": "task_cancelled",
            "canceled": count,
            "task_id": target.task_id,
            "user_id": target.user_id,
            "chat_id": target.chat_id,
            "channel": target.channel,
        })),
        Ok(_) => super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_active"),
        Err(err) => {
            error!("Cancel task by id failed: {}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_cancel_failed",
            )
        }
    };
    mutation.complete(response)
}

pub(super) async fn resume_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<ResumeTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let target = match authorized_task_admin_target_by_id(&state, &headers, &req.task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let mutation_payload = json!({
        "checkpoint_id": req.checkpoint_id,
        "resume_reason": req.resume_reason,
        "user_message": req.user_message,
        "new_constraints": req.new_constraints,
        "approval_request_id": req.approval_request_id,
        "approval_decision": req.approval_decision,
    });
    let mutation = match begin_route_mutation(
        &state,
        &headers,
        &req.idempotency_key,
        "resume",
        &target.task_id,
        &mutation_payload,
    ) {
        Ok(RouteMutationStart::Guard(guard)) => guard,
        Ok(RouteMutationStart::Replay(response)) | Err(response) => return response,
    };
    let request_id = req
        .approval_request_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let approval_decision = req
        .approval_decision
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let has_pending_approval =
        match crate::repo::task_has_pending_approval_request(&state, &target.task_id) {
            Ok(value) => value,
            Err(err) => {
                error!("task_pending_approval_lookup_failed err={}", err);
                return super::api_err::<serde_json::Value>(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "approval_request_lookup_failed",
                );
            }
        };
    if has_pending_approval || request_id.is_some() || approval_decision.is_some() {
        let Some(decision_token) = approval_decision else {
            return super::api_err::<serde_json::Value>(
                StatusCode::CONFLICT,
                "approval_grant_explicit_decision_required",
            );
        };
        let Some(decision) = crate::approval_grant::ApprovalDecision::parse_token(decision_token)
        else {
            return super::api_err::<serde_json::Value>(
                StatusCode::BAD_REQUEST,
                "approval_decision_invalid",
            );
        };
        let Some(request_id) = request_id else {
            return super::api_err::<serde_json::Value>(
                StatusCode::CONFLICT,
                "approval_grant_explicit_decision_required",
            );
        };
        let actor_key = if decision == crate::approval_grant::ApprovalDecision::AlwaysForScope {
            match require_task_admin_identity(&state, &headers) {
                Ok((_, key)) => Some(key),
                Err(resp) => return resp,
            }
        } else {
            None
        };
        let response = match crate::repo::decide_task_approval_request_for_actor(
            &state,
            &target.task_id,
            request_id,
            decision,
            actor_key.as_deref(),
        ) {
            Ok(Some(update)) => {
                crate::task_event_transport::publish_task_status_projection(
                    &state,
                    &update.task_id,
                );
                super::api_ok(json!({
                    "status": if update.decision == crate::approval_grant::ApprovalDecision::AlwaysForScope {
                        "approval_scope_grant_created"
                    } else if update.decision.grants_execution() {
                        "approval_grant_approved"
                    } else {
                        "approval_request_denied"
                    },
                    "task_id": update.task_id,
                    "approval_request_id": update.request_id,
                    "approval_decision": update.decision.as_token(),
                    "expires_at": update.expires_at,
                    "scope_grant": update.scope_grant,
                    "task_lifecycle": {
                        "state": if update.decision.grants_execution() {
                            "waiting"
                        } else {
                            "failed"
                        },
                        "reason_code": if update.decision == crate::approval_grant::ApprovalDecision::AlwaysForScope {
                            "approval_scope_grant_created"
                        } else if update.decision.grants_execution() {
                            "approval_grant_approved"
                        } else {
                            "approval_request_denied"
                        },
                    },
                }))
            }
            Ok(None) => super::api_err::<serde_json::Value>(
                StatusCode::CONFLICT,
                "approval_grant_not_approvable",
            ),
            Err(err) => {
                error!("task_approval_grant_failed err={}", err);
                super::api_err::<serde_json::Value>(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "approval_grant_update_failed",
                )
            }
        };
        return mutation.complete(response);
    }
    if target.status.as_str() != "running" {
        return super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_resumable");
    }
    let resume_input = crate::repo::TaskResumeControlInput {
        task_id: target.task_id.clone(),
        checkpoint_id: req.checkpoint_id,
        resume_trigger: crate::task_lifecycle::ResumeTrigger::UserFollowup,
        resume_reason: req.resume_reason,
        user_message: req.user_message,
        new_constraints: req.new_constraints,
    };
    let response = match crate::repo::resume_task_with_input(&state, resume_input) {
        Ok(Some(update)) => super::api_ok(json!({
            "status": "task_resume_requested",
            "task_id": update.task_id,
            "checkpoint_id": update.checkpoint_id,
            "task_lifecycle": update.lifecycle,
        })),
        Ok(None) => super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_resumable"),
        Err(err) => {
            error!("task_resume_by_id_failed err={}", err);
            if err.to_string() == "resume_user_message_too_large" {
                return super::api_err::<serde_json::Value>(
                    StatusCode::BAD_REQUEST,
                    "resume_user_message_too_large",
                );
            }
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_resume_failed",
            )
        }
    };
    mutation.complete(response)
}

pub(super) async fn list_approval_scope_grants(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let (_, actor_key) = match require_task_admin_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    match crate::repo::list_approval_scope_grants(&state, &actor_key) {
        Ok(grants) => super::api_ok(json!({
            "schema_version": 1,
            "count": grants.len(),
            "grants": grants,
        })),
        Err(err) => {
            error!("approval_scope_grant_list_failed err={}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "approval_scope_grant_list_failed",
            )
        }
    }
}

pub(super) async fn revoke_approval_scope_grant(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RevokeApprovalScopeGrantRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let (_, actor_key) = match require_task_admin_identity(&state, &headers) {
        Ok(identity) => identity,
        Err(resp) => return resp,
    };
    let grant_id = req.grant_id.trim();
    if grant_id.is_empty() {
        return super::api_err::<serde_json::Value>(
            StatusCode::BAD_REQUEST,
            "approval_scope_grant_id_required",
        );
    }
    match crate::repo::revoke_approval_scope_grant(&state, &actor_key, grant_id) {
        Ok(true) => super::api_ok(json!({
            "schema_version": 1,
            "status": "approval_scope_grant_revoked",
            "grant_id": grant_id,
        })),
        Ok(false) => super::api_err::<serde_json::Value>(
            StatusCode::NOT_FOUND,
            "approval_scope_grant_not_found",
        ),
        Err(err) => {
            error!("approval_scope_grant_revoke_failed err={}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "approval_scope_grant_revoke_failed",
            )
        }
    }
}

pub(super) async fn pause_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<PauseTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let target = match authorized_task_admin_target_by_id(&state, &headers, &req.task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let pause_seconds = req.pause_seconds;
    let resume_policy = if pause_seconds.is_some() {
        "scheduled"
    } else {
        "manual"
    };
    let mutation = match begin_route_mutation(
        &state,
        &headers,
        &req.idempotency_key,
        "pause",
        &target.task_id,
        &json!({
            "resume_policy": resume_policy,
            "pause_seconds": pause_seconds,
            "expected_control_seq": req.expected_control_seq,
        }),
    ) {
        Ok(RouteMutationStart::Guard(guard)) => guard,
        Ok(RouteMutationStart::Replay(response)) | Err(response) => return response,
    };
    if target.status.as_str() != "running" {
        return super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_pauseable");
    }
    let response = match crate::repo::pause_task_by_id_with_control(
        &state,
        &target.task_id,
        pause_seconds,
        req.expected_control_seq,
        Some(&req.idempotency_key),
    ) {
        Ok(Some(update)) => super::api_ok(json!({
            "status": "task_pause_requested",
            "task_id": update.task_id,
            "checkpoint_id": update.checkpoint_id,
            "control_seq": update.control_seq,
            "control_status": update.control_status,
            "resume_policy": resume_policy,
            "task_lifecycle": update.lifecycle,
        })),
        Ok(None) => super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_pauseable"),
        Err(err) => {
            error!("task_pause_by_id_failed err={}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "task_pause_failed",
            )
        }
    };
    mutation.complete(response)
}

pub(super) async fn steer_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SteerTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let target = match authorized_task_admin_target_by_id(&state, &headers, &req.task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let mutation = match begin_route_mutation(
        &state,
        &headers,
        &req.idempotency_key,
        "steer",
        &target.task_id,
        &json!({
            "user_message": req.user_message,
            "new_constraints": req.new_constraints,
            "expected_control_seq": req.expected_control_seq,
        }),
    ) {
        Ok(RouteMutationStart::Guard(guard)) => guard,
        Ok(RouteMutationStart::Replay(response)) | Err(response) => return response,
    };
    if target.status.as_str() != "running" {
        return super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_steerable");
    }
    let response = match crate::repo::steer_task_by_id(
        &state,
        &target.task_id,
        req.user_message.as_deref(),
        req.new_constraints.as_ref(),
        req.expected_control_seq,
        Some(&req.idempotency_key),
    ) {
        Ok(Some(directive)) => {
            let payload = json!({
                "schema_version": 1,
                "status": "task_steering_accepted",
                "task_id": directive.task_id,
                "control_seq": directive.control_seq,
                "control_id": directive.control_id,
                "control_status": directive.status,
                "payload_digest": directive.payload_digest,
            });
            let _ = crate::task_event_transport::publish_event(
                &state,
                &target.task_id,
                "task_control",
                payload.clone(),
            );
            super::api_ok(payload)
        }
        Ok(None) => super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "task_not_steerable"),
        Err(error) => {
            let code = error.to_string();
            let status = if code.contains("version_conflict") {
                StatusCode::CONFLICT
            } else if code.contains("too_large") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            super::api_err::<serde_json::Value>(status, code)
        }
    };
    mutation.complete(response)
}

pub(super) async fn retry_child_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<RetryChildTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let parent = match authorized_task_admin_target_by_id(&state, &headers, &req.parent_task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let child = match authorized_task_admin_target_by_id(&state, &headers, &req.child_task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    if parent.user_id != child.user_id || parent.chat_id != child.chat_id {
        return super::api_err::<serde_json::Value>(
            StatusCode::CONFLICT,
            "child_parent_actor_mismatch",
        );
    }
    match crate::repo::retry_child_task_with_revised_goal(
        &state,
        &parent.task_id,
        &child.task_id,
        &req.revised_goal,
    ) {
        Ok(Some(update)) => {
            crate::task_event_transport::publish_task_status_projection(
                &state,
                &update.child_task_id,
            );
            crate::task_event_transport::publish_task_status_projection(
                &state,
                &update.parent_task_id,
            );
            super::api_ok(json!({
                "status": "child_task_retry_queued",
                "parent_task_id": update.parent_task_id,
                "previous_child_task_id": update.previous_child_task_id,
                "child_task_id": update.child_task_id,
                "retry_index": update.retry_index,
                "task_lifecycle": update.lifecycle,
            }))
        }
        Ok(None) => {
            super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "child_task_not_retryable")
        }
        Err(error) => {
            let error_code = child_retry_error_code(&error);
            let status = if matches!(
                error_code,
                "parent_task_id_invalid"
                    | "child_task_id_invalid"
                    | "revised_goal_required"
                    | "revised_goal_too_large"
            ) {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::CONFLICT
            };
            error!(
                "child_task_retry_failed parent_task_id={} child_task_id={} error_code={}",
                parent.task_id, child.task_id, error_code
            );
            super::api_err::<serde_json::Value>(status, error_code)
        }
    }
}

pub(super) async fn stop_child_tasks_by_parent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<StopChildTasksByParentRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let parent = match authorized_task_admin_target_by_id(&state, &headers, &req.parent_task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    match crate::repo::cancel_child_tasks_for_parent(&state, &parent.task_id) {
        Ok(result) => super::api_ok(result),
        Err(error) => {
            error!(
                "child_stop_all_failed parent_task_id={} error={}",
                parent.task_id, error
            );
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "child_stop_all_failed",
            )
        }
    }
}

pub(super) async fn close_child_task_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CloseChildTaskByIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let parent = match authorized_task_admin_target_by_id(&state, &headers, &req.parent_task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let child = match authorized_task_admin_target_by_id(&state, &headers, &req.child_task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    if parent.user_id != child.user_id || parent.chat_id != child.chat_id {
        return super::api_err::<serde_json::Value>(
            StatusCode::CONFLICT,
            "child_parent_actor_mismatch",
        );
    }
    match crate::repo::close_child_task_thread(&state, &parent.task_id, &child.task_id) {
        Ok(Some(result)) => super::api_ok(result),
        Ok(None) => {
            super::api_err::<serde_json::Value>(StatusCode::CONFLICT, "child_thread_not_closeable")
        }
        Err(error) => {
            error!(
                "child_thread_close_failed parent_task_id={} child_task_id={} error={}",
                parent.task_id, child.task_id, error
            );
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "child_thread_close_failed",
            )
        }
    }
}

fn child_retry_error_code(error: &anyhow::Error) -> &'static str {
    match error.to_string().as_str() {
        "parent_task_id_invalid" => "parent_task_id_invalid",
        "child_task_id_invalid" => "child_task_id_invalid",
        "revised_goal_required" => "revised_goal_required",
        "revised_goal_too_large" => "revised_goal_too_large",
        "child_task_not_retryable" => "child_task_not_retryable",
        "task_not_subagent_child" => "task_not_subagent_child",
        "child_parent_mismatch" => "child_parent_mismatch",
        "parent_task_missing" => "parent_task_missing",
        "child_parent_actor_mismatch" => "child_parent_actor_mismatch",
        "parent_task_not_active" => "parent_task_not_active",
        "child_retry_limit_exceeded" => "child_retry_limit_exceeded",
        "child_retry_history_limit_exceeded" => "child_retry_history_limit_exceeded",
        "task_queue_full" => "task_queue_full",
        "parent_task_retry_update_conflict" => "parent_task_retry_update_conflict",
        _ => "child_task_retry_failed",
    }
}

pub(super) async fn goal_by_task_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<GoalByTaskIdRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    let target = match authorized_task_admin_target_by_id(&state, &headers, &req.task_id) {
        Ok(target) => target,
        Err(resp) => return resp,
    };
    let Some(operation) = crate::repo::TaskGoalControlOperation::parse(&req.operation) else {
        return super::api_err::<serde_json::Value>(
            StatusCode::BAD_REQUEST,
            "task_goal_operation_invalid",
        );
    };
    match crate::repo::update_task_goal_payload(&state, &target.task_id, operation, req.goal) {
        Ok(Some(update)) => {
            let goal = update
                .goal
                .as_ref()
                .map(task_admin_public_json)
                .unwrap_or(Value::Null);
            super::api_ok(json!({
                "status": "task_goal_control_updated",
                "task_id": update.task_id,
                "operation": update.operation,
                "goal": goal,
                "payload_json": task_admin_public_json(&update.payload_json),
            }))
        }
        Ok(None) => super::api_err::<serde_json::Value>(StatusCode::NOT_FOUND, "task_not_found"),
        Err(err) => {
            error!("task_goal_control_failed err={}", err);
            super::api_err::<serde_json::Value>(StatusCode::BAD_REQUEST, "task_goal_control_failed")
        }
    }
}

pub(super) async fn cancel_tasks(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CancelTasksRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    if req.scope == ActiveTasksScope::CurrentSession {
        return session_scope::cancel_all(&state, &headers, req.exclude_task_id.as_deref());
    }
    let effective_user_id = match authorize_task_admin_request(&state, &headers, req.user_id) {
        Ok(user_id) => user_id,
        Err(resp) => return resp,
    };

    let result = crate::cancel_tasks_for_user_chat(
        &state,
        effective_user_id,
        req.chat_id,
        req.exclude_task_id.as_deref(),
    );

    match result {
        Ok(count) => {
            info!(
                "cancel_tasks: user_id={} chat_id={} canceled={}",
                effective_user_id, req.chat_id, count
            );
            super::api_ok(json!({ "canceled": count }))
        }
        Err(err) => {
            error!("Cancel tasks failed: {}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Cancel tasks failed",
            )
        }
    }
}

pub(super) async fn cancel_one_task(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CancelOneTaskRequest>,
) -> (StatusCode, Json<ApiResponse<serde_json::Value>>) {
    if req.scope == ActiveTasksScope::CurrentSession {
        return session_scope::cancel_one(
            &state,
            &headers,
            req.exclude_task_id.as_deref(),
            req.index,
            req.expected_task_id.as_deref(),
        );
    }
    let effective_user_id = match authorize_task_admin_request(&state, &headers, req.user_id) {
        Ok(user_id) => user_id,
        Err(resp) => return resp,
    };
    if req.index == 0 {
        return super::api_err::<serde_json::Value>(
            StatusCode::BAD_REQUEST,
            crate::i18n_t_with_default(
                &state,
                "clawd.msg.cancel_one_index_invalid",
                "index must be >= 1",
            ),
        );
    }
    let page = match crate::list_active_tasks_page_internal(
        &state,
        effective_user_id,
        req.chat_id,
        req.exclude_task_id.as_deref(),
        1,
        req.index.saturating_sub(1),
    ) {
        Ok(page) => page,
        Err(err) => {
            error!("Cancel one task list failed: {}", err);
            return super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::i18n_t_with_default(
                    &state,
                    "clawd.msg.cancel_one_failed",
                    "Cancel one task failed",
                ),
            );
        }
    };
    let Some(target) = page.tasks.into_iter().next() else {
        return super::api_err::<serde_json::Value>(
            StatusCode::NOT_FOUND,
            crate::i18n_t_with_default_vars(
                &state,
                "clawd.msg.active_task_index_not_found",
                "Active task index {index} not found",
                &[("index", &req.index.to_string())],
            ),
        );
    };
    let result = crate::cancel_one_task_for_user_chat(
        &state,
        effective_user_id,
        req.chat_id,
        &target.task_id,
    );
    match result {
        Ok(count) if count > 0 => super::api_ok(json!({
            "canceled": count,
            "task": target,
        })),
        Ok(_) => super::api_err::<serde_json::Value>(
            StatusCode::NOT_FOUND,
            crate::i18n_t_with_default(
                &state,
                "clawd.msg.target_task_no_longer_active",
                "Target task is no longer active",
            ),
        ),
        Err(err) => {
            error!("Cancel one task failed: {}", err);
            super::api_err::<serde_json::Value>(
                StatusCode::INTERNAL_SERVER_ERROR,
                crate::i18n_t_with_default(
                    &state,
                    "clawd.msg.cancel_one_failed",
                    "Cancel one task failed",
                ),
            )
        }
    }
}

#[cfg(test)]
#[path = "task_admin_routes_tests.rs"]
mod tests;
