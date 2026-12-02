//! Feishu (Lark) 应用机器人通道
//! 支持两种入站模式：webhook（事件回调）、long_connection（长连接收事件）
//! 文本 / 图片 / 文件 / 音频 / 视频等媒体：下载落盘（可配置目录）后提交 clawd ask。

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use claw_core::channel_commands::{ChannelCommandCatalog, CoreCommandAction};
use claw_core::channel_open_platform::{
    open_platform_contract, process_open_platform_rate_limiter, validate_open_platform_content,
    OpenPlatformContentError, OpenPlatformMessageType, OpenPlatformRegion, OpenPlatformTokenCache,
};
use claw_core::channel_provider_error::ChannelProviderTransportKind;
use claw_core::conversation_input::{
    ConversationInputClientTaskReceipt, ConversationInputClientTaskRequest,
    ConversationInputSource, ConversationInputTaskHandoffState,
};
use claw_core::types::{
    ApiResponse, AuthIdentity, BindChannelKeyRequest, BindChannelKeyResponse, ChannelKind,
    DetectFeishuBindSessionRequest, DetectFeishuBindSessionResponse, PendingChannelRequestStatus,
    PendingChannelRequestStoreRequest, ResolveChannelBindingRequest, ResolveChannelBindingResponse,
    SubmitTaskRequest, SubmitTaskResponse, TaskKind, TaskQueryResponse, TaskStatus,
};
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{debug, info, warn};

mod binding_api;
mod card_actions;
mod channel_events;
mod config_helpers;
mod event_inbox;
mod inbound_context;
mod media_helpers;
mod message_text;
mod task_card;
mod webhook;

use binding_api::*;
use config_helpers::*;
use media_helpers::*;

fn feishu_provider_http_error(operation: &str, status: u16, response_body: &str) -> String {
    claw_core::channel_open_platform::open_platform_provider_error(
        OpenPlatformRegion::Feishu,
        operation,
        status,
        response_body,
    )
    .to_string()
}

fn feishu_provider_invalid_response(operation: &str, diagnostic_material: &str) -> String {
    claw_core::channel_provider_error::ChannelProviderError::invalid_response(
        open_platform_contract(OpenPlatformRegion::Feishu).source_adapter,
        operation,
        diagnostic_material,
    )
    .to_string()
}

fn feishu_content_error(operation: &str, error: OpenPlatformContentError) -> String {
    claw_core::channel_provider_error::ChannelProviderError::from_machine_failure(
        open_platform_contract(OpenPlatformRegion::Feishu).source_adapter,
        operation,
        claw_core::channel_provider_error::ChannelProviderFailureClass::PayloadRejected,
        None,
        Some(error.error_code()),
        None,
        &format!("{}:{}", error.actual_bytes, error.max_bytes),
    )
    .to_string()
}

fn feishu_transport_error(
    operation: &str,
    kind: ChannelProviderTransportKind,
    diagnostic_material: &str,
) -> String {
    claw_core::channel_provider_error::ChannelProviderError::from_transport(
        open_platform_contract(OpenPlatformRegion::Feishu).source_adapter,
        operation,
        kind,
        diagnostic_material,
    )
    .to_string()
}

#[cfg(test)]
fn feishu_delivery_error_text(config: &FeishuConfig, error_text: &str) -> String {
    let message_key = claw_core::channel_provider_error::ChannelProviderError::decode(error_text)
        .map(|error| error.message_key);
    match message_key {
        Some(message_key) => {
            claw_core::channel_i18n::common_text_for_locale(&config.feishu.language, &message_key)
        }
        None => claw_core::channel_i18n::safe_generic_text_for_locale(&config.feishu.language),
    }
}

#[derive(Clone)]
struct AppState {
    config: FeishuConfig,
    client: Client,
    core_client: Client,
    /// Region/API/app-scoped tenant_access_token cache.
    token_cache: Arc<OpenPlatformTokenCache>,
    bot_open_id: Arc<tokio::sync::OnceCell<String>>,
    diagnostics: Arc<channel_events::Diagnostics>,
    /// 工作区根目录（用于解析相对落盘路径）
    workspace_root: PathBuf,
    /// 未绑定用户等待 key 回填状态（按 chat_id）
    pending_key_bind_by_chat: Arc<Mutex<HashSet<String>>>,
}

const CHANNEL_RUNTIME_CACHE_MAX_ENTRIES: usize = 4096;

#[derive(Clone, Deserialize)]
struct FeishuConfig {
    #[serde(default)]
    feishu: FeishuSection,
}

/// 入站模式：webhook = 飞书回调本服务；long_connection = 本服务主动连飞书收事件
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum FeishuMode {
    #[default]
    Webhook,
    LongConnection,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct FeishuSection {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    mode: FeishuMode,
    #[serde(default = "default_listen")]
    listen: String,
    #[serde(default = "default_clawd_base_url")]
    clawd_base_url: String,
    /// Open API 根地址（中国站默认 open.feishu.cn；国际 Lark 用 open.larksuite.com）
    #[serde(default = "default_feishu_api_base_url")]
    api_base_url: String,
    #[serde(default)]
    app_id: String,
    #[serde(default)]
    app_secret: String,
    #[serde(default)]
    verification_token: String,
    #[serde(default)]
    encrypt_key: String,
    #[serde(default = "default_request_timeout")]
    request_timeout_seconds: u64,
    /// 任务投递软超时阈值（秒）；超过后提示“仍在执行”，并继续轮询
    #[serde(default = "default_task_delivery_timeout")]
    task_delivery_timeout_seconds: u64,
    #[serde(default)]
    task_status_cards: bool,
    #[serde(default)]
    task_card_actions: bool,
    #[serde(default)]
    task_workbench_url: String,
    #[serde(default)]
    event_tenant_key: String,
    #[serde(default)]
    observed_event_types: Vec<String>,
    #[serde(default)]
    meeting_followups: Vec<claw_core::feishu_meeting_followups::MeetingFollowupRule>,
    #[serde(default = "default_group_require_mention")]
    group_require_mention: bool,
    #[serde(default)]
    bot_open_id: String,
    #[serde(default = "default_feishu_language")]
    language: String,
    #[serde(default = "default_feishu_i18n_path")]
    i18n_path: String,
    #[serde(default = "default_feishu_image_inbox_dir")]
    image_inbox_dir: String,
    #[serde(default = "default_feishu_video_inbox_dir")]
    video_inbox_dir: String,
    #[serde(default = "default_feishu_audio_inbox_dir")]
    audio_inbox_dir: String,
    #[serde(default = "default_feishu_file_inbox_dir")]
    file_inbox_dir: String,
}

/// 解析 `im.message.receive_v1` 公共字段。
fn parse_im_receive_v1(body: &Value) -> Option<(String, String, String, String, Value)> {
    let header = body.get("header")?;
    if header.get("event_type").and_then(|v| v.as_str())? != "im.message.receive_v1" {
        return None;
    }
    let event = body.get("event")?;
    let message = event.get("message")?;
    let message_id = message
        .get("message_id")
        .and_then(|v| v.as_str())?
        .to_string();
    let message_type = message
        .get("message_type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let content_str = message
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("{}");
    let content: Value = serde_json::from_str(content_str).ok()?;
    let sender = event.get("sender")?;
    let sender_id = sender.get("sender_id")?;
    let open_id = sender_id
        .get("open_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let chat_id = message
        .get("chat_id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if chat_id.is_empty() {
        return None;
    }
    Some((open_id, chat_id, message_id, message_type, content))
}

/// 入站媒体（图片 / 文件 / 音频 / 视频）解析结果。
#[derive(Clone)]
struct FeishuMediaCtx {
    open_id: String,
    chat_id: String,
    message_id: String,
    message_type: String,
    resource_key: String,
    query_type: &'static str,
    content: Value,
    metadata: FeishuMessageMetadata,
}

#[derive(Clone, Default)]
struct FeishuMessageMetadata {
    retry_of_task: Option<uuid::Uuid>,
    reply_in_thread: Option<bool>,
    thread_id: Option<String>,
    received_at_ts: Option<u64>,
    image_keys: Vec<String>,
    parent_message_id: Option<String>,
    forwarded: bool,
}

impl FeishuMessageMetadata {
    fn from_event(body: &Value) -> Self {
        let Some(message) = body.pointer("/event/message") else {
            return Self::default();
        };
        let group = message.get("chat_type").and_then(Value::as_str) == Some("group");
        let thread_id = message.get("thread_id").and_then(Value::as_str)
            .filter(|id| group && claw_core::channel_ingress::valid_feishu_thread_id(id))
            .map(str::to_owned);
        let reply_in_thread = group.then_some(thread_id.is_some());
        // Use the event timestamp so replay sends the same conversation input.
        let received_at_ts = message
            .get("create_time")
            .and_then(Value::as_str)
            .and_then(|value| value.parse::<u64>().ok())
            .map(|milliseconds| milliseconds / 1000)
            .filter(|seconds| *seconds > 0);
        let message_id = message.get("message_id").and_then(Value::as_str);
        let parent_message_id = message.get("parent_id").and_then(Value::as_str)
            .filter(|id| Some(*id) != message_id && inbound_context::valid_message_id(id))
            .map(str::to_owned);
        let message_type = message.get("message_type").and_then(Value::as_str);
        let image_keys = if message_type == Some("post") {
            message.get("content").and_then(Value::as_str)
                .and_then(|raw| serde_json::from_str(raw).ok())
                .map(|post| message_text::post_image_keys(&post))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            retry_of_task: None,
            reply_in_thread,
            thread_id,
            received_at_ts,
            image_keys,
            parent_message_id,
            forwarded: message_type == Some("merge_forward"),
        }
    }
}

fn parse_im_media_from_event_body(body: &Value) -> Option<FeishuMediaCtx> {
    let (open_id, chat_id, message_id, message_type, content) = parse_im_receive_v1(body)?;
    if message_type == "text" {
        return None;
    }
    let (resource_key, query_type) = feishu_resource_key_and_query_type(&message_type, &content)?;
    Some(FeishuMediaCtx {
        open_id,
        chat_id,
        message_id,
        message_type,
        resource_key,
        query_type,
        content,
        metadata: FeishuMessageMetadata::from_event(body),
    })
}

/// 将飞书字符串 ID 稳定映射为 i64（供 clawd user_id/chat_id 使用）
fn feishu_id_to_i64(s: &str) -> i64 {
    let mut h: i64 = 0;
    for b in s.bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as i64);
    }
    h
}

/// Extract plain text or a rich-text post from a received message.
fn parse_im_text_from_event_body(body: &Value) -> Option<(String, String, String, String, bool)> {
    let (open_id, chat_id, message_id, message_type, content) = parse_im_receive_v1(body)?;
    let text = message_text::message_text(&message_type, &content).or_else(|| {
        (message_type == "merge_forward" || (message_type == "post" && !message_text::post_image_keys(&content).is_empty()))
            .then(String::new)
    })?;
    let is_group = body
        .pointer("/event/message/chat_type")
        .and_then(Value::as_str)
        .is_some_and(|chat_type| chat_type != "p2p");
    Some((open_id, chat_id, message_id, text, is_group))
}

const FEISHU_I18N_IDENTITY_CHECK_UNAVAILABLE_KEY: &str = "feishu.msg.identity_check_unavailable";
const FEISHU_I18N_BIND_REQUIRED_KEY: &str = "feishu.msg.bind_key_required_for_chat";
const FEISHU_I18N_BIND_HELP_KEY: &str = "feishu.msg.bind_help";
const FEISHU_I18N_BIND_SUCCESS_KEY: &str = "feishu.msg.bind_success";
const FEISHU_I18N_PENDING_RESUME_STOPPED_KEY: &str = "feishu.msg.pending_resume_stopped";
const FEISHU_I18N_BIND_INVALID_KEY: &str = "feishu.msg.bind_invalid";
const FEISHU_I18N_BIND_REQUEST_FAILED_KEY: &str = "feishu.msg.bind_request_failed";
const FEISHU_I18N_MEDIA_DOWNLOAD_FAILED_KEY: &str = "feishu.msg.media_download_failed";
const FEISHU_I18N_MEDIA_FILE_TOO_LARGE_KEY: &str = "feishu.msg.media_file_too_large";
const FEISHU_I18N_REQUEST_TIMEOUT_RETRY_LATER_KEY: &str = "feishu.msg.request_timeout_retry_later";

const FEISHU_IDENTITY_CHECK_UNAVAILABLE_FALLBACK: &str =
    "message_key=feishu.msg.identity_check_unavailable";
const FEISHU_BIND_REQUIRED_FALLBACK: &str = "message_key=feishu.msg.bind_key_required_for_chat";
const FEISHU_BIND_HELP_FALLBACK: &str = "message_key=feishu.msg.bind_help";
const FEISHU_BIND_SUCCESS_FALLBACK: &str = "message_key=feishu.msg.bind_success";
const FEISHU_PENDING_RESUME_STOPPED_FALLBACK: &str =
    "message_key=feishu.msg.pending_resume_stopped";
const FEISHU_BIND_INVALID_FALLBACK: &str = "message_key=feishu.msg.bind_invalid";
const FEISHU_BIND_REQUEST_FAILED_FALLBACK: &str = "message_key=feishu.msg.bind_request_failed";
const FEISHU_MEDIA_DOWNLOAD_FAILED_FALLBACK: &str = "message_key=feishu.msg.media_download_failed";
const FEISHU_MEDIA_FILE_TOO_LARGE_FALLBACK: &str = "message_key=feishu.msg.media_file_too_large";
const FEISHU_REQUEST_TIMEOUT_RETRY_LATER_FALLBACK: &str =
    "message_key=feishu.msg.request_timeout_retry_later task_id={task_id}";

fn should_expect_key_reply(state: &AppState, chat_id: &str) -> bool {
    state
        .pending_key_bind_by_chat
        .lock()
        .ok()
        .is_some_and(|set| set.contains(chat_id))
}

fn set_expect_key_reply(state: &AppState, chat_id: &str, enabled: bool) {
    if let Ok(mut set) = state.pending_key_bind_by_chat.lock() {
        if enabled {
            let chat_id = chat_id.to_string();
            claw_core::bounded_cache::prepare_hash_set_insert(
                &mut set,
                &chat_id,
                CHANNEL_RUNTIME_CACHE_MAX_ENTRIES,
            );
            set.insert(chat_id);
        } else {
            set.remove(chat_id);
        }
    }
}

fn channel_command_catalog() -> &'static ChannelCommandCatalog {
    static COMMAND_CATALOG: OnceLock<ChannelCommandCatalog> = OnceLock::new();
    COMMAND_CATALOG.get_or_init(ChannelCommandCatalog::default)
}

fn is_unbound_allowed_command(text: &str) -> bool {
    channel_command_catalog().allows_unbound_command(text, "feishu")
}

fn extract_bind_key_candidate(text: &str, expect_key_reply: bool) -> Option<String> {
    let trimmed = text.trim();
    trimmed
        .strip_prefix("/key")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            if expect_key_reply && !trimmed.is_empty() && !trimmed.starts_with('/') {
                Some(trimmed.to_string())
            } else {
                None
            }
        })
}

/// 入站文本统一入口：先 resolve 绑定，已绑定则提交 ask；未绑定仅允许 /start /help /key 和等待态回 key，其他文本统一提示先绑定。
/// webhook 与 long_connection 均通过此函数复用同一套逻辑。
async fn handle_incoming_feishu_text(
    state: AppState,
    open_id: String,
    chat_id: String,
    message_id: String,
    text: String,
    is_group: bool,
    metadata: FeishuMessageMetadata,
) -> bool {
    let base = state.config.feishu.clawd_base_url.clone();
    let client = state.client.clone();
    let core_client = state.core_client.clone();
    let config = state.config.clone();
    let token_cache = state.token_cache.clone();
    let explicit_bind_candidate = extract_bind_key_candidate(text.trim(), false);
    if is_group && explicit_bind_candidate.is_some() {
        let msg = feishu_t(
            &config,
            FEISHU_I18N_BIND_REQUIRED_KEY,
            FEISHU_BIND_REQUIRED_FALLBACK,
        );
        let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
        return true;
    }

    info!(
        "feishud: binding resolve start external_chat_id={}",
        chat_id
    );
    let identity = match if explicit_bind_candidate.is_some() {
        Ok(None)
    } else {
        resolve_feishu_identity(&core_client, &base, &open_id, &chat_id).await
    } {
        Ok(ident) => ident,
        Err(e) => {
            warn!("feishud: binding resolve failed err={}", e);
            let msg = feishu_t(
                &config,
                FEISHU_I18N_IDENTITY_CHECK_UNAVAILABLE_KEY,
                FEISHU_IDENTITY_CHECK_UNAVAILABLE_FALLBACK,
            );
            let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
            return false;
        }
    };

    if let Some(ident) = identity {
        set_expect_key_reply(&state, &chat_id, false);
        info!(
            "feishud: binding resolve result bound=true external_chat_id={}",
            chat_id
        );
        let (text, attachments) = match inbound_context::prepare_input(
            &state, &chat_id, &message_id, text, &metadata,
        ).await {
            Ok((text, attachments)) => (text, attachments),
            Err(()) => return false,
        };
        if text.is_empty() && attachments.is_empty() {
            let msg = feishu_t(&config, FEISHU_I18N_MEDIA_DOWNLOAD_FAILED_KEY, FEISHU_MEDIA_DOWNLOAD_FAILED_FALLBACK);
            return send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await.is_ok();
        }
        return handle_text_message_to_clawd(
            state,
            open_id,
            chat_id,
            message_id,
            text,
            attachments,
            Some(ident.user_key),
            None,
            metadata,
        )
        .await;
    }

    info!(
        "feishud: binding resolve result bound=false external_chat_id={}",
        chat_id
    );
    let trimmed = text.trim();
    let pending_bind_token = extract_pending_bind_token_candidate(trimmed);
    if let Some(bind_token) = pending_bind_token.as_deref() {
        match detect_pending_feishu_bind(&core_client, &base, &open_id, &chat_id, Some(bind_token))
            .await
        {
            Ok(Some(bind_result)) => {
                set_expect_key_reply(&state, &chat_id, false);
                info!(
                    "feishud: pending bind finalized external_chat_id={}",
                    chat_id
                );
                let msg = feishu_t(
                    &config,
                    FEISHU_I18N_BIND_SUCCESS_KEY,
                    FEISHU_BIND_SUCCESS_FALLBACK,
                );
                let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
                if let (Some(identity), Some(resume)) =
                    (bind_result.identity, bind_result.pending_resume)
                {
                    if let Some(task_id) = resume.task_id {
                        return handle_text_message_to_clawd(
                            state.clone(),
                            resume.external_user_id.unwrap_or_else(|| open_id.clone()),
                            resume.external_chat_id.unwrap_or_else(|| chat_id.clone()),
                            message_id.clone(),
                            String::new(),
                            Vec::new(),
                            Some(identity.user_key),
                            Some(task_id.to_string()),
                            FeishuMessageMetadata::default(),
                        )
                        .await;
                    } else if resume.error_code.is_some() {
                        let stopped = feishu_t(
                            &config,
                            FEISHU_I18N_PENDING_RESUME_STOPPED_KEY,
                            FEISHU_PENDING_RESUME_STOPPED_FALLBACK,
                        );
                        let _ =
                            send_feishu_text(&config, &client, &token_cache, &chat_id, &stopped)
                                .await;
                    }
                }
                return true;
            }
            Ok(None) => {}
            Err(e) => {
                warn!(
                    "feishud: pending bind detect failed err={} external_chat_id={}",
                    e, chat_id
                );
            }
        }
    }
    if is_unbound_allowed_command(trimmed) {
        set_expect_key_reply(&state, &chat_id, true);
        let msg = feishu_t(
            &config,
            FEISHU_I18N_BIND_HELP_KEY,
            FEISHU_BIND_HELP_FALLBACK,
        );
        let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
        return true;
    }
    if is_group {
        if !should_expect_key_reply(&state, &chat_id) {
            if let Err(error) =
                store_pending_feishu_request(&state, &open_id, &chat_id, &message_id, trimmed, None)
                    .await
            {
                warn!(
                    "feishud: group pending request persistence failed external_chat_id={} error={}",
                    chat_id, error
                );
                return false;
            }
        }
        set_expect_key_reply(&state, &chat_id, true);
        let msg = feishu_t(
            &config,
            FEISHU_I18N_BIND_REQUIRED_KEY,
            FEISHU_BIND_REQUIRED_FALLBACK,
        );
        let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
        return true;
    }
    let maybe_candidate = explicit_bind_candidate
        .or_else(|| extract_bind_key_candidate(trimmed, should_expect_key_reply(&state, &chat_id)));
    if let Some(candidate) = maybe_candidate {
        info!(
            "feishud: bind attempt external_chat_id={} key_len={}",
            chat_id,
            candidate.len()
        );
        match bind_feishu_identity(&core_client, &base, &open_id, &chat_id, &candidate).await {
            Ok(Some(bind_result)) => {
                set_expect_key_reply(&state, &chat_id, false);
                info!("feishud: bind success external_chat_id={}", chat_id);
                let msg = feishu_t(
                    &config,
                    FEISHU_I18N_BIND_SUCCESS_KEY,
                    FEISHU_BIND_SUCCESS_FALLBACK,
                );
                let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
                if let Some(resume) = bind_result.pending_resume {
                    if let Some(task_id) = resume.task_id {
                        return handle_text_message_to_clawd(
                            state.clone(),
                            resume.external_user_id.unwrap_or_else(|| open_id.clone()),
                            resume.external_chat_id.unwrap_or_else(|| chat_id.clone()),
                            message_id.clone(),
                            String::new(),
                            Vec::new(),
                            Some(bind_result.identity.user_key),
                            Some(task_id.to_string()),
                            FeishuMessageMetadata::default(),
                        )
                        .await;
                    } else if resume.error_code.is_some() {
                        let stopped = feishu_t(
                            &config,
                            FEISHU_I18N_PENDING_RESUME_STOPPED_KEY,
                            FEISHU_PENDING_RESUME_STOPPED_FALLBACK,
                        );
                        let _ =
                            send_feishu_text(&config, &client, &token_cache, &chat_id, &stopped)
                                .await;
                    }
                }
            }
            Ok(None) => {
                set_expect_key_reply(&state, &chat_id, true);
                warn!(
                    "feishud: bind failure (invalid key) external_chat_id={}",
                    chat_id
                );
                let msg = feishu_t(
                    &config,
                    FEISHU_I18N_BIND_INVALID_KEY,
                    FEISHU_BIND_INVALID_FALLBACK,
                );
                let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
            }
            Err(e) => {
                set_expect_key_reply(&state, &chat_id, true);
                warn!(
                    "feishud: bind request failed err={} external_chat_id={}",
                    e, chat_id
                );
                let msg = feishu_t(
                    &config,
                    FEISHU_I18N_BIND_REQUEST_FAILED_KEY,
                    FEISHU_BIND_REQUEST_FAILED_FALLBACK,
                );
                let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
                return false;
            }
        }
        return true;
    }
    if trimmed.is_empty() {
        info!(
            "feishud: unbound user prompted for key (empty text) external_chat_id={}",
            chat_id
        );
    }
    if let Err(error) =
        store_pending_feishu_request(&state, &open_id, &chat_id, &message_id, trimmed, None).await
    {
        warn!(
            "feishud: pending request persistence failed external_chat_id={} error={}",
            chat_id, error
        );
        return false;
    }
    set_expect_key_reply(&state, &chat_id, true);
    let msg = feishu_t(
        &config,
        FEISHU_I18N_BIND_REQUIRED_KEY,
        FEISHU_BIND_REQUIRED_FALLBACK,
    );
    let _ = send_feishu_text(&config, &client, &token_cache, &chat_id, &msg).await;
    true
}

/// 入站媒体：下载并落盘后，将提示文本交给 clawd ask（与文本链路一致）。
async fn handle_incoming_feishu_media(state: AppState, ctx: FeishuMediaCtx) -> bool {
    let base = state.config.feishu.clawd_base_url.clone();
    let client = state.client.clone();
    let core_client = state.core_client.clone();
    let config = state.config.clone();
    let token_cache = state.token_cache.clone();
    let workspace_root = state.workspace_root.clone();

    info!(
        "feishud: media inbound message_type={} chat_id={} message_id={}",
        ctx.message_type, ctx.chat_id, ctx.message_id
    );

    let identity =
        match resolve_feishu_identity(&core_client, &base, &ctx.open_id, &ctx.chat_id).await {
            Ok(ident) => ident,
            Err(e) => {
                warn!("feishud: media binding resolve failed err={}", e);
                let msg = feishu_t(
                    &config,
                    FEISHU_I18N_IDENTITY_CHECK_UNAVAILABLE_KEY,
                    FEISHU_IDENTITY_CHECK_UNAVAILABLE_FALLBACK,
                );
                let _ = send_feishu_text(&config, &client, &token_cache, &ctx.chat_id, &msg).await;
                return false;
            }
        };

    let Some(ident) = identity else {
        if let Err(error) = store_pending_feishu_request(
            &state,
            &ctx.open_id,
            &ctx.chat_id,
            &ctx.message_id,
            "",
            Some((
                &ctx.message_type,
                format!("provider://feishu/{}/{}", ctx.message_id, ctx.resource_key),
            )),
        )
        .await
        {
            warn!("feishud: pending media reference persistence failed err={error}");
            return false;
        }
        set_expect_key_reply(&state, &ctx.chat_id, true);
        let msg = feishu_t(
            &config,
            FEISHU_I18N_BIND_REQUIRED_KEY,
            FEISHU_BIND_REQUIRED_FALLBACK,
        );
        let _ = send_feishu_text(&config, &client, &token_cache, &ctx.chat_id, &msg).await;
        return true;
    };

    let token = match get_tenant_access_token(&config.feishu, &client, &token_cache).await {
        Ok(t) => t,
        Err(e) => {
            warn!("feishud: media token failed err={}", e);
            return false;
        }
    };

    let max_len = match ctx.message_type.as_str() {
        "image" | "sticker" => 25 * 1024 * 1024,
        "audio" => 20 * 1024 * 1024,
        _ => 100 * 1024 * 1024,
    };
    let storage_id = claw_core::channel_event_admission::sha256_hex(
        format!("{}\0{}", ctx.message_id, ctx.resource_key).as_bytes(),
    );
    let root_dir = feishu_inbox_root_for_message_type(&ctx.message_type, &config.feishu);
    let fname = feishu_saved_file_name(&ctx.message_type, &ctx.content, &storage_id[..32]);
    let rel = build_feishu_inbox_rel_path(root_dir, &ctx.chat_id, &fname);
    let abs = workspace_root.join(&rel);
    let api_base = config.feishu.api_base_url.trim();
    let size = match download_feishu_message_resource(
        &client,
        api_base,
        &token,
        &ctx.message_id,
        &ctx.resource_key,
        ctx.query_type,
        &abs,
        max_len,
    )
    .await
    {
        Ok(size) => size,
        Err(FeishuMediaDownloadError::Storage(
            claw_core::channel_media_download::ChannelMediaDownloadError::TooLarge { .. },
        )) => {
            let msg = feishu_t(
                &config,
                FEISHU_I18N_MEDIA_FILE_TOO_LARGE_KEY,
                FEISHU_MEDIA_FILE_TOO_LARGE_FALLBACK,
            );
            let _ = send_feishu_text(&config, &client, &token_cache, &ctx.chat_id, &msg).await;
            return true;
        }
        Err(e) => {
            warn!("feishud: media download failed err={}", e);
            let msg = feishu_t(
                &config,
                FEISHU_I18N_MEDIA_DOWNLOAD_FAILED_KEY,
                FEISHU_MEDIA_DOWNLOAD_FAILED_FALLBACK,
            );
            let _ = send_feishu_text(&config, &client, &token_cache, &ctx.chat_id, &msg).await;
            return false;
        }
    };

    let attachment = claw_core::channel_ingress::ChannelIngressAttachment {
        kind: feishu_media_kind_token(&ctx.message_type).to_string(),
        path: rel,
        mime_type: Some(feishu_media_mime_type(&ctx.message_type).to_string()),
        size: Some(size),
    };
    handle_text_message_to_clawd(
        state,
        ctx.open_id,
        ctx.chat_id,
        ctx.message_id,
        String::new(),
        vec![attachment],
        Some(ident.user_key),
        None,
        ctx.metadata,
    )
    .await
}

/// webhook / 长连接统一分发：文本走绑定与 ask；媒体先落盘再 ask。
async fn dispatch_im_incoming_event(state: AppState, body: Value) -> bool {
    match inbound_context::should_dispatch(&state, &body).await {
        Ok(true) => {}
        Ok(false) => return true,
        Err(()) => {
            warn!("feishu bot identity unavailable for group mention");
            return false;
        }
    }
    if let Some((open_id, chat_id, message_id, text, is_group)) =
        parse_im_text_from_event_body(&body)
    {
        return handle_incoming_feishu_text(
            state,
            open_id,
            chat_id,
            message_id,
            text,
            is_group,
            FeishuMessageMetadata::from_event(&body),
        )
        .await;
    }
    if let Some(ctx) = parse_im_media_from_event_body(&body) {
        return handle_incoming_feishu_media(state, ctx).await;
    }
    debug!("feishud: im.message.receive_v1 ignored (unsupported type or missing fields)");
    true
}

fn provider_event_id(body: &Value) -> Option<String> {
    body.get("header")
        .and_then(|header| header.get("event_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            body.get("event")
                .and_then(|event| event.get("message"))
                .and_then(|message| message.get("message_id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(ToString::to_string)
        })
}

async fn admit_and_dispatch_event(
    state: AppState,
    body: Value,
    raw_body: &[u8],
    provider_nonce: Option<&str>,
    provider_timestamp: Option<u64>,
) -> Result<
    EventDispatchOutcome,
    claw_core::channel_event_admission::ChannelEventAdmissionClientError,
> {
    use claw_core::channel_event_admission::ChannelEventClaimStatus;

    let Some(event_id) = provider_event_id(&body) else {
        debug!("feishud: event ignored because provider event id is absent");
        return Ok(EventDispatchOutcome::Complete);
    };
    let mut claim = claw_core::channel_event_admission::ChannelEventClaimRequest::new(
        ChannelKind::Feishu,
        state.config.feishu.app_id.clone(),
        event_id.clone(),
        raw_body,
    );
    claim.provider_nonce = provider_nonce.map(ToString::to_string);
    claim.provider_timestamp = provider_timestamp;
    let response = claw_core::channel_event_admission::claim_channel_event(
        &state.core_client,
        &state.config.feishu.clawd_base_url,
        &state.config.feishu.app_secret,
        &claim,
    )
    .await?;
    match response.status {
        ChannelEventClaimStatus::Acquired => {}
        ChannelEventClaimStatus::Completed => return Ok(EventDispatchOutcome::Complete),
        ChannelEventClaimStatus::InProgress => {
            return Ok(EventDispatchOutcome::InProgress(
                response.lease_expires_at_ts,
            ));
        }
    }
    let lease_token = response.lease_token.ok_or(
        claw_core::channel_event_admission::ChannelEventAdmissionClientError::InvalidResponse,
    )?;
    let dispatch_succeeded =
        channel_events::observe_event(state.clone(), body, raw_body, &lease_token).await;
    let finish = claw_core::channel_event_admission::ChannelEventFinishRequest {
        schema_version: claw_core::channel_event_admission::CHANNEL_EVENT_ADMISSION_SCHEMA_VERSION,
        channel: ChannelKind::Feishu,
        account_id: state.config.feishu.app_id.clone(),
        provider_event_id: event_id,
        payload_sha256: claim.payload_sha256,
        lease_token,
        outcome: if dispatch_succeeded {
            claw_core::channel_event_admission::ChannelEventFinishOutcome::Completed
        } else {
            claw_core::channel_event_admission::ChannelEventFinishOutcome::RetryableFailure
        },
    };
    claw_core::channel_event_admission::finish_channel_event(
        &state.core_client,
        &state.config.feishu.clawd_base_url,
        &state.config.feishu.app_secret,
        &finish,
    )
    .await?;
    if dispatch_succeeded {
        Ok(EventDispatchOutcome::Complete)
    } else {
        Err(claw_core::channel_event_admission::ChannelEventAdmissionClientError::Request)
    }
}

enum EventDispatchOutcome {
    Complete,
    InProgress(Option<u64>),
}

/// 共享主链：提交任务并 spawn 轮询与回发。供 webhook 与 long_connection 复用。
/// `user_key`: 已绑定身份时传入，否则为 None（未绑定不应调用此函数）。
fn build_feishu_submit_request(
    language: &str,
    account_id: &str,
    open_id: &str,
    chat_id: &str,
    message_id: &str,
    text: String,
    attachments: Vec<claw_core::channel_ingress::ChannelIngressAttachment>,
    user_key: Option<String>,
) -> SubmitTaskRequest {
    let user_id = feishu_id_to_i64(if open_id.is_empty() { chat_id } else { open_id });
    let chat_id_i64 = feishu_id_to_i64(chat_id);
    let mut ingress = claw_core::channel_ingress::ChannelIngressEnvelope::new(
        ChannelKind::Feishu,
        open_platform_contract(OpenPlatformRegion::Feishu).source_adapter,
    )
    .with_account_id(account_id)
    .with_external_ids(open_id, chat_id)
    .with_message_id(message_id)
    .with_reply_target(claw_core::channel_ingress::ChannelReplyTarget::chat(
        chat_id,
    ))
    .with_locale(language);
    ingress.attachments = attachments.clone();
    SubmitTaskRequest {
        user_id: Some(user_id),
        chat_id: Some(chat_id_i64),
        user_key,
        channel: Some(ChannelKind::Feishu),
        external_user_id: Some(open_id.to_string()),
        external_chat_id: Some(chat_id.to_string()),
        ingress: Some(ingress),
        idempotency_key: Some(format!("feishu:{message_id}")),
        kind: TaskKind::Ask,
        payload: json!({ "text": text, "attachments": attachments }),
    }
}

async fn handle_text_message_to_clawd(
    state: AppState,
    open_id: String,
    chat_id: String,
    message_id: String,
    text: String,
    attachments: Vec<claw_core::channel_ingress::ChannelIngressAttachment>,
    user_key: Option<String>,
    existing_task_id: Option<String>,
    metadata: FeishuMessageMetadata,
) -> bool {
    let conversation_id = metadata.thread_id.as_deref().map(|thread_id| {
        claw_core::channel_ingress::feishu_topic_conversation_id(&chat_id, thread_id)
    }).unwrap_or_else(|| chat_id.clone());
    let cancel_expected_task_id = existing_task_id
        .is_none()
        .then(|| channel_command_catalog().match_command(&text, "feishu"))
        .flatten()
        .filter(|command| command.definition.core_action() == Some(CoreCommandAction::Cancel))
        .and_then(|command| {
            claw_core::conversation_control::parse_cancel_expected_task_id(&command.tail)
        });
    if let Some(expected_task_id) = cancel_expected_task_id {
        let Some(auth_key) = user_key.as_deref() else {
            return false;
        };
        let request = claw_core::conversation_control::CancelCurrentConversationTaskRequest {
            schema_version: claw_core::conversation_control::CONVERSATION_CONTROL_SCHEMA_VERSION,
            client_request_id: format!("feishu_cancel:{message_id}"),
            scope: claw_core::conversation_input::ConversationInputScopeRef {
                conversation_id: conversation_id.clone(),
                agent_id: "main".to_string(),
                channel: "feishu".to_string(),
                channel_account_id: state.config.feishu.app_id.clone(),
            },
            expected_task_id,
        };
        let receipt = match claw_core::conversation_control::cancel_current_conversation_task(
            &state.core_client,
            &state.config.feishu.clawd_base_url,
            auth_key,
            &request,
        )
        .await
        {
            Ok(receipt) => receipt,
            Err(error) => {
                warn!(error = %error, "feishu current task cancellation failed");
                let reply = claw_core::channel_i18n::common_text_for_locale(
                    &state.config.feishu.language,
                    claw_core::conversation_control::CANCEL_FAILED_MESSAGE_KEY,
                );
                let _ = send_feishu_text(
                    &state.config,
                    &state.client,
                    &state.token_cache,
                    &chat_id,
                    &reply,
                )
                .await;
                return false;
            }
        };
        let message_key = claw_core::conversation_control::cancel_receipt_message_key(&receipt);
        let reply = claw_core::channel_i18n::common_text_for_locale(
            &state.config.feishu.language,
            message_key,
        );
        return send_feishu_text(
            &state.config,
            &state.client,
            &state.token_cache,
            &chat_id,
            &reply,
        )
        .await
        .is_ok();
    }

    let mut submit_req = build_feishu_submit_request(
        &state.config.feishu.language,
        &state.config.feishu.app_id,
        &open_id,
        &chat_id,
        &message_id,
        text,
        attachments,
        user_key.clone(),
    );
    let client_message_id = metadata.retry_of_task.map(|task| format!("feishu-retry:{task}"))
        .unwrap_or_else(|| format!("feishu:{message_id}"));
    submit_req.idempotency_key = Some(client_message_id.clone());
    if let (Some(in_thread), Some(ingress)) =
        (metadata.reply_in_thread, submit_req.ingress.as_mut())
    {
        use claw_core::channel_ingress::FeishuReplyAnchor;
        let section = &state.config.feishu;
        let anchor = if let Some(thread_id) = metadata.thread_id.as_deref() {
            FeishuReplyAnchor::sign_topic(
                &section.app_secret, &section.app_id, &chat_id, &open_id, &message_id, thread_id,
            )
        } else {
            FeishuReplyAnchor::sign(
                &section.app_secret, &section.app_id, &chat_id, &open_id, &message_id, in_thread,
            )
        };
        let Some(anchor) = anchor else {
            warn!("feishu group reply anchor could not be created");
            return false;
        };
        ingress.feishu_reply_anchor = Some(anchor);
    }

    let client = state.client.clone();
    let core_client = state.core_client.clone();
    let config = state.config.clone();
    let token_cache = state.token_cache.clone();
    let diagnostics = state.diagnostics.clone();
    let poll_interval = Duration::from_millis(1500);
    let delivery_timeout_secs = state.config.feishu.task_delivery_timeout_seconds;
    let user_key_poll = user_key.clone();

    let create_status_card = existing_task_id.is_none() && config.feishu.task_status_cards;
    let reply_anchor = submit_req
        .ingress
        .as_ref()
        .and_then(|ingress| ingress.feishu_reply_anchor.clone());
    let card_owner = (create_status_card && config.feishu.task_card_actions)
        .then(|| user_key.as_ref())
        .flatten()
        .filter(|_| !open_id.is_empty())
        .map(|key| card_actions::CardOwner {
            open_id: open_id.clone(),
            key: key.clone(),
            private_chat: reply_anchor.is_none(),
            text_only: submit_req.ingress.as_ref().is_some_and(|ingress| ingress.attachments.is_empty()),
        });
    let (task_id, owns_terminal_delivery) = if let Some(task_id) = existing_task_id {
        (task_id, true)
    } else {
        if let Err(error) = claw_core::channel_workspace::stage_received_attachments(
            &core_client,
            &state.config.feishu.clawd_base_url,
            &submit_req,
        )
        .await
        {
            tracing::warn!(%error, "could not prepare incoming attachments");
            return false;
        }
        let use_conversation_input = submit_req
            .payload
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
            || submit_req
                .ingress
                .as_ref()
                .is_some_and(|ingress| !ingress.attachments.is_empty());
        let submit_url = if use_conversation_input {
            format!(
                "{}/v1/conversation-inputs/client-task",
                state.config.feishu.clawd_base_url
            )
        } else {
            format!("{}/v1/tasks", state.config.feishu.clawd_base_url)
        };
        let conversation_request = use_conversation_input.then(|| {
            ConversationInputClientTaskRequest::channel_text(
                submit_req.clone(),
                client_message_id,
                conversation_id.clone(),
                "main",
                ChannelKind::Feishu,
                state.config.feishu.app_id.clone(),
                submit_req
                    .payload
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                ConversationInputSource {
                    provider_message_id: Some(message_id.clone()),
                    reply_to_message_id: metadata.parent_message_id.clone(),
                    received_at_ts: metadata.received_at_ts,
                },
            )
        });
        let builder = core_client.post(&submit_url);
        let submit_resp = match if let Some(request) = conversation_request.as_ref() {
            builder.json(request)
        } else {
            builder.json(&submit_req)
        }
        .send()
        .await
        {
            Ok(r) => r,
            Err(e) => {
                warn!("feishud: task submit failed err={}", e);
                return false;
            }
        };

        if !submit_resp.status().is_success() {
            let status = submit_resp.status();
            let resp_body = submit_resp.text().await.unwrap_or_default();
            let error = feishu_provider_http_error("submit_task", status.as_u16(), &resp_body);
            let decoded = claw_core::channel_provider_error::ChannelProviderError::decode(&error);
            warn!(
                "feishud: task submit failed error_code={} diagnostic_id={}",
                decoded
                    .as_ref()
                    .map(|value| value.error_code.as_str())
                    .unwrap_or("channel.provider.unknown"),
                decoded
                    .as_ref()
                    .map(|value| value.diagnostic_id.as_str())
                    .unwrap_or("none")
            );
            return false;
        }

        let (task_id, owns_terminal_delivery) = if use_conversation_input {
            let submit_body: ApiResponse<ConversationInputClientTaskReceipt> =
                match submit_resp.json().await {
                    Ok(body) => body,
                    Err(error) => {
                        warn!(
                            "feishud: conversation input response parse failed err={}",
                            error
                        );
                        return false;
                    }
                };
            let Some(data) = submit_body.data else {
                warn!("feishud: conversation input response missing receipt");
                return false;
            };
            let owns_delivery =
                data.handoff_state == ConversationInputTaskHandoffState::TaskCreated;
            let Some(task_id) = data.input.target_task_id else {
                return true;
            };
            (task_id.to_string(), owns_delivery)
        } else {
            let submit_body: ApiResponse<SubmitTaskResponse> = match submit_resp.json().await {
                Ok(body) => body,
                Err(error) => {
                    warn!("feishud: task submit response parse failed err={}", error);
                    return false;
                }
            };
            let Some(data) = submit_body.data else {
                warn!("feishud: task submit no task_id");
                return false;
            };
            (data.task_id.to_string(), true)
        };
        info!(
            "feishud: bound user task submitted task_id={} external_chat_id={}",
            task_id, chat_id
        );
        (task_id, owns_terminal_delivery)
    };

    if !owns_terminal_delivery {
        return true;
    }

    tokio::spawn(async move {
        let running_notice_text = feishu_t_with(
            &config,
            FEISHU_I18N_REQUEST_TIMEOUT_RETRY_LATER_KEY,
            &[("task_id", task_id.as_str())],
            FEISHU_REQUEST_TIMEOUT_RETRY_LATER_FALLBACK,
        );

        let clawd_base = config.feishu.clawd_base_url.clone();
        let chat_id_delivery = chat_id.clone();

        info!(
            "feishud: task delivery started task_id={} chat_id={} task_delivery_timeout_seconds={}",
            task_id, chat_id_delivery, delivery_timeout_secs
        );
        let started = std::time::Instant::now();
        let mut last_seen_status: Option<TaskStatus> = None;
        let mut timeout_logged = false;
        let mut progress_projection =
            claw_core::channel_progress::ChannelProgressProjectionState::default();
        let mut status_card = create_status_card
            .then(|| task_card::TaskCard::new(&task_id, reply_anchor, card_owner))
            .flatten();
        loop {
            let url = format!("{}/v1/tasks/{}", clawd_base, task_id);
            let mut req = core_client.get(&url);
            if let Some(ref key) = user_key_poll {
                let k = key.trim();
                if !k.is_empty() {
                    req = req.header("X-Agent-Key", k);
                }
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    warn!("feishud: poll failed task_id={} err={}", task_id, e);
                    if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                        if !timeout_logged {
                            warn!("feishud: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=poll_failed (continue_polling=true)", task_id, started.elapsed().as_secs(), delivery_timeout_secs, last_seen_status);
                            let _ = send_feishu_text(
                                &config,
                                &client,
                                &token_cache,
                                &chat_id_delivery,
                                &running_notice_text,
                            )
                            .await;
                            timeout_logged = true;
                        }
                    }
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
            };
            if !resp.status().is_success() {
                let status = resp.status();
                let body_preview = resp.text().await.unwrap_or_default();
                let error =
                    feishu_provider_http_error("query_task", status.as_u16(), &body_preview);
                let decoded =
                    claw_core::channel_provider_error::ChannelProviderError::decode(&error);
                debug!(
                    "feishud: poll http error task_id={} error_code={} diagnostic_id={}",
                    task_id,
                    decoded
                        .as_ref()
                        .map(|value| value.error_code.as_str())
                        .unwrap_or("channel.provider.unknown"),
                    decoded
                        .as_ref()
                        .map(|value| value.diagnostic_id.as_str())
                        .unwrap_or("none")
                );
                if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                    if !timeout_logged {
                        warn!("feishud: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=http status={} (continue_polling=true)", task_id, started.elapsed().as_secs(), delivery_timeout_secs, last_seen_status, status);
                        let _ = send_feishu_text(
                            &config,
                            &client,
                            &token_cache,
                            &chat_id_delivery,
                            &running_notice_text,
                        )
                        .await;
                        timeout_logged = true;
                    }
                }
                tokio::time::sleep(poll_interval).await;
                continue;
            }
            let body: ApiResponse<TaskQueryResponse> = match resp.json().await {
                Ok(b) => b,
                Err(e) => {
                    debug!("feishud: poll parse failed task_id={} err={}", task_id, e);
                    if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                        if !timeout_logged {
                            warn!("feishud: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=parse_failed (continue_polling=true)", task_id, started.elapsed().as_secs(), delivery_timeout_secs, last_seen_status);
                            let _ = send_feishu_text(
                                &config,
                                &client,
                                &token_cache,
                                &chat_id_delivery,
                                &running_notice_text,
                            )
                            .await;
                            timeout_logged = true;
                        }
                    }
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
            };
            let Some(ref task) = body.data else {
                let error = feishu_provider_invalid_response(
                    "query_task",
                    body.error.as_deref().unwrap_or("missing_data"),
                );
                let decoded =
                    claw_core::channel_provider_error::ChannelProviderError::decode(&error);
                debug!(
                    "feishud: poll no data task_id={} ok={} error_code={} diagnostic_id={}",
                    task_id,
                    body.ok,
                    decoded
                        .as_ref()
                        .map(|value| value.error_code.as_str())
                        .unwrap_or("channel.provider.invalid_response"),
                    decoded
                        .as_ref()
                        .map(|value| value.diagnostic_id.as_str())
                        .unwrap_or("none")
                );
                if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                    if !timeout_logged {
                        warn!("feishud: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=no_task_data diagnostic_id={} (continue_polling=true)", task_id, started.elapsed().as_secs(), delivery_timeout_secs, last_seen_status, decoded.as_ref().map(|value| value.diagnostic_id.as_str()).unwrap_or("none"));
                        let _ = send_feishu_text(
                            &config,
                            &client,
                            &token_cache,
                            &chat_id_delivery,
                            &running_notice_text,
                        )
                        .await;
                        timeout_logged = true;
                    }
                }
                tokio::time::sleep(poll_interval).await;
                continue;
            };
            last_seen_status = Some(task.status.clone());
            if task.task_id == task_id {
                if let Some(card) = status_card.as_mut() {
                    card.observe(&config, &client, &token_cache, &chat_id_delivery, task).await;
                }
            }
            let msg_len = task
                .result_json
                .as_ref()
                .and_then(|v| v.get("messages"))
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            let text_len = task
                .result_json
                .as_ref()
                .and_then(|v| v.get("text"))
                .and_then(|v| v.as_str())
                .map(|s| s.len())
                .unwrap_or(0);
            debug!("feishud: poll task_id={} status={:?} result_json={} messages_len={} text_len={} elapsed_secs={}", task_id, task.status, task.result_json.is_some(), msg_len, text_len, started.elapsed().as_secs());
            match task.status {
                TaskStatus::Queued | TaskStatus::Running => {
                    if progress_projection.should_emit_resource_wait_notice(task) {
                        let message = claw_core::channel_i18n::common_text_with_vars_for_locale(
                            &config.feishu.language,
                            "channel.notice.resource_waiting",
                            &[("task_id", task_id.as_str())],
                        );
                        let _ = send_feishu_text(
                            &config,
                            &client,
                            &token_cache,
                            &chat_id_delivery,
                            &message,
                        )
                        .await;
                        timeout_logged = true;
                    }
                    if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                        if !timeout_logged {
                            warn!("feishud: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} (continue_polling=true)", task_id, started.elapsed().as_secs(), delivery_timeout_secs, last_seen_status);
                            let _ = send_feishu_text(
                                &config,
                                &client,
                                &token_cache,
                                &chat_id_delivery,
                                &running_notice_text,
                            )
                            .await;
                            timeout_logged = true;
                        }
                    }
                    tokio::time::sleep(poll_interval).await;
                    continue;
                }
                TaskStatus::Succeeded
                | TaskStatus::Failed
                | TaskStatus::Canceled
                | TaskStatus::Timeout => {
                    progress_projection.mark_terminal();
                    if request_unified_terminal_delivery(
                        "feishud",
                        &core_client,
                        &clawd_base,
                        &task_id,
                        user_key_poll.as_deref(),
                        timeout_logged,
                    )
                    .await
                    {
                        diagnostics.last_delivery.store(
                            channel_events::now(),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                    break;
                }
            }
        }
    });
    true
}

async fn request_unified_terminal_delivery(
    daemon: &str,
    core_client: &Client,
    clawd_base: &str,
    task_id: &str,
    user_key: Option<&str>,
    background: bool,
) -> bool {
    let Some(user_key) = user_key.map(str::trim).filter(|value| !value.is_empty()) else {
        warn!(
            "{}: terminal delivery missing bound key task_id={}",
            daemon, task_id
        );
        return false;
    };
    let source = if background {
        claw_core::channel_delivery::ChannelDeliverySource::BackgroundCompletion
    } else {
        claw_core::channel_delivery::ChannelDeliverySource::ImmediateDaemon
    };
    match claw_core::channel_delivery_client::request_task_delivery_until_settled(
        core_client,
        clawd_base,
        task_id,
        user_key,
        source,
    )
    .await
    {
        Ok(result) if result.accepted => {
            info!("{}: unified terminal delivery accepted task_id={} status={:?}", daemon, task_id, result.status);
            return result.delivered;
        }
        Ok(result) => warn!(
            "{}: unified terminal delivery not accepted task_id={} status={:?} error_code={}",
            daemon,
            task_id,
            result.status,
            result.error_code.as_deref().unwrap_or("none")
        ),
        Err(error) => warn!(
            "{}: unified terminal delivery request failed task_id={} error={}",
            daemon, task_id, error
        ),
    }
    false
}

fn validate_webhook_security(section: &FeishuSection) -> anyhow::Result<()> {
    if section.encrypt_key.trim().is_empty() {
        anyhow::bail!("feishud webhook mode requires encrypt_key for signed event delivery");
    }
    Ok(())
}

async fn callback_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let now_seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let body_json = match webhook::decode(
        &headers,
        &body,
        &state.config.feishu.encrypt_key,
        &state.config.feishu.verification_token,
        now_seconds,
    ) {
        Ok(webhook::WebhookBody::Challenge(challenge)) => {
            return Json(json!({ "challenge": challenge })).into_response();
        }
        Ok(webhook::WebhookBody::Event(event)) => event,
        Err(error) => {
            let (status, code) = error.response();
            warn!("feishud: callback rejected error_code={code}");
            return (status, Json(json!({ "error": code }))).into_response();
        }
    };

    let provider_nonce = headers
        .get("x-lark-request-nonce")
        .and_then(|value| value.to_str().ok());
    let provider_timestamp = headers
        .get("x-lark-request-timestamp")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    // Keep admission tied to the authenticated event rather than its
    // transport encryption envelope, which can change on retransmission.
    let event_bytes = body_json.to_string();
    if let Err(error) = admit_and_dispatch_event(
        state,
        body_json,
        event_bytes.as_bytes(),
        provider_nonce,
        provider_timestamp,
    )
    .await
    {
        warn!("feishud: event admission failed error={}", error);
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "event_admission_unavailable" })),
        )
            .into_response();
    }
    Json(json!({})).into_response()
}

/// 下载消息内资源（图片 / 文件 / 音视频均走此接口，`type` 为 `image` 或 `file`）。
async fn download_feishu_message_resource(
    client: &Client,
    api_base: &str,
    token: &str,
    message_id: &str,
    resource_key: &str,
    query_type: &str,
    local_path: &std::path::Path,
    max_bytes: u64,
) -> Result<u64, FeishuMediaDownloadError> {
    let base = api_base.trim_end_matches('/');
    let mid = urlencoding::encode(message_id);
    let key = urlencoding::encode(resource_key);
    let url = format!(
        "{}/open-apis/im/v1/messages/{}/resources/{}?type={}",
        base, mid, key, query_type
    );
    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {}", token))
        .send()
        .await
        .map_err(FeishuMediaDownloadError::Request)?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(FeishuMediaDownloadError::Provider(
            feishu_provider_http_error("download_media", status.as_u16(), &text),
        ));
    }
    claw_core::channel_media_download::persist_bounded_response(resp, local_path, max_bytes)
        .await
        .map_err(FeishuMediaDownloadError::Storage)
}

#[derive(Debug)]
enum FeishuMediaDownloadError {
    Request(reqwest::Error),
    Provider(String),
    Storage(claw_core::channel_media_download::ChannelMediaDownloadError),
}

impl std::fmt::Display for FeishuMediaDownloadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(error) => {
                write!(formatter, "feishu_media_download_request_failed:{error}")
            }
            Self::Provider(error) => formatter.write_str(error),
            Self::Storage(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for FeishuMediaDownloadError {}

async fn get_tenant_access_token(
    config: &FeishuSection,
    client: &Client,
    cache: &OpenPlatformTokenCache,
) -> Result<String, String> {
    let now_secs = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map(|d| d.as_secs())
        .unwrap_or(0);
    cache
        .token_or_refresh(now_secs, || async {
            let url = format!(
                "{}/open-apis/auth/v3/tenant_access_token/internal",
                config.api_base_url.trim_end_matches('/')
            );
            let body = json!({
                "app_id": config.app_id,
                "app_secret": config.app_secret
            });
            let resp = client.post(url).json(&body).send().await.map_err(|error| {
                feishu_transport_error(
                    "auth_token",
                    ChannelProviderTransportKind::Request,
                    &error.to_string(),
                )
            })?;
            if !resp.status().is_success() {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                return Err(feishu_provider_http_error(
                    "auth_token",
                    status.as_u16(),
                    &text,
                ));
            }
            #[derive(Deserialize)]
            struct TokenResp {
                tenant_access_token: Option<String>,
                expire: Option<u64>,
            }
            let data: TokenResp = resp.json().await.map_err(|_| {
                feishu_provider_invalid_response("auth_token", "token_response_json_invalid")
            })?;
            let token = data.tenant_access_token.ok_or_else(|| {
                feishu_provider_invalid_response("auth_token", "tenant_access_token_missing")
            })?;
            let expire = data.expire.unwrap_or(7200);
            info!(
                "feishud: tenant_access_token refreshed expires_in={}",
                expire
            );
            Ok((token, expire))
        })
        .await
}

async fn send_feishu_text(
    config: &FeishuConfig,
    client: &Client,
    token_cache: &OpenPlatformTokenCache,
    receive_id: &str,
    text: &str,
) -> Result<String, String> {
    let token = get_tenant_access_token(&config.feishu, client, token_cache).await?;
    let url = format!(
        "{}/open-apis/im/v1/messages?receive_id_type=chat_id",
        config.feishu.api_base_url.trim_end_matches('/')
    );
    let content = json!({ "text": text }).to_string();
    validate_open_platform_content(OpenPlatformMessageType::Text, &content)
        .map_err(|error| feishu_content_error("send_text", error))?;
    let body = json!({
        "receive_id": receive_id,
        "msg_type": "text",
        "content": content
    });
    process_open_platform_rate_limiter()
        .acquire(OpenPlatformRegion::Feishu, receive_id)
        .await;
    let resp = client
        .post(url)
        .header("Authorization", format!("Bearer {}", token))
        .json(&body)
        .send()
        .await
        .map_err(|error| {
            feishu_transport_error(
                "send_text",
                ChannelProviderTransportKind::Request,
                &error.to_string(),
            )
        })?;
    let status = resp.status().as_u16();
    let response_body = resp.text().await.unwrap_or_default();
    let message_id = claw_core::channel_open_platform::open_platform_message_id(
        OpenPlatformRegion::Feishu,
        "send_text",
        status,
        &response_body,
    )
    .map_err(|error| error.to_string())?;
    info!(
        "feishud: send success receive_id={} text_len={}",
        receive_id,
        text.len()
    );
    Ok(message_id)
}

/// 长连接模式：使用 open-lark 连飞书收事件，重连带退避。
fn build_feishu_long_connection_config(
    section: &FeishuSection,
) -> Arc<open_lark::core::config::Config> {
    Arc::new(
        open_lark::core::config::Config::builder()
            .app_id(&section.app_id)
            .app_secret(&section.app_secret)
            .base_url(section.api_base_url.trim_end_matches('/'))
            .app_type(open_lark::core::constants::AppType::SelfBuild)
            .enable_token_cache(true)
            .build(),
    )
}

async fn run_long_connection_loop(state: AppState) -> anyhow::Result<()> {
    use open_lark::client::ws_client::LarkWsClient;
    use open_lark::event::dispatcher::EventDispatcherHandler;

    let app_id = state.config.feishu.app_id.clone();
    let app_secret = state.config.feishu.app_secret.clone();
    let api_base_url = state
        .config
        .feishu
        .api_base_url
        .trim_end_matches('/')
        .to_string();
    if app_id.is_empty() || app_secret.is_empty() {
        anyhow::bail!("feishud long_connection mode requires app_id and app_secret");
    }

    let lark_config = build_feishu_long_connection_config(&state.config.feishu);

    let inbox = Arc::new(event_inbox::EventInbox::open(
        &state.workspace_root,
        &app_id,
    )?);
    tokio::spawn(event_inbox::drain(state.clone(), inbox.clone()));
    let mut backoff_secs = 5u64;
    const MAX_BACKOFF_SECS: u64 = 300;

    loop {
        info!(
            "feishud: long connection starting (app_id={} base={})",
            app_id, api_base_url
        );
        let mut handler = EventDispatcherHandler::builder()
            .register_p2_im_message_receive_v1_raw({
                let inbox = inbox.clone();
                move |payload: &[u8]| inbox.enqueue_provider_payload(payload)
            })
            .map_err(|e| anyhow::anyhow!("register_p2_im_message_receive_v1_raw: {}", e))?;
        for event in channel_events::subscriptions(&state.config.feishu) {
            let inbox = inbox.clone();
            handler = handler.register_p2_raw(event, move |payload| inbox.enqueue_provider_payload(payload))
                .map_err(anyhow::Error::msg)?;
        }
        if state.config.feishu.task_status_cards && state.config.feishu.task_card_actions {
            let inbox = inbox.clone();
            handler = handler.register_p2_raw(card_actions::EVENT_TYPE, move |payload| inbox.enqueue_provider_payload(payload))
                .map_err(anyhow::Error::msg)?;
        }

        use std::sync::atomic::Ordering::Relaxed;
        let connected = &state.diagnostics.connected;
        let result = LarkWsClient::open_on_connected(lark_config.clone(), handler.build(), || {
            connected.store(true, Relaxed);
        }).await;
        connected.store(false, Relaxed);
        match result {
            Ok(()) => {
                warn!("feishud: long connection closed normally, reconnecting");
            }
            Err(e) => {
                warn!(
                    "feishud: long connection error: {}, reconnecting in {}s",
                    e, backoff_secs
                );
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
        backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
    }
}

fn install_tls_crypto_provider() -> anyhow::Result<()> {
    if rustls::crypto::CryptoProvider::get_default().is_some() {
        return Ok(());
    }
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_ok()
        || rustls::crypto::CryptoProvider::get_default().is_some()
    {
        Ok(())
    } else {
        anyhow::bail!("rustls_crypto_provider_install_failed")
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    install_tls_crypto_provider()?;
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info,feishud=debug".to_string()),
        )
        .init();
    let _ = tracing_log::LogTracer::init();

    let config_path = std::env::var("FEISHU_CONFIG_PATH")
        .unwrap_or_else(|_| "configs/channels/feishu.toml".to_string());
    let mut config: FeishuConfig = {
        let raw = std::fs::read_to_string(&config_path)
            .map_err(|e| anyhow::anyhow!("read config {}: {}", config_path, e))?;
        toml::from_str(&raw).map_err(|e| anyhow::anyhow!("parse config: {}", e))?
    };
    apply_env_overrides(&mut config);
    config.feishu.i18n_path = resolve_i18n_path(&config.feishu.language, &config.feishu.i18n_path);

    if !config.feishu.enabled {
        tracing::info!("feishud: disabled in config, exiting");
        return Ok(());
    }

    let client = Client::builder()
        .timeout(Duration::from_secs(config.feishu.request_timeout_seconds))
        .build()?;
    let core_client = claw_core::channel_http::core_api_client_builder()
        .timeout(Duration::from_secs(config.feishu.request_timeout_seconds))
        .build()?;

    let workspace_root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let state = AppState {
        config: config.clone(),
        client: client.clone(),
        core_client,
        token_cache: Arc::new(OpenPlatformTokenCache::default()),
        bot_open_id: Arc::default(),
        diagnostics: Arc::default(),
        workspace_root,
        pending_key_bind_by_chat: Arc::new(Mutex::new(HashSet::new())),
    };

    match config.feishu.mode {
        FeishuMode::Webhook => {
            validate_webhook_security(&config.feishu)?;
            let app = Router::new()
                .route("/", post(callback_handler))
                .route("/v1/internal/channel/feishu/status", post(channel_events::status))
                .with_state(state);
            let listen = config
                .feishu
                .listen
                .parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("listen address {}: {}", config.feishu.listen, e))?;
            info!(
                "feishud: mode=webhook listening on {} (Feishu app bot callback)",
                listen
            );
            axum::serve(tokio::net::TcpListener::bind(listen).await?, app).await?;
        }
        FeishuMode::LongConnection => {
            let listen = config
                .feishu
                .listen
                .parse::<std::net::SocketAddr>()
                .map_err(|e| anyhow::anyhow!("listen address {}: {}", config.feishu.listen, e))?;
            let health_app = Router::new()
                .route("/health", get(|| async { "ok" }))
                .route("/v1/internal/channel/feishu/status", post(channel_events::status))
                .with_state(state.clone());
            let listener = tokio::net::TcpListener::bind(listen).await?;
            tokio::spawn(async move {
                if let Err(err) = axum::serve(listener, health_app).await {
                    tracing::warn!("feishud: health server exited err={}", err);
                }
            });
            info!(
                "feishud: mode=long_connection health check on {} (GET /health)",
                listen
            );
            run_long_connection_loop(state).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
