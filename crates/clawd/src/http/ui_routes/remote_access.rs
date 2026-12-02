fn remote_access_response(data: crate::remote_access::Status) -> axum::response::Response {
    Json(ApiResponse {
        ok: true,
        data: Some(data),
        error: None,
    })
    .into_response()
}

fn remote_access_error(status: StatusCode, code: &str) -> axum::response::Response {
    (
        status,
        Json(ApiResponse::<Value> {
            ok: false,
            data: None,
            error: Some(code.into()),
        }),
    )
        .into_response()
}

async fn remote_access_status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(error) = require_admin_ui_identity(&state, &headers) {
        return error.into_response();
    }
    match crate::remote_access::control() {
        Some(control) => remote_access_response(control.lock().await.status()),
        None => remote_access_error(StatusCode::SERVICE_UNAVAILABLE, "remote_access_unavailable"),
    }
}

async fn update_remote_access(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(settings): Json<crate::remote_access::Settings>,
) -> axum::response::Response {
    if let Err(error) = require_admin_ui_identity(&state, &headers) {
        return error.into_response();
    }
    let Some(control) = crate::remote_access::control() else {
        return remote_access_error(StatusCode::SERVICE_UNAVAILABLE, "remote_access_unavailable");
    };
    let mut remote = control.lock().await;
    match remote.update(settings).await {
        Ok(()) => remote_access_response(remote.status()),
        Err(code) => remote_access_error(StatusCode::BAD_REQUEST, code),
    }
}

async fn create_remote_access_key(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> axum::response::Response {
    if let Err(error) = require_admin_ui_identity(&state, &headers) {
        return error.into_response();
    }
    let Some(control) = crate::remote_access::control() else {
        return remote_access_error(StatusCode::SERVICE_UNAVAILABLE, "remote_access_unavailable");
    };
    let remote = control.lock().await;
    match remote.make_key().await {
        Ok(()) => remote_access_response(remote.status()),
        Err(_) => remote_access_error(StatusCode::CONFLICT, "remote_access_key_generation_failed"),
    }
}
