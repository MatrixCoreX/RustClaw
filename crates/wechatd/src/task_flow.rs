use super::*;
use claw_core::types::TaskExecutionState;

const WECHAT_TASK_FAILED_FALLBACK_ERROR_KEY: &str = "wechat.msg.task_failed_fallback_error";
const WECHAT_REQUEST_TIMEOUT_RETRY_LATER_KEY: &str = "wechat.msg.request_timeout_retry_later";
const WECHAT_TASK_REQUIRES_ATTENTION_KEY: &str = "wechat.msg.task_requires_attention";
const WECHAT_SKILL_PROGRESS_KB_KEY: &str = "wechat.msg.skill_progress_kb";
const WECHAT_SKILL_PROGRESS_PACKAGE_KEY: &str = "wechat.msg.skill_progress_package";

#[derive(Clone)]
pub(super) struct WechatAccountSnapshot {
    pub(super) account_id: String,
    pub(super) base_url: String,
    pub(super) token: String,
}

#[derive(Clone)]
pub(super) struct PinnedWechatTaskContext {
    pub(super) account: WechatAccountSnapshot,
    pub(super) scope: WechatConversationScope,
    pub(super) context_token: String,
    pub(super) typing_ticket: Option<String>,
    pub(super) run_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WechatTaskTerminalKind {
    Succeeded,
    Failed,
    Canceled,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WechatTaskPollDisposition {
    Continue,
    DeliverTerminal,
    RequiresAttention,
}

fn wechat_task_poll_disposition(task: &TaskQueryResponse) -> WechatTaskPollDisposition {
    if wechat_task_terminal_kind(task.status.clone()).is_some() {
        return WechatTaskPollDisposition::DeliverTerminal;
    }
    let lifecycle_requires_attention = matches!(
        task.lifecycle
            .as_ref()
            .and_then(|lifecycle| lifecycle.get("state"))
            .and_then(Value::as_str),
        Some("needs_user" | "failed" | "cancelled" | "canceled")
    );
    if lifecycle_requires_attention
        || matches!(
            task.execution_state,
            Some(
                TaskExecutionState::NeedsConfirmation
                    | TaskExecutionState::Blocked
                    | TaskExecutionState::Cancelled
                    | TaskExecutionState::Failed
                    | TaskExecutionState::Completed
            )
        )
    {
        WechatTaskPollDisposition::RequiresAttention
    } else {
        WechatTaskPollDisposition::Continue
    }
}

pub(super) fn wechat_inbound_idempotency_key(
    account_id: &str,
    provider_message_id: &str,
) -> String {
    format!(
        "wechat_ilink:{}:{}:{}",
        account_id.len(),
        account_id,
        provider_message_id
    )
}

pub(super) fn wechat_task_terminal_kind(status: TaskStatus) -> Option<WechatTaskTerminalKind> {
    match status {
        TaskStatus::Queued | TaskStatus::Running => None,
        TaskStatus::Succeeded => Some(WechatTaskTerminalKind::Succeeded),
        TaskStatus::Failed => Some(WechatTaskTerminalKind::Failed),
        TaskStatus::Canceled => Some(WechatTaskTerminalKind::Canceled),
        TaskStatus::Timeout => Some(WechatTaskTerminalKind::Timeout),
    }
}

pub(super) async fn pin_inbound_task_context(
    state: &State,
    peer_id: &str,
    inbound_context_token: Option<&str>,
) -> Option<PinnedWechatTaskContext> {
    // The provider issues this token per inbound message. A task must never
    // borrow a later or older token from the cache when the inbound token is
    // absent.
    let context_token = normalized_context_token(inbound_context_token)?.to_string();
    let account = {
        let session = state.session.read().await;
        WechatAccountSnapshot {
            account_id: session_account_id(session.as_ref()),
            base_url: session_base_url(&state.config, session.as_ref()),
            token: session_token(&state.config, session.as_ref())?,
        }
    };
    let scope = WechatConversationScope::wechat_ilink(&account.account_id, peer_id).ok()?;
    let context_key = scope.storage_key();
    let mut context_tokens = state.context_tokens.write().await;
    claw_core::bounded_cache::prepare_hash_map_insert(
        &mut context_tokens,
        &context_key,
        CHANNEL_RUNTIME_CACHE_MAX_ENTRIES,
    );
    context_tokens.insert(context_key, context_token.clone());
    drop(context_tokens);
    let typing_ticket = {
        let mut manager = state.config_cache.lock().await;
        manager
            .typing_ticket_for_user(
                &state.client,
                &state.config,
                &account.base_url,
                &account.token,
                &scope,
                peer_id,
                Some(&context_token),
            )
            .await
    };
    Some(PinnedWechatTaskContext {
        account,
        scope,
        context_token,
        typing_ticket: (!typing_ticket.trim().is_empty()).then_some(typing_ticket),
        run_id: wechat_ilink::new_wechat_client_id("run"),
    })
}

pub(super) fn skill_progress_message(
    task: &TaskQueryResponse,
    config: &WechatSection,
) -> Option<(u64, String)> {
    let event = task.skill_progress.as_ref()?;
    let seq = event.get("seq")?.as_u64()?;
    let payload = event.get("payload")?;
    if payload.get("source").and_then(Value::as_str) != Some("skill_progress")
        || payload.get("data_only").and_then(Value::as_bool) != Some(true)
    {
        return None;
    }
    let detail_key = payload
        .pointer("/frame/detail_key")
        .and_then(Value::as_str)?;
    if payload
        .pointer("/frame/params/notification_delivery")
        .and_then(Value::as_str)
        == Some("runtime")
    {
        return None;
    }
    let message_key = match detail_key {
        // Media stages may only project a model-authored task-plan title. The
        // frame itself remains machine data and is never translated here.
        detail_key if detail_key.starts_with("media_download.") => {
            let step_id = payload
                .pointer("/frame/params/step_id")
                .and_then(Value::as_str)?;
            return model_authored_plan_step_title(task, step_id).map(|title| (seq, title));
        }
        "skill_dispatch.queue.started" | "skill_dispatch.queue.waiting" => return None,
        "kb.operation.starting" => WECHAT_SKILL_PROGRESS_KB_KEY,
        "package_manager.operation.starting" => WECHAT_SKILL_PROGRESS_PACKAGE_KEY,
        _ => return None,
    };
    Some((seq, wechat_t(config, message_key)))
}

fn model_authored_plan_step_title(task: &TaskQueryResponse, step_id: &str) -> Option<String> {
    let plan = task.task_plan.as_ref()?;
    if plan.get("source").and_then(Value::as_str) != Some("task_plan")
        || plan.get("status").and_then(Value::as_str) != Some("ok")
        || plan.get("data_only").and_then(Value::as_bool) != Some(true)
        || plan.get("render_owner").and_then(Value::as_str) != Some("ui_cli_channel_projection")
    {
        return None;
    }
    let title = plan
        .get("steps")?
        .as_array()?
        .iter()
        .find(|step| step.get("step_id").and_then(Value::as_str) == Some(step_id))?
        .get("title")?
        .as_str()?
        .trim();
    (!title.is_empty() && title.chars().count() <= 512).then(|| title.to_string())
}

/// Refresh `ilink/bot/sendtyping` while clawd runs (`keepaliveIntervalMs` ≈ 5s in OpenClaw weixin).
pub(super) struct WechatTypingHeartbeat {
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join_handle: Option<tokio::task::JoinHandle<()>>,
}

impl WechatTypingHeartbeat {
    pub(super) fn start(
        client: Client,
        section: WechatSection,
        base_url: String,
        token: String,
        to_user_id: String,
        typing_ticket: String,
        interval: Duration,
    ) -> Self {
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let join_handle = tokio::spawn(async move {
            loop {
                let _ = ilink::send_typing_once(
                    &client,
                    &section,
                    &base_url,
                    &token,
                    &to_user_id,
                    &typing_ticket,
                    TYPING_STATUS_TYPING,
                )
                .await;
                tokio::select! {
                    _ = tokio::time::sleep(interval) => {}
                    _ = &mut stop_rx => {
                        let _ = ilink::send_typing_once(
                            &client,
                            &section,
                            &base_url,
                            &token,
                            &to_user_id,
                            &typing_ticket,
                            TYPING_STATUS_CANCEL,
                        )
                        .await;
                        break;
                    }
                }
            }
        });
        Self {
            stop_tx: Some(stop_tx),
            join_handle: Some(join_handle),
        }
    }

    fn stop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }

    pub(super) async fn finish(&mut self) {
        self.stop();
        let Some(mut handle) = self.join_handle.take() else {
            return;
        };
        if tokio::time::timeout(Duration::from_secs(10), &mut handle)
            .await
            .is_err()
        {
            handle.abort();
        }
    }
}

impl Drop for WechatTypingHeartbeat {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) async fn start_typing_heartbeat_for_peer(
    state: &State,
    context: &PinnedWechatTaskContext,
) -> Option<WechatTypingHeartbeat> {
    let ticket = context
        .typing_ticket
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())?
        .to_string();
    let interval = Duration::from_secs(state.config.typing_refresh_interval_secs.max(1));
    Some(WechatTypingHeartbeat::start(
        state.client.clone(),
        state.config.clone(),
        context.account.base_url.clone(),
        context.account.token.clone(),
        context.scope.peer_id().to_string(),
        ticket,
        interval,
    ))
}

pub(super) async fn send_generating_message_state(
    state: &State,
    context: &PinnedWechatTaskContext,
) -> Result<(), String> {
    let body = WechatSendMessageRequest::generating(
        context.scope.peer_id(),
        &context.context_token,
        wechat_ilink::new_wechat_client_id("generating"),
        context.run_id.clone(),
        WECHATD_CHANNEL_VERSION,
    )?;
    ilink::post_json(
        &state.client,
        &state.config,
        &context.account.base_url,
        &context.account.token,
        "ilink/bot/sendmessage",
        &body,
        state.config.request_timeout_seconds.max(1) * 1_000,
    )
    .await
    .map(|_| ())
}

async fn finish_typing_heartbeat(heartbeat: &mut Option<WechatTypingHeartbeat>) {
    if let Some(heartbeat) = heartbeat.as_mut() {
        heartbeat.finish().await;
    }
    *heartbeat = None;
}

async fn deliver_pinned_terminal_text(
    state: &State,
    context: &PinnedWechatTaskContext,
    text: &str,
) {
    if let Err(error) = send_text_message(
        &state.client,
        &state.config,
        &context.account.base_url,
        &context.account.token,
        context.scope.peer_id(),
        Some(&context.context_token),
        Some(&context.run_id),
        text,
    )
    .await
    {
        warn!("wechatd: terminal text delivery failed err={}", error);
    }
}

async fn deliver_pinned_progress_text(
    state: &State,
    context: &PinnedWechatTaskContext,
    text: &str,
) {
    let body = match WechatSendMessageRequest::generating_with_item(
        context.scope.peer_id(),
        &context.context_token,
        wechat_ilink::new_wechat_client_id("progress"),
        context.run_id.clone(),
        match WechatMessageItem::text(text) {
            Ok(item) => item,
            Err(error) => {
                warn!("wechatd: progress item rejected err={}", error);
                return;
            }
        },
        WECHATD_CHANNEL_VERSION,
    ) {
        Ok(body) => body,
        Err(error) => {
            warn!("wechatd: progress envelope rejected err={}", error);
            return;
        }
    };
    if let Err(error) = ilink::post_json(
        &state.client,
        &state.config,
        &context.account.base_url,
        &context.account.token,
        "ilink/bot/sendmessage",
        &body,
        state.config.request_timeout_seconds.max(1) * 1_000,
    )
    .await
    {
        warn!("wechatd: progress delivery failed err={}", error);
    }
}

async fn finalize_submit_failure(
    state: &State,
    context: &PinnedWechatTaskContext,
    heartbeat: &mut Option<WechatTypingHeartbeat>,
) {
    finish_typing_heartbeat(heartbeat).await;
    let text = wechat_t(&state.config, WECHAT_TASK_FAILED_FALLBACK_ERROR_KEY);
    deliver_pinned_terminal_text(state, context, &text).await;
}

pub(super) async fn submit_wechat_task_with_payload(
    state: State,
    context: PinnedWechatTaskContext,
    user_key: Option<String>,
    kind: TaskKind,
    mut payload: Value,
    provider_message_id: Option<String>,
    existing_task_id: Option<String>,
    durable_handoff: Option<tokio::sync::oneshot::Sender<()>>,
) {
    let from_user_id = context.scope.peer_id().to_string();
    let context_token = context.context_token.clone();
    let scoped_chat_id = context.scope.storage_key();
    if let Some(obj) = payload.as_object_mut() {
        obj.entry("channel")
            .or_insert(Value::String("wechat".to_string()));
        obj.insert(
            "context_token".to_string(),
            Value::String(context_token.clone()),
        );
        obj.insert(
            "channel_account_id".to_string(),
            Value::String(context.account.account_id.clone()),
        );
    }
    let submit_req = SubmitTaskRequest {
        user_id: Some(stable_i64_from_string(&from_user_id)),
        chat_id: Some(stable_i64_from_string(&scoped_chat_id)),
        user_key: user_key.clone(),
        channel: Some(ChannelKind::Wechat),
        external_user_id: Some(from_user_id.clone()),
        external_chat_id: Some(scoped_chat_id.clone()),
        ingress: Some({
            let mut ingress = claw_core::channel_ingress::ChannelIngressEnvelope::new(
                ChannelKind::Wechat,
                "wechat_ilink",
            )
            .with_account_id(context.account.account_id.clone())
            .with_external_ids(from_user_id.clone(), scoped_chat_id)
            .with_reply_target(claw_core::channel_ingress::ChannelReplyTarget::user(
                from_user_id.clone(),
            ))
            .with_locale(state.config.language.clone())
            .with_context_token(context_token.clone());
            if let Some(message_id) = provider_message_id.as_deref() {
                ingress = ingress.with_message_id(message_id.to_string());
            }
            if let Some(attachments) = payload.get("attachments").and_then(Value::as_array) {
                ingress
                    .attachments
                    .extend(attachments.iter().filter_map(|attachment| {
                        serde_json::from_value::<
                        claw_core::channel_ingress::ChannelIngressAttachment,
                    >(attachment.clone())
                    .ok()
                    }));
            }
            ingress
        }),
        idempotency_key: provider_message_id.as_deref().map(|message_id| {
            wechat_inbound_idempotency_key(&context.account.account_id, message_id)
        }),
        kind,
        payload,
    };
    let mut typing_heartbeat = start_typing_heartbeat_for_peer(&state, &context).await;
    if let Err(error) = send_generating_message_state(&state, &context).await {
        warn!("wechatd: generating state delivery failed err={}", error);
    }
    if existing_task_id.is_none() {
        if let Err(error) = claw_core::channel_workspace::stage_received_attachments(
            &state.core_client, &state.config.clawd_base_url, &submit_req,
        ).await {
            tracing::warn!(%error, "could not prepare incoming attachments");
            finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
            return;
        }
    }
    let (task_id, owns_terminal_delivery) = if let Some(task_id) = existing_task_id {
        (task_id, true)
    } else if matches!(submit_req.kind, TaskKind::Ask)
        && provider_message_id.is_some()
        && (submit_req
            .payload
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty())
            || submit_req
                .ingress
                .as_ref()
                .is_some_and(|ingress| !ingress.attachments.is_empty()))
    {
        let text = submit_req
            .payload
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let message_id = provider_message_id.as_deref().unwrap_or_default();
        let request = ConversationInputClientTaskRequest::channel_text(
            submit_req,
            wechat_inbound_idempotency_key(&context.account.account_id, message_id),
            context.scope.storage_key(),
            "main",
            ChannelKind::Wechat,
            context.account.account_id.clone(),
            text,
            ConversationInputSource {
                provider_message_id: Some(message_id.to_string()),
                reply_to_message_id: None,
                received_at_ts: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .ok()
                    .map(|value| value.as_secs()),
            },
        );
        let submit_url = format!(
            "{}/v1/conversation-inputs/client-task",
            state.config.clawd_base_url.trim_end_matches('/')
        );
        let mut builder = state.core_client.post(&submit_url).json(&request);
        if let Some(key) = user_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
        {
            builder = builder.header(claw_core::product_identity::AUTH_KEY_HEADER, key);
        }
        let submit_resp = match builder.send().await {
            Ok(resp) => resp,
            Err(err) => {
                warn!("wechatd: conversation input submit failed err={}", err);
                finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
                return;
            }
        };
        if !submit_resp.status().is_success() {
            let status = submit_resp.status();
            let body = submit_resp.text().await.unwrap_or_default();
            let error = claw_core::channel_provider_error::ChannelProviderError::from_http_response(
                "wechat_ilink",
                "submit_conversation_input",
                status.as_u16(),
                &body,
            );
            warn!(
                "wechatd: conversation input submit failed error_code={} diagnostic_id={}",
                error.error_code, error.diagnostic_id
            );
            finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
            return;
        }
        let submit_body: ApiResponse<ConversationInputClientTaskReceipt> =
            match submit_resp.json().await {
                Ok(body) => body,
                Err(err) => {
                    warn!(
                        "wechatd: conversation input response parse failed err={}",
                        err
                    );
                    finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
                    return;
                }
            };
        let Some(data) = submit_body.data else {
            warn!("wechatd: conversation input response missing receipt");
            finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
            return;
        };
        let Some(task_id) = data.input.target_task_id else {
            if let Some(durable_handoff) = durable_handoff {
                let _ = durable_handoff.send(());
            }
            finish_typing_heartbeat(&mut typing_heartbeat).await;
            return;
        };
        (
            task_id.to_string(),
            data.handoff_state == ConversationInputTaskHandoffState::TaskCreated,
        )
    } else {
        let submit_url = format!(
            "{}/v1/tasks",
            state.config.clawd_base_url.trim_end_matches('/')
        );
        let submit_resp = match state
            .core_client
            .post(&submit_url)
            .json(&submit_req)
            .send()
            .await
        {
            Ok(resp) => resp,
            Err(err) => {
                warn!("wechatd: task submit failed err={}", err);
                finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
                return;
            }
        };
        if !submit_resp.status().is_success() {
            let status = submit_resp.status();
            let body = submit_resp.text().await.unwrap_or_default();
            let error = claw_core::channel_provider_error::ChannelProviderError::from_http_response(
                "wechat_ilink",
                "submit_task",
                status.as_u16(),
                &body,
            );
            warn!(
                "wechatd: task submit failed error_code={} diagnostic_id={}",
                error.error_code, error.diagnostic_id
            );
            finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
            return;
        }
        let submit_body: ApiResponse<SubmitTaskResponse> = match submit_resp.json().await {
            Ok(body) => body,
            Err(err) => {
                warn!("wechatd: task submit parse failed err={}", err);
                finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
                return;
            }
        };
        let Some(task_data) = submit_body.data else {
            warn!("wechatd: task submit missing task_id");
            finalize_submit_failure(&state, &context, &mut typing_heartbeat).await;
            return;
        };
        (task_data.task_id.to_string(), true)
    };
    if let Some(durable_handoff) = durable_handoff {
        let _ = durable_handoff.send(());
    }
    if !owns_terminal_delivery {
        finish_typing_heartbeat(&mut typing_heartbeat).await;
        return;
    }
    let started = std::time::Instant::now();
    let delivery_timeout_secs = state.config.task_delivery_timeout_seconds.max(1);
    let poll_interval = Duration::from_millis(1500);
    let running_notice_text = wechat_t_with(
        &state.config,
        WECHAT_REQUEST_TIMEOUT_RETRY_LATER_KEY,
        &[("task_id", &task_id)],
    );
    let mut timeout_notice_sent = false;
    let mut last_skill_progress_seq = 0_u64;
    let mut last_seen_status: Option<TaskStatus> = None;
    let mut progress_projection =
        claw_core::channel_progress::ChannelProgressProjectionState::default();
    loop {
        let url = format!(
            "{}/v1/tasks/{}?view=progress",
            state.config.clawd_base_url.trim_end_matches('/'),
            task_id
        );
        let mut req = state.core_client.get(&url);
        if let Some(ref key) = user_key {
            let k = key.trim();
            if !k.is_empty() {
                req = req.header("X-Agent-Key", k);
            }
        }
        let resp = match req.send().await {
            Ok(resp) => resp,
            Err(err) => {
                if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                    if !timeout_notice_sent {
                        warn!(
                            "wechatd: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=poll_failed (continue_polling=true) err={}",
                            task_id,
                            started.elapsed().as_secs(),
                            delivery_timeout_secs,
                            last_seen_status,
                            err
                        );
                        deliver_pinned_progress_text(&state, &context, &running_notice_text).await;
                        timeout_notice_sent = true;
                    }
                }
                tokio::time::sleep(poll_interval).await;
                continue;
            }
        };
        if !resp.status().is_success() {
            if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                if !timeout_notice_sent {
                    warn!(
                        "wechatd: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=http_status (continue_polling=true) status={}",
                        task_id,
                        started.elapsed().as_secs(),
                        delivery_timeout_secs,
                        last_seen_status,
                        resp.status()
                    );
                    deliver_pinned_progress_text(&state, &context, &running_notice_text).await;
                    timeout_notice_sent = true;
                }
            }
            tokio::time::sleep(poll_interval).await;
            continue;
        }
        let body: ApiResponse<TaskQueryResponse> = match resp.json().await {
            Ok(body) => body,
            Err(err) => {
                warn!("wechatd: poll task parse failed err={}", err);
                if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                    if !timeout_notice_sent {
                        warn!(
                            "wechatd: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=parse_failed (continue_polling=true)",
                            task_id,
                            started.elapsed().as_secs(),
                            delivery_timeout_secs,
                            last_seen_status
                        );
                        deliver_pinned_progress_text(&state, &context, &running_notice_text).await;
                        timeout_notice_sent = true;
                    }
                }
                tokio::time::sleep(poll_interval).await;
                continue;
            }
        };
        let Some(task) = body.data else {
            if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                if !timeout_notice_sent {
                    warn!(
                        "wechatd: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} reason=no_task_data (continue_polling=true)",
                        task_id,
                        started.elapsed().as_secs(),
                        delivery_timeout_secs,
                        last_seen_status
                    );
                    deliver_pinned_progress_text(&state, &context, &running_notice_text).await;
                    timeout_notice_sent = true;
                }
            }
            tokio::time::sleep(poll_interval).await;
            continue;
        };
        last_seen_status = Some(task.status.clone());
        match wechat_task_poll_disposition(&task) {
            WechatTaskPollDisposition::Continue => {
                if progress_projection.should_emit_resource_wait_notice(&task) {
                    let message = claw_core::channel_i18n::common_text_with_vars_for_locale(
                        &state.config.language,
                        "channel.notice.resource_waiting",
                        &[("task_id", task_id.as_str())],
                    );
                    deliver_pinned_progress_text(&state, &context, &message).await;
                    timeout_notice_sent = true;
                }
                if let Some((seq, message)) = skill_progress_message(&task, &state.config) {
                    if seq > last_skill_progress_seq {
                        last_skill_progress_seq = seq;
                        if !timeout_notice_sent
                            && started.elapsed() >= Duration::from_secs(delivery_timeout_secs)
                        {
                            deliver_pinned_progress_text(&state, &context, &message).await;
                            timeout_notice_sent = true;
                        }
                    }
                }
                if started.elapsed() > Duration::from_secs(delivery_timeout_secs) {
                    if !timeout_notice_sent {
                        warn!(
                            "wechatd: task delivery timeout task_id={} elapsed_secs={} timeout_limit_secs={} last_seen_status={:?} (continue_polling=true)",
                            task_id,
                            started.elapsed().as_secs(),
                            delivery_timeout_secs,
                            last_seen_status
                        );
                        deliver_pinned_progress_text(&state, &context, &running_notice_text).await;
                        timeout_notice_sent = true;
                    }
                }
                tokio::time::sleep(poll_interval).await;
                continue;
            }
            WechatTaskPollDisposition::RequiresAttention => {
                progress_projection.mark_terminal();
                finish_typing_heartbeat(&mut typing_heartbeat).await;
                let attention_text = wechat_t_with(
                    &state.config,
                    WECHAT_TASK_REQUIRES_ATTENTION_KEY,
                    &[("task_id", &task_id)],
                );
                deliver_pinned_terminal_text(&state, &context, &attention_text).await;
                warn!(
                    task_id,
                    execution_state = ?task.execution_state,
                    lifecycle_state = task
                        .lifecycle
                        .as_ref()
                        .and_then(|lifecycle| lifecycle.get("state"))
                        .and_then(|value| value.as_str())
                        .unwrap_or("unknown"),
                    "wechatd: task requires attention; polling stopped"
                );
                break;
            }
            WechatTaskPollDisposition::DeliverTerminal => {
                progress_projection.mark_terminal();
                finish_typing_heartbeat(&mut typing_heartbeat).await;
                request_unified_terminal_delivery(
                    &state,
                    &task_id,
                    user_key.as_deref(),
                    timeout_notice_sent,
                )
                .await;
                break;
            }
        }
    }
}

#[cfg(test)]
#[path = "task_flow_tests.rs"]
mod tests;

async fn request_unified_terminal_delivery(
    state: &State,
    task_id: &str,
    user_key: Option<&str>,
    background: bool,
) {
    let Some(user_key) = user_key.map(str::trim).filter(|value| !value.is_empty()) else {
        warn!("wechatd: terminal delivery missing bound key task_id={task_id}");
        return;
    };
    let source = if background {
        claw_core::channel_delivery::ChannelDeliverySource::BackgroundCompletion
    } else {
        claw_core::channel_delivery::ChannelDeliverySource::ImmediateDaemon
    };
    // The ordinary WeChat client intentionally has a short provider request
    // deadline. A terminal result can include several large artifacts, so using
    // that same client cancels clawd's delivery handler mid-upload and leaves the
    // durable dispatch in `query_required`. Keep only a bounded local connect
    // deadline here; provider requests retain their own operation timeouts and the
    // delivery lease heartbeat remains authoritative for the overall lifetime.
    let delivery_client = match claw_core::channel_http::core_api_client_builder()
        .connect_timeout(Duration::from_secs(10))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            warn!(
                "wechatd: terminal delivery client setup failed task_id={} error={}",
                task_id, error
            );
            return;
        }
    };
    match claw_core::channel_delivery_client::request_task_delivery_until_settled(
        &delivery_client,
        &state.config.clawd_base_url,
        task_id,
        user_key,
        source,
    )
    .await
    {
        Ok(result) if result.accepted => info!(
            "wechatd: unified terminal delivery accepted task_id={} status={:?}",
            task_id, result.status
        ),
        Ok(result) => warn!(
            "wechatd: unified terminal delivery not accepted task_id={} status={:?} error_code={}",
            task_id,
            result.status,
            result.error_code.as_deref().unwrap_or("none")
        ),
        Err(error) => warn!(
            "wechatd: unified terminal delivery request failed task_id={} error={}",
            task_id, error
        ),
    }
}

pub(super) async fn submit_wechat_task_and_reply(
    state: State,
    context: PinnedWechatTaskContext,
    text: String,
    user_key: Option<String>,
    provider_message_id: String,
) -> bool {
    let payload = json!({
        "text": text,
        "channel": "wechat",
        "context_token": context.context_token.clone(),
    });
    let (durable_handoff, accepted) = tokio::sync::oneshot::channel();
    tokio::spawn(submit_wechat_task_with_payload(
        state,
        context,
        user_key,
        TaskKind::Ask,
        payload,
        Some(provider_message_id),
        None,
        Some(durable_handoff),
    ));
    durable_handoff_received(accepted).await
}

async fn durable_handoff_received(accepted: tokio::sync::oneshot::Receiver<()>) -> bool {
    accepted.await.is_ok()
}

pub(super) async fn spawn_existing_wechat_task_delivery(
    state: State,
    context: PinnedWechatTaskContext,
    user_key: String,
    task_id: String,
) {
    tokio::spawn(submit_wechat_task_with_payload(
        state,
        context,
        Some(user_key),
        TaskKind::Ask,
        json!({}),
        None,
        Some(task_id),
        None,
    ));
}

pub(super) async fn spawn_inbound_attachment_flow(
    state: State,
    context: PinnedWechatTaskContext,
    kind: &'static str,
    path: String,
    mime_type: &'static str,
    size: u64,
    user_key: String,
    provider_message_id: String,
) -> bool {
    let payload = json!({
        "text": "",
        "attachments": [{
            "kind": kind,
            "path": path,
            "mime_type": mime_type,
            "size": size,
        }],
    });
    let (durable_handoff, accepted) = tokio::sync::oneshot::channel();
    tokio::spawn(submit_wechat_task_with_payload(
        state,
        context,
        Some(user_key),
        TaskKind::Ask,
        payload,
        Some(provider_message_id),
        None,
        Some(durable_handoff),
    ));
    durable_handoff_received(accepted).await
}
