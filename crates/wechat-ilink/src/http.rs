//! Minimal ilink JSON POST (Authorization + optional SKRouteTag + X-WECHAT-UIN).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use reqwest::Client;
use serde::Serialize;
use serde_json::Value;
use tracing::warn;

use claw_core::channel_provider_error::{
    ChannelProviderError, ChannelProviderFailureClass, ChannelProviderTransportKind,
};

#[cfg(not(test))]
const SENDMESSAGE_RETRY_DELAYS_MS: [u64; 2] = [1_000, 2_000];
#[cfg(test)]
const SENDMESSAGE_RETRY_DELAYS_MS: [u64; 2] = [1, 2];

/// Per-request routing / UIN headers (from channel config).
#[derive(Clone, Copy)]
pub struct IlinkAuth<'a> {
    pub sk_route_tag: &'a str,
    pub wechat_uin_base64: &'a str,
}

fn current_ts_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|v| v.as_millis() as u64)
        .unwrap_or(0)
}

pub fn build_wechat_uin_header(explicit_trimmed: &str) -> String {
    if !explicit_trimmed.trim().is_empty() {
        return explicit_trimmed.trim().to_string();
    }
    let value = (current_ts_ms() % (u32::MAX as u64)) as u32;
    BASE64_STANDARD.encode(value.to_string())
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BaseInfo {
    pub channel_version: String,
}

pub fn base_info(channel_version: &str) -> BaseInfo {
    BaseInfo {
        channel_version: channel_version.to_string(),
    }
}

pub async fn post_ilink_json<T: Serialize>(
    client: &Client,
    ilink_base_url: &str,
    token: &str,
    auth: IlinkAuth<'_>,
    endpoint: &str,
    body: &T,
    timeout_ms: u64,
) -> Result<Value, String> {
    let operation = endpoint.rsplit('/').next().unwrap_or("request");
    let mut retry_index = 0;
    loop {
        let result = post_ilink_json_once(
            client,
            ilink_base_url,
            token,
            auth,
            endpoint,
            body,
            timeout_ms,
        )
        .await;
        let Err(error) = &result else {
            return result;
        };
        if operation != "sendmessage"
            || !is_explicit_unaccepted_sendmessage(error)
            || retry_index >= SENDMESSAGE_RETRY_DELAYS_MS.len()
        {
            return result;
        }
        let delay_ms = SENDMESSAGE_RETRY_DELAYS_MS[retry_index];
        retry_index += 1;
        warn!(
            event = "wechat_sendmessage_retry",
            attempt = retry_index + 1,
            delay_ms,
            provider_error_code = "-2",
            "retrying an explicitly unaccepted WeChat message part"
        );
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
}

async fn post_ilink_json_once<T: Serialize>(
    client: &Client,
    ilink_base_url: &str,
    token: &str,
    auth: IlinkAuth<'_>,
    endpoint: &str,
    body: &T,
    timeout_ms: u64,
) -> Result<Value, String> {
    let url = format!(
        "{}/{}",
        ilink_base_url.trim_end_matches('/'),
        endpoint.trim_start_matches('/')
    );
    let uin = build_wechat_uin_header(auth.wechat_uin_base64);
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("AuthorizationType", "ilink_bot_token")
        .header("Authorization", format!("Bearer {token}"))
        .header("X-WECHAT-UIN", uin)
        .json(body)
        .timeout(Duration::from_millis(timeout_ms.max(1_000)));
    let t = auth.sk_route_tag.trim();
    if !t.is_empty() {
        req = req.header("SKRouteTag", t);
    }
    let response = req.send().await.map_err(|error| {
        let kind = if error.is_timeout() {
            ChannelProviderTransportKind::Timeout
        } else if error.is_connect() {
            ChannelProviderTransportKind::Connect
        } else {
            ChannelProviderTransportKind::Request
        };
        ChannelProviderError::from_transport(
            "wechat_ilink",
            endpoint.rsplit('/').next().unwrap_or("request"),
            kind,
            &error.to_string(),
        )
        .to_string()
    })?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        let operation = endpoint.rsplit('/').next().unwrap_or("request");
        return Err(
            claw_core::channel_provider_error::ChannelProviderError::from_http_response(
                "wechat_ilink",
                operation,
                status.as_u16(),
                &body,
            )
            .to_string(),
        );
    }
    let value: Value = serde_json::from_str(&body).map_err(|error| {
        ChannelProviderError::invalid_response(
            "wechat_ilink",
            endpoint.rsplit('/').next().unwrap_or("request"),
            &error.to_string(),
        )
        .to_string()
    })?;
    if let Some(error) =
        decode_ilink_provider_failure(endpoint.rsplit('/').next().unwrap_or("request"), &value)
    {
        return Err(error.to_string());
    }
    Ok(value)
}

fn is_explicit_unaccepted_sendmessage(error: &str) -> bool {
    ChannelProviderError::decode(error).is_some_and(|error| {
        error.operation == "sendmessage"
            && error.failure_class == ChannelProviderFailureClass::NotAccepted
            && error.provider_error_code.as_deref() == Some("-2")
    })
}

pub fn decode_ilink_provider_failure(
    operation: &str,
    value: &Value,
) -> Option<ChannelProviderError> {
    let code = if operation == "sendmessage" {
        // Empty success objects are valid. A present but unreadable status
        // or contradictory failures are not an acknowledgement or a safe retry.
        let invalid = || {
            ChannelProviderError::invalid_response(
                "wechat_ilink",
                operation,
                "ambiguous_send_status",
            )
        };
        let Some(object) = value.as_object() else {
            return Some(invalid());
        };
        let mut failure = None;
        for field in ["errcode", "ret"] {
            let Some(status) = object.get(field) else {
                continue;
            };
            let Some(code) = status
                .as_i64()
                .or_else(|| status.as_str()?.trim().parse::<i64>().ok())
            else {
                return Some(invalid());
            };
            if code != 0 {
                if failure.is_some_and(|previous| previous != code) {
                    return Some(invalid());
                }
                failure = Some(code);
            }
        }
        failure?
    } else {
        ["errcode", "ret"]
            .into_iter()
            .filter_map(|name| value.get(name)?.as_i64())
            .find(|code| *code != 0)?
    };
    let failure_class = if code == -14 {
        ChannelProviderFailureClass::Authentication
    } else if operation == "sendmessage" && code == -2 {
        // Only this explicit rejection is retried here with an identical part id.
        // After the local budget is spent the outer outbox must not replay it.
        ChannelProviderFailureClass::NotAccepted
    } else {
        ChannelProviderFailureClass::Unknown
    };
    let code_text = code.to_string();
    Some(ChannelProviderError::from_machine_failure(
        "wechat_ilink",
        operation,
        failure_class,
        Some(200),
        Some(&code_text),
        None,
        &format!("ilink_provider_code:{code_text}"),
    ))
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
