use super::*;

// This boundary accepts public listing fields and signed envelopes only.
// Never proxy a client-supplied URL, credentials or the UI session headers.
fn destination(operation: &str, data: &Value) -> Option<&'static str> {
    let fields = data.as_object()?;
    let owner_valid = || {
        data.get("owner")
            .and_then(Value::as_str)
            .is_some_and(|owner| normalize_nni_owner_public_key(owner).is_ok())
    };
    let hex = |v: &Value, len| {
        v.as_str()
            .is_some_and(|s| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    match operation {
        "list"
            if data["asset"] == "USD"
                && fields.iter().all(|(k, v)| match k.as_str() {
                    "asset" => true,
                    "owner" => owner_valid(),
                    "before" => v.as_u64().is_some_and(|n| n > 0),
                    "fiat" => v == "CNY" || v == "USD",
                    "country" => v
                        .as_str()
                        .is_some_and(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase())),
                    "province" | "city" | "district" => {
                        v.as_str().is_some_and(|s| s.chars().count() <= 48)
                    }
                    _ => false,
                }) =>
        {
            Some("assets/c2c/list")
        }
        "detail" if fields.len() == 1 && hex(&data["id"], 32) => Some("assets/c2c/detail"),
        "sellable" if fields.len() == 1 && owner_valid() => Some("assets/c2c/sellable"),
        "publish" | "withdraw" if fields.len() == 2 && hex(&data["signature"], 128) => {
            let signed: Value = serde_json::from_str(data["payload"].as_str()?).ok()?;
            let publish = operation == "publish";
            let basic = ["action", "v", "network", "cluster", "owner", "id", "at"];
            let terms = [
                "expires", "side", "asset", "fiat", "country", "province", "city", "district",
                "quantity", "price", "method", "contact",
            ];
            if signed["action"] != format!("nni_c2c_{operation}")
                || !hex(&signed["id"], 32)
                || !signed.as_object()?.iter().all(|(key, value)| {
                    (value.is_string() || value.is_u64())
                        && (basic.contains(&key.as_str())
                            || (publish && terms.contains(&key.as_str())))
                })
            {
                return None;
            }
            if publish && signed["asset"] == "USD" {
                Some("assets/c2c/publish")
            } else if !publish {
                Some("assets/c2c/withdraw")
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    operation: String,
    data: Value,
}

pub(super) async fn request(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<Request>,
) -> (StatusCode, Json<ApiResponse<Value>>) {
    if let Err((status, Json(resp))) = require_ui_admin(&state, &headers) {
        return (
            status,
            Json(ApiResponse {
                ok: false,
                data: None,
                error: resp.error,
            }),
        );
    }
    let Some(route) = destination(&request.operation, &request.data) else {
        return nni_join_error(StatusCode::BAD_REQUEST, "nni_c2c_invalid", Value::Null);
    };
    let Ok(config) = read_nni_config(&state) else {
        return nni_join_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "nni_config_read_failed",
            Value::Null,
        );
    };
    let write = matches!(request.operation.as_str(), "publish" | "withdraw");
    for node in nni_asset_service_remote_nodes(&config)
        .into_iter()
        .take(if write { 1 } else { 2 })
    {
        let Ok(mut response) = state
            .core
            .public_http_client
            .post(nni_remote_api_endpoint(node, route))
            .timeout(Duration::from_secs(12))
            .json(&request.data)
            .send()
            .await
        else {
            continue;
        };
        let status = response.status();
        let mut bytes = Vec::new();
        while let Ok(Some(chunk)) = response.chunk().await {
            if bytes.len() + chunk.len() > 65536 {
                return nni_join_error(
                    StatusCode::BAD_GATEWAY,
                    "nni_c2c_response_invalid",
                    Value::Null,
                );
            }
            bytes.extend_from_slice(&chunk);
        }
        let Ok(body) = serde_json::from_slice::<ApiResponse<Value>>(&bytes) else {
            continue;
        };
        if status.is_success() && body.ok && body.data.is_some() {
            return (StatusCode::OK, Json(body));
        }
        if status.is_client_error() {
            let code = body
                .error
                .as_deref()
                .filter(|s| {
                    s.starts_with("nni_c2c_")
                        && s.len() < 64
                        && s.bytes()
                            .all(|b| b.is_ascii_lowercase() || b == b'_' || b == b'2')
                })
                .unwrap_or("nni_c2c_invalid");
            return nni_join_error(StatusCode::BAD_REQUEST, code, Value::Null);
        }
    }
    nni_join_error(
        StatusCode::BAD_GATEWAY,
        "nni_c2c_node_unavailable",
        Value::Null,
    )
}

#[cfg(test)]
#[path = "nni_c2c_tests.rs"]
mod tests;
