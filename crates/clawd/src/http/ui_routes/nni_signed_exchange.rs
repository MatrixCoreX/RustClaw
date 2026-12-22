#[derive(Debug, Clone)]
struct NniHeartbeatError {
    code: String,
    message: String,
    network: bool,
    poll_backoff: Option<Duration>,
}

impl NniHeartbeatError {
    fn network(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            network: true,
            poll_backoff: None,
        }
    }

    fn non_network(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            network: false,
            poll_backoff: None,
        }
    }
}

impl std::fmt::Display for NniHeartbeatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for NniHeartbeatError {}

// Never copy a remote response body into a local diagnostic or the heartbeat log.
// Retry hints affect work polling only. A signed exchange must never be replayed here.
fn nni_exchange_rejection(
    operation: &str,
    stage: &str,
    status: u16,
    body: Option<&ApiResponse<Value>>,
    retry_after: Option<u64>,
) -> NniHeartbeatError {
    let fallback = if body.is_some() {
        format!("{operation}_{stage}_failed")
    } else {
        format!("{operation}_{stage}_body_failed")
    };
    let code = body
        .map(|v| nni_remote_api_error_code(v, &fallback))
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 128
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        })
        .unwrap_or(fallback);
    let mut error = NniHeartbeatError::non_network(code, format!("stage={stage} status={status}"));
    if operation == "work"
        && (matches!(status, 429 | 503)
            || matches!(
                error.code.as_str(),
                "nni_work_poll_busy" | "nni_work_poll_capacity"
            ))
    {
        let hint = retry_after
            .into_iter()
            .chain(body.and_then(nni_remote_api_retry_after_seconds))
            .max()
            .unwrap_or_default();
        error.poll_backoff = Some(Duration::from_secs(
            hint.clamp(8, NNI_REMOTE_READ_RETRY_AFTER_MAX_SECONDS),
        ));
    }
    error
}

async fn nni_exchange_payload(
    response: reqwest::Response,
    operation: &str,
    stage: &str,
) -> Result<Value, NniHeartbeatError> {
    let status = response.status();
    let retry_after = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let body = response.json::<ApiResponse<Value>>().await.map_err(|_| {
        nni_exchange_rejection(operation, stage, status.as_u16(), None, retry_after)
    })?;
    if !status.is_success() || !body.ok {
        return Err(nni_exchange_rejection(
            operation,
            stage,
            status.as_u16(),
            Some(&body),
            retry_after,
        ));
    }
    body.data.ok_or_else(|| {
        let code = format!("{operation}_{stage}_missing_data");
        NniHeartbeatError::non_network(code.clone(), code)
    })
}

// Shared signed HTTP exchange; work requests use a distinct challenge domain.
async fn nni_signed_exchange(
    state: &AppState,
    node_url: &str,
    operation: &str,
    heartbeat_request: &NniRemoteHeartbeatRequest,
) -> Result<Value, NniHeartbeatError> {
    let request_endpoint = nni_remote_api_endpoint(node_url, &format!("{operation}/request"));
    let request_resp = state
        .core
        .public_http_client
        .post(&request_endpoint)
        .timeout(nni_remote_api_timeout())
        .json(&heartbeat_request)
        .send()
        .await
        .map_err(|err| {
            NniHeartbeatError::network(
                format!("{operation}_request_network_failed"),
                err.without_url().to_string(),
            )
        })?;
    let request_data = nni_exchange_payload(request_resp, operation, "request").await?;
    let task_id = request_data
        .get("task_id")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            NniHeartbeatError::non_network(
                format!("{operation}_task_id_missing"),
                format!("{operation}_task_id_missing"),
            )
        })?;
    let expected_task_id = task_id.clone();
    let challenge = request_data
        .get("challenge")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            NniHeartbeatError::non_network(
                format!("{operation}_challenge_missing"),
                format!("{operation}_challenge_missing"),
            )
        })?;
    if operation == "work" {
        nni_verify_work_poll_challenge(
            &challenge,
            &expected_task_id,
            request_data
                .get("work_challenge_nonce")
                .and_then(Value::as_str),
            heartbeat_request,
        )
        .map_err(|code| NniHeartbeatError::non_network(code, code))?;
    }

    let agent_session_signature = nni_session_signature(operation, heartbeat_request, &challenge)
        .map_err(|code| NniHeartbeatError::non_network(code, code))?;
    let sign_output = run_nni_signature_helper(state, &[String::from("sign_challenge"), challenge])
        .await
        .map_err(|err| {
            NniHeartbeatError::non_network(format!("{operation}_signature_helper_failed"), err)
        })?;
    if !sign_output.ok {
        return Err(NniHeartbeatError::non_network(
            format!("{operation}_signature_failed"),
            sign_output
                .error
                .or_else(|| {
                    (!sign_output.stderr_tail.is_empty()).then_some(sign_output.stderr_tail)
                })
                .unwrap_or_else(|| format!("{operation}_signature_failed")),
        ));
    }
    let signature = sign_output
        .payload
        .get("signature")
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| {
            NniHeartbeatError::non_network(
                format!("{operation}_signature_missing"),
                format!("{operation}_signature_missing"),
            )
        })?;

    let verify_endpoint = nni_remote_api_endpoint(node_url, &format!("{operation}/verify"));
    let verify_resp = state
        .core
        .public_http_client
        .post(&verify_endpoint)
        .timeout(nni_remote_api_timeout())
        .json(&NniRemoteHeartbeatVerifyRequest {
            task_id,
            signature,
            agent_session_signature,
        })
        .send()
        .await
        .map_err(|err| {
            NniHeartbeatError::network(
                format!("{operation}_verify_network_failed"),
                err.without_url().to_string(),
            )
        })?;
    let data = nni_exchange_payload(verify_resp, operation, "verify").await?;
    if data.get("task_id").and_then(Value::as_str) != Some(expected_task_id.as_str()) {
        return Err(NniHeartbeatError::non_network(
            format!("{operation}_verify_task_id_mismatch"),
            format!("{operation}_verify_task_id_mismatch"),
        ));
    }
    Ok(data)
}
