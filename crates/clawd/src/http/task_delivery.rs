use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use claw_core::channel_delivery::{
    ChannelTaskDeliveryContent, ChannelTaskDeliveryRequest, ChannelTaskDeliveryResponse,
    ChannelTaskDeliveryStatus, CHANNEL_TASK_DELIVERY_RESPONSE_SCHEMA_VERSION,
};
use claw_core::channel_notice::{ChannelNotice, ChannelNoticeActionKind, ChannelNoticeNextAction};
use claw_core::task_delivery_artifacts::ResolvedTaskDeliveryArtifact;
use claw_core::{
    channel_ingress::{ChannelIngressEnvelope, ChannelReplyTargetKind},
    types::{ApiResponse, AuthIdentity, ChannelKind, TaskStatus},
};
use serde::Serialize;
use serde_json::Value;
use tracing::{error, warn};
#[cfg(test)]
use uuid::Uuid;

use crate::repo::TaskDeliveryRecord;
use crate::AppState;

mod scheduled;

pub(crate) async fn deliver_task_result(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(task_id): AxumPath<crate::task_read_id::TaskReadId>,
    Json(request): Json<ChannelTaskDeliveryRequest>,
) -> (StatusCode, Json<ApiResponse<ChannelTaskDeliveryResponse>>) {
    if request.validate().is_err() {
        return api_error(
            StatusCode::BAD_REQUEST,
            "channel_task_delivery_request_invalid",
        );
    }
    let record = match crate::repo::get_task_delivery_record(&state, &task_id.to_string()) {
        Ok(Some(record)) => record,
        Ok(None) => return api_error(StatusCode::NOT_FOUND, "task_not_found"),
        Err(error) => {
            error!(
                event = "channel_task_delivery_load_failed",
                task_id = %task_id,
                diagnostic = %error,
                "channel task delivery load failed"
            );
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "channel_task_delivery_load_failed",
            );
        }
    };
    let status = crate::parse_task_status(&record.status);
    if matches!(status, TaskStatus::Queued | TaskStatus::Running) {
        return api_error(StatusCode::CONFLICT, "task_not_terminal");
    }
    if record.task.channel == "ui" {
        return api_error(
            StatusCode::BAD_REQUEST,
            "task_channel_delivery_not_supported",
        );
    }
    let payload = match serde_json::from_str::<Value>(&record.task.payload_json) {
        Ok(payload) => payload,
        Err(error) => {
            warn!(
                event = "channel_task_delivery_payload_invalid",
                task_id = %task_id,
                diagnostic = %error,
                "channel task delivery payload invalid"
            );
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "channel_task_delivery_payload_invalid",
            );
        }
    };
    if !authorized_delivery_request(&state, &headers, &record, &payload) {
        return api_error(StatusCode::UNAUTHORIZED, "task_delivery_unauthorized");
    }
    match scheduled::registered_run(&state, &record.task.task_id) {
        Ok(Some(_)) => return api_error(StatusCode::CONFLICT, "channel_delivery_schedule_owned"),
        Ok(None) => {}
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "channel_delivery_schedule_lookup_failed",
            )
        }
    }
    if waiting_for_task_artifact_materialization(&record, &status) {
        return api_ok(pending_artifact_materialization_response());
    }
    let (text, notice, artifacts) =
        terminal_delivery_content(&state, &record, &payload, status.clone());
    let text = if matches!(status, TaskStatus::Succeeded) {
        project_terminal_delivery_content(&text, request.content)
    } else {
        text
    };
    if text.trim().is_empty() {
        return api_ok(ChannelTaskDeliveryResponse {
            schema_version: CHANNEL_TASK_DELIVERY_RESPONSE_SCHEMA_VERSION,
            status: ChannelTaskDeliveryStatus::NotRequired,
            accepted: true,
            delivered: true,
            receipt: None,
            error_code: None,
            message_key: None,
            retryable: false,
        });
    }
    let envelope = match crate::delivery_service::build_daemon_delivery_envelope(
        &state,
        &record.task,
        &payload,
        &text,
        request.source,
        request.content,
        notice,
    ) {
        Ok(envelope) => envelope,
        Err(error) => {
            warn!(
                event = "channel_task_delivery_envelope_failed",
                task_id = %task_id,
                diagnostic = %error,
                "channel task delivery envelope failed"
            );
            return api_error(
                StatusCode::BAD_REQUEST,
                "channel_task_delivery_envelope_invalid",
            );
        }
    };
    match crate::delivery_service::deliver_task_envelope_with_artifacts(
        &state,
        &record.task,
        &payload,
        &envelope,
        artifacts.as_deref(),
    )
    .await
    {
        Ok(result) => api_ok(result.into_task_response()),
        Err(error) => {
            error!(
                event = "channel_task_delivery_dispatch_failed",
                task_id = %task_id,
                diagnostic = %error,
                "channel task delivery dispatch failed"
            );
            api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "channel_task_delivery_dispatch_failed",
            )
        }
    }
}

pub(crate) async fn deliver_loaded_terminal_task(
    state: &AppState,
    record: &TaskDeliveryRecord,
    request: &ChannelTaskDeliveryRequest,
) -> anyhow::Result<ChannelTaskDeliveryResponse> {
    request
        .validate()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let status = crate::parse_task_status(&record.status);
    if matches!(status, TaskStatus::Queued | TaskStatus::Running) {
        anyhow::bail!("task_not_terminal");
    }
    if record.task.channel == "ui" {
        anyhow::bail!("task_channel_delivery_not_supported");
    }
    let payload = serde_json::from_str::<Value>(&record.task.payload_json)
        .map_err(|_| anyhow::anyhow!("channel_task_delivery_payload_invalid"))?;
    if let Some(run) = scheduled::registered_run(state, &record.task.task_id)? {
        return scheduled::deliver(state, record, &payload, run, status).await;
    }
    current_delivery_identity(state, record, &payload).map_err(|code| anyhow::anyhow!(code))?;
    if waiting_for_task_artifact_materialization(record, &status) {
        return Ok(pending_artifact_materialization_response());
    }
    let (text, notice, artifacts) =
        terminal_delivery_content(state, record, &payload, status.clone());
    let text = if matches!(status, TaskStatus::Succeeded) {
        project_terminal_delivery_content(&text, request.content)
    } else {
        text
    };
    if text.trim().is_empty() {
        return Ok(ChannelTaskDeliveryResponse {
            schema_version: CHANNEL_TASK_DELIVERY_RESPONSE_SCHEMA_VERSION,
            status: ChannelTaskDeliveryStatus::NotRequired,
            accepted: true,
            delivered: true,
            receipt: None,
            error_code: None,
            message_key: None,
            retryable: false,
        });
    }
    let envelope = crate::delivery_service::build_daemon_delivery_envelope(
        state,
        &record.task,
        &payload,
        &text,
        request.source,
        request.content,
        notice,
    )
    .map_err(|_| anyhow::anyhow!("channel_task_delivery_envelope_invalid"))?;
    crate::delivery_service::deliver_task_envelope_with_artifacts(
        state,
        &record.task,
        &payload,
        &envelope,
        artifacts.as_deref(),
    )
    .await
    .map(crate::delivery_service::ChannelDeliveryServiceResult::into_task_response)
}

// The dashboard and task detail must agree. Receipt state alone does not
// establish the caller's current right to reconcile the original delivery.
// Submission independently reloads and authorizes the record and snapshot.
pub(super) fn may_offer_reconciliation(
    state: &AppState,
    headers: &HeaderMap,
    task_id: &str,
) -> bool {
    let Ok(Some(record)) = crate::repo::get_task_delivery_scope(state, task_id) else {
        return false;
    };
    if record.task.channel == "ui"
        || !matches!(
            crate::parse_task_status(&record.status),
            TaskStatus::Succeeded | TaskStatus::Failed | TaskStatus::Canceled | TaskStatus::Timeout
        )
    {
        return false;
    }
    serde_json::from_str(&record.task.payload_json)
        .ok()
        .is_some_and(|payload| authorized_delivery_request(state, headers, &record, &payload))
}

pub(super) fn authorized_delivery_request(
    state: &AppState,
    headers: &HeaderMap,
    record: &TaskDeliveryRecord,
    payload: &Value,
) -> bool {
    let provided = crate::auth_key_from_headers(headers)
        .map(crate::normalize_user_key)
        .filter(|value| !value.is_empty());
    let Some(provided) = provided else {
        return false;
    };
    let Ok(Some(provided_identity)) = crate::resolve_auth_identity_by_key(state, &provided) else {
        return false;
    };
    current_delivery_identity(state, record, payload).is_ok_and(|bound_identity| {
        provided_identity.principal_id == bound_identity.principal_id
            && provided_identity.user_key == bound_identity.user_key
    })
}

pub(crate) fn current_delivery_identity(
    state: &AppState,
    record: &TaskDeliveryRecord,
    payload: &Value,
) -> Result<AuthIdentity, &'static str> {
    let owner_principal_id = record
        .owner_principal_id
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or("channel_delivery_owner_missing")?;
    let ingress = payload
        .get("channel_ingress")
        .cloned()
        .ok_or("channel_delivery_ingress_missing")
        .and_then(|value| {
            serde_json::from_value::<ChannelIngressEnvelope>(value)
                .map_err(|_| "channel_delivery_ingress_invalid")
        })?;
    if channel_token(ingress.channel) != record.task.channel
        || ingress
            .account_id
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
        || ingress.external_user_id.as_deref() != record.task.external_user_id.as_deref()
        || ingress.external_chat_id.as_deref() != record.task.external_chat_id.as_deref()
    {
        return Err("channel_delivery_scope_mismatch");
    }
    let reply_target = ingress
        .reply_target
        .as_ref()
        .ok_or("channel_delivery_reply_target_missing")?;
    let reply_target_matches = match reply_target.kind {
        ChannelReplyTargetKind::Chat => ingress.external_chat_id.as_deref(),
        ChannelReplyTargetKind::User => ingress.external_user_id.as_deref(),
    }
    .is_some_and(|expected| expected == reply_target.external_id);
    if !reply_target_matches {
        return Err("channel_delivery_reply_target_mismatch");
    }
    let identity = crate::resolve_channel_binding_identity(
        state,
        &record.task.channel,
        ingress.external_user_id.as_deref(),
        ingress.external_chat_id.as_deref(),
    )
    .map_err(|_| "channel_delivery_authorization_lookup_failed")?
    .filter(|identity| identity.principal_id == owner_principal_id)
    .ok_or("channel_delivery_authorization_revoked")?;
    Ok(identity)
}

pub(crate) async fn deliver_loaded_conversation_reply(
    state: &AppState,
    item: &crate::repo::conversation_reply_items::ConversationReplyItem,
) -> anyhow::Result<crate::delivery_service::ChannelDeliveryServiceResult> {
    let task_id = item.task_id.clone();
    let worker = state.clone();
    let record = crate::worker::runtime_support::run_blocking_tick(
        "conversation_delivery_record",
        move || crate::repo::get_task_delivery_record(&worker, &task_id),
    )
    .await?
    .ok_or_else(|| anyhow::anyhow!("task_not_found"))?;
    if record.task.channel == "ui" {
        anyhow::bail!("task_channel_delivery_not_supported");
    }
    if record.owner_principal_id.as_deref() != Some(item.owner_principal_id.as_str()) {
        anyhow::bail!("channel_delivery_owner_mismatch");
    }
    let payload = serde_json::from_str::<Value>(&record.task.payload_json)
        .map_err(|_| anyhow::anyhow!("channel_task_delivery_payload_invalid"))?;
    current_delivery_identity(state, &record, &payload).map_err(|code| anyhow::anyhow!(code))?;
    let suffix = format!("reply-{}", item.reply_id);
    let envelope = if let Some(message_key) = item.message_key.as_deref() {
        let mut notice = ChannelNotice::status(
            format!("conversation.control.{}", item.lifecycle_stage),
            message_key,
            claw_core::channel_notice::ChannelNoticeSeverity::Info,
        );
        notice.params = item.params.clone();
        crate::delivery_service::build_proactive_notice_envelope(
            state,
            &record.task,
            &payload,
            &suffix,
            notice,
        )?
    } else {
        crate::delivery_service::build_proactive_text_envelope(
            state,
            &record.task,
            &payload,
            &suffix,
            &item.text,
        )?
    };
    crate::delivery_service::deliver_task_envelope(state, &record.task, &payload, &envelope).await
}

const fn channel_token(channel: ChannelKind) -> &'static str {
    match channel {
        ChannelKind::Telegram => "telegram",
        ChannelKind::Whatsapp => "whatsapp",
        ChannelKind::Ui => "ui",
        ChannelKind::Wechat => "wechat",
        ChannelKind::Feishu => "feishu",
        ChannelKind::Lark => "lark",
    }
}

fn terminal_delivery_content(
    state: &AppState,
    record: &TaskDeliveryRecord,
    payload: &Value,
    status: TaskStatus,
) -> (
    String,
    Option<ChannelNotice>,
    Option<Vec<ResolvedTaskDeliveryArtifact>>,
) {
    if matches!(status, TaskStatus::Failed) {
        if let Some(text) = crate::visible_text::quota_terminal_notice(record.result_json.as_ref())
        {
            return (text.to_string(), None, None);
        }
    }
    let locale = payload
        .pointer("/channel_ingress/locale")
        .and_then(Value::as_str)
        .or_else(|| payload.get("locale").and_then(Value::as_str))
        .unwrap_or("und");
    if matches!(status, TaskStatus::Succeeded) {
        let messages = terminal_success_messages(record.result_json.as_ref());
        let (mut messages, artifacts) =
            claw_core::task_delivery_artifacts::merge_task_artifact_delivery(
                &record.task.task_id,
                record.result_json.as_ref(),
                &state.skill_rt.workspace_root,
                messages,
            );
        if let Some((delivered_count, candidate_count)) = record
            .result_json
            .as_ref()
            .and_then(|result| result.get("artifact_delivery"))
            .filter(|summary| summary.get("truncated").and_then(Value::as_bool) == Some(true))
            .and_then(|summary| {
                Some((
                    summary.get("delivered_count")?.as_u64()?,
                    summary.get("candidate_count")?.as_u64()?,
                ))
            })
        {
            let notice = claw_core::channel_i18n::common_text_for_locale(
                locale,
                "channel.task.artifacts_truncated",
            )
            .replace("{delivered_count}", &delivered_count.to_string())
            .replace("{candidate_count}", &candidate_count.to_string());
            messages.push(notice);
        }
        let text = messages
            .into_iter()
            .map(|message| message.trim().to_string())
            .filter(|message| !message.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let text = if text.is_empty() {
            claw_core::channel_i18n::common_text_for_locale(
                locale,
                "channel.task.completed_without_text",
            )
        } else {
            text
        };
        return (text, None, artifacts);
    }

    let has_resume_context = record
        .result_json
        .as_ref()
        .and_then(|result| result.get("resume_context"))
        .is_some_and(|value| !value.is_null());
    let failure_detail = (!has_resume_context && matches!(&status, TaskStatus::Failed))
        .then(|| crate::visible_text::structured_task_failure_detail(record.result_json.as_ref()))
        .flatten();
    let (notice_code, error_code, message_key, default_retryable) = if has_resume_context {
        (
            "task.resume_interrupted",
            "task.resume_interrupted",
            "channel.task.resume_interrupted",
            true,
        )
    } else {
        match status {
            TaskStatus::Canceled => (
                "task.canceled",
                "task.canceled",
                "channel.task.canceled",
                false,
            ),
            TaskStatus::Timeout => ("task.timeout", "task.timeout", "channel.task.timeout", true),
            _ => ("task.failed", "task.failed", "channel.task.failed", true),
        }
    };
    let retryable = failure_detail
        .as_ref()
        .map(|detail| detail.retryable)
        .unwrap_or(default_retryable);
    let mut notice = ChannelNotice::error(notice_code, error_code, message_key, retryable);
    notice.diagnostic_id = Some(format!("task:{}", record.task.task_id));
    if let Some(detail) = failure_detail.as_ref() {
        notice
            .params
            .insert("reason_code".to_string(), detail.error_code.clone());
    }
    if retryable {
        notice.next_actions.push(ChannelNoticeNextAction {
            kind: ChannelNoticeActionKind::Retry,
            message_key: None,
            params: Default::default(),
        });
    }
    let generic_text = claw_core::channel_i18n::common_text_for_locale(locale, message_key);
    let text = failure_detail
        .as_ref()
        .map(|detail| {
            let reason = crate::visible_text::sanitize_channel_failure_reason(&detail.reason);
            format!("{generic_text}\n\n{reason}")
        })
        .unwrap_or(generic_text);
    (text, Some(notice), None)
}

fn project_terminal_delivery_content(text: &str, content: ChannelTaskDeliveryContent) -> String {
    match content {
        ChannelTaskDeliveryContent::Full => text.trim().to_string(),
        ChannelTaskDeliveryContent::TextOnly => {
            claw_core::channel_delivery_tokens::strip_legacy_delivery_lines(text)
                .trim()
                .to_string()
        }
        ChannelTaskDeliveryContent::MediaOnly => {
            claw_core::channel_delivery_tokens::legacy_delivery_lines(text)
        }
    }
}

fn waiting_for_task_artifact_materialization(
    record: &TaskDeliveryRecord,
    status: &TaskStatus,
) -> bool {
    matches!(status, TaskStatus::Succeeded)
        && claw_core::task_delivery_artifacts::messages_awaiting_task_artifact_materialization(
            record.result_json.as_ref(),
            &terminal_success_messages(record.result_json.as_ref()),
        )
}

fn pending_artifact_materialization_response() -> ChannelTaskDeliveryResponse {
    ChannelTaskDeliveryResponse {
        schema_version: CHANNEL_TASK_DELIVERY_RESPONSE_SCHEMA_VERSION,
        status: ChannelTaskDeliveryStatus::InProgress,
        accepted: false,
        delivered: false,
        receipt: None,
        error_code: Some("channel_delivery_artifacts_pending".to_string()),
        message_key: None,
        retryable: true,
    }
}

fn terminal_success_messages(result: Option<&Value>) -> Vec<String> {
    let messages = result
        .and_then(|value| value.get("messages"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect::<Vec<_>>();
    if !messages.is_empty() {
        return messages;
    }
    result
        .and_then(|value| value.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| vec![value.to_string()])
        .unwrap_or_default()
}

fn api_ok<T: Serialize>(data: T) -> (StatusCode, Json<ApiResponse<T>>) {
    (
        StatusCode::OK,
        Json(ApiResponse {
            ok: true,
            data: Some(data),
            error: None,
        }),
    )
}

fn api_error<T: Serialize>(status: StatusCode, error: &str) -> (StatusCode, Json<ApiResponse<T>>) {
    (
        status,
        Json(ApiResponse {
            ok: false,
            data: None,
            error: Some(error.to_string()),
        }),
    )
}

#[cfg(test)]
#[path = "task_delivery_tests.rs"]
mod tests;
