use axum::{
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use claw_core::types::ApiResponse;
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

use crate::repo::automation_workflow::{store, Definition, MAX_WORKFLOW_BYTES};
use crate::{api_err, require_auth_identity_for_api, AppState};

type WorkflowResponse = (StatusCode, Json<ApiResponse<Value>>);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    expected_revision: u32,
    definition: Definition,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestId {
    request_id: Uuid,
}

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/workflows", get(list).post(create))
        .route("/workflows/:id", put(update))
        .route("/workflows/:id/runs", get(runs).post(start))
        .route("/workflow-runs/:id/retry", post(retry))
        .layer(DefaultBodyLimit::max(MAX_WORKFLOW_BYTES + 4096))
}

async fn list(State(state): State<AppState>, headers: HeaderMap) -> WorkflowResponse {
    let identity = match require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    respond(store::list(&state, &identity.principal_id))
}

async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(save): Json<Save>,
) -> WorkflowResponse {
    save_definition(state, headers, None, save)
}

async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(save): Json<Save>,
) -> WorkflowResponse {
    save_definition(state, headers, Some(id), save)
}

fn save_definition(
    state: AppState,
    headers: HeaderMap,
    id: Option<Uuid>,
    save: Save,
) -> WorkflowResponse {
    let identity = match require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    respond(store::save(
        &state,
        &identity,
        id,
        save.expected_revision,
        save.definition,
    ))
}

async fn runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> WorkflowResponse {
    let identity = match require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    respond(store::runs(&state, &identity.principal_id, id))
}

async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<RequestId>,
) -> WorkflowResponse {
    let identity = match require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    respond(store::start(&state, &identity, id, request.request_id))
}

async fn retry(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<RequestId>,
) -> WorkflowResponse {
    let identity = match require_auth_identity_for_api::<Value>(&state, &headers) {
        Ok(identity) => identity,
        Err(response) => return response,
    };
    respond(store::retry(&state, &identity, id, request.request_id))
}

fn respond(result: anyhow::Result<Value>) -> WorkflowResponse {
    match result {
        Ok(data) => (
            StatusCode::OK,
            Json(ApiResponse {
                ok: true,
                data: Some(data),
                error: None,
            }),
        ),
        Err(error) => {
            let token = error.to_string();
            let status = match token.as_str() {
                "workflow_not_found" | "workflow_run_not_found" => StatusCode::NOT_FOUND,
                "workflow_definition_invalid"
                | "workflow_step_invalid"
                | "workflow_capability_unavailable"
                | "workflow_capability_unsupported" => StatusCode::BAD_REQUEST,
                "workflow_revision_conflict"
                | "workflow_already_running"
                | "workflow_retry_unavailable"
                | "workflow_definition_limit" => StatusCode::CONFLICT,
                "workflow_queue_full" => StatusCode::SERVICE_UNAVAILABLE,
                _ => {
                    tracing::warn!(%error,"workflow_store_unavailable");
                    return api_err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "workflow_store_unavailable",
                    );
                }
            };
            api_err(status, token)
        }
    }
}
