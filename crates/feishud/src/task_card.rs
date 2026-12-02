use std::time::Duration;

use claw_core::channel_ingress::FeishuReplyAnchor;
use claw_core::channel_open_platform::{
    decode_open_platform_response, open_platform_message_id, process_open_platform_rate_limiter,
    OpenPlatformRegion, OpenPlatformTokenCache,
};
use claw_core::types::{TaskExecutionState, TaskQueryResponse, TaskStatus};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use uuid::Uuid;

use super::card_actions::{Action, CardActionContext, CardOwner};
use super::{feishu_t, get_tenant_access_token, FeishuConfig};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Queued,
    Running,
    Confirmation,
    Succeeded,
    Failed,
    Canceled,
    Timeout,
}

impl Status {
    fn from_task(task: &TaskQueryResponse) -> Self {
        match task.status {
            TaskStatus::Queued => Self::Queued,
            TaskStatus::Running
                if task.execution_state == Some(TaskExecutionState::NeedsConfirmation) =>
            {
                Self::Confirmation
            }
            TaskStatus::Running => Self::Running,
            TaskStatus::Succeeded => Self::Succeeded,
            TaskStatus::Failed => Self::Failed,
            TaskStatus::Canceled => Self::Canceled,
            TaskStatus::Timeout => Self::Timeout,
        }
    }

    fn title(self, config: &FeishuConfig) -> String {
        let (key, fallback) = match self {
            Self::Queued => ("feishu.card.queued", "Task queued"),
            Self::Running => ("feishu.card.running", "Task running"),
            Self::Confirmation => ("feishu.card.confirmation", "Confirmation needed"),
            Self::Succeeded => ("feishu.card.succeeded", "Task completed"),
            Self::Failed => ("feishu.card.failed", "Task failed"),
            Self::Canceled => ("feishu.card.canceled", "Task canceled"),
            Self::Timeout => ("feishu.card.timeout", "Task timed out"),
        };
        feishu_t(config, key, fallback)
    }
}

pub(super) struct TaskCard {
    task_id: Uuid,
    reply: Option<FeishuReplyAnchor>,
    owner: Option<CardOwner>,
    published: Option<(String, Status, Option<String>)>,
    failed: bool,
}

impl TaskCard {
    pub(super) fn new(
        task_id: &str,
        reply: Option<FeishuReplyAnchor>,
        owner: Option<CardOwner>,
    ) -> Option<Self> {
        Some(Self {
            task_id: Uuid::parse_str(task_id).ok()?,
            reply,
            owner,
            published: None,
            failed: false,
        })
    }

    pub(super) async fn observe(
        &mut self,
        config: &FeishuConfig,
        client: &Client,
        token_cache: &OpenPlatformTokenCache,
        chat_id: &str,
        task: &TaskQueryResponse,
    ) {
        let status = Status::from_task(task);
        let approval = (status == Status::Confirmation)
            .then(|| pending_approval(task))
            .flatten();
        let approval_id = approval.map(|approval| approval.id);
        let retry = matches!(status, Status::Failed | Status::Timeout)
            && task
                .lifecycle
                .as_ref()
                .and_then(|value| value.get("claim_attempt"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                == 0;
        if self.failed
            || self
                .published
                .as_ref()
                .is_some_and(|(_, old, old_approval)| {
                    *old == status && old_approval.as_deref() == approval_id
                })
        {
            return;
        }
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            self.publish(
                config,
                client,
                token_cache,
                chat_id,
                status,
                approval,
                retry,
            ),
        )
        .await;
        if let Ok(Ok(message_id)) = result {
            self.published = Some((message_id, status, approval_id.map(str::to_owned)));
        } else {
            // Terminal delivery still runs if the optional card cannot be sent.
            self.failed = true;
            tracing::warn!(task_id = %self.task_id, "feishu task status card could not be updated");
        }
    }

    async fn publish(
        &self,
        config: &FeishuConfig,
        client: &Client,
        token_cache: &OpenPlatformTokenCache,
        chat_id: &str,
        status: Status,
        approval: Option<PendingApproval<'_>>,
        retry: bool,
    ) -> Result<String, ()> {
        let token = get_tenant_access_token(&config.feishu, client, token_cache)
            .await
            .map_err(|_| ())?;
        let base = config.feishu.api_base_url.trim_end_matches('/');
        let actions = self.owner.as_ref().map(|owner| CardActionContext {
            config,
            owner,
            chat_id,
            task_id: self.task_id,
        });
        let content =
            card_content(config, self.task_id, status, actions, approval, retry).to_string();
        let request = if let Some((message_id, _, _)) = self.published.as_ref() {
            client
                .patch(format!("{base}/open-apis/im/v1/messages/{message_id}"))
                .json(&json!({ "content": content }))
        } else {
            let mut body = json!({
                "msg_type": "interactive", "content": content, "uuid": self.task_id.to_string(),
            });
            let endpoint = if let Some(anchor) = self.reply.as_ref() {
                body["reply_in_thread"] = json!(anchor.in_thread());
                format!(
                    "{base}/open-apis/im/v1/messages/{}/reply",
                    anchor.message_id()
                )
            } else {
                body["receive_id"] = json!(chat_id);
                format!("{base}/open-apis/im/v1/messages?receive_id_type=chat_id")
            };
            client.post(endpoint).json(&body)
        };
        process_open_platform_rate_limiter()
            .acquire(OpenPlatformRegion::Feishu, chat_id)
            .await;
        let response = request.bearer_auth(token).send().await.map_err(|_| ())?;
        let status_code = response.status().as_u16();
        let response = response.text().await.map_err(|_| ())?;
        if let Some((message_id, _, _)) = self.published.as_ref() {
            decode_open_platform_response(
                OpenPlatformRegion::Feishu,
                "update_task_card",
                status_code,
                &response,
            )
            .map_err(|_| ())?;
            Ok(message_id.clone())
        } else {
            let id = open_platform_message_id(
                OpenPlatformRegion::Feishu,
                "send_task_card",
                status_code,
                &response,
            )
            .map_err(|_| ())?;
            // Only use a provider-issued message ID as a single URL path segment.
            if !id.strip_prefix("om_").is_some_and(|tail| {
                !tail.is_empty()
                    && tail
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            }) {
                return Err(());
            }
            Ok(id)
        }
    }
}

#[derive(Clone, Copy)]
struct PendingApproval<'a> {
    id: &'a str,
    expires: u64,
    detail: &'a Value,
}

fn pending_approval(task: &TaskQueryResponse) -> Option<PendingApproval<'_>> {
    let detail = task
        .result_json
        .as_ref()?
        .pointer("/resume_context/approval_request")?;
    if detail.get("schema_version")?.as_u64()? != 1
        || detail.get("status")?.as_str()? != "pending"
        || detail.get("task_id")?.as_str()? != task.task_id
    {
        return None;
    }
    let id = detail
        .get("request_id")?
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)?;
    let expires = detail
        .get("expires_at")?
        .as_u64()
        .filter(|&ts| ts > super::channel_events::now())?;
    Some(PendingApproval {
        id,
        expires,
        detail,
    })
}

fn approval_preview(approval: PendingApproval<'_>) -> Option<String> {
    let count = usize::try_from(approval.detail.get("action_count")?.as_u64()?).ok()?;
    let targets = approval.detail.get("targets")?.as_array()?;
    let previews = approval.detail.get("previews")?.as_array()?;
    if !(1..=3).contains(&count) || targets.is_empty() || previews.len() != count {
        return None;
    }
    let mut lines = Vec::new();
    for preview in previews {
        let action = preview.get("action_ref")?.as_str()?;
        let fields = preview
            .get("fields")?
            .as_object()
            .filter(|fields| !fields.is_empty())?;
        if !preview.get("value_digests")?.as_object()?.is_empty() {
            return None;
        }
        lines.push(format!("{action}  {}", serde_json::to_string(fields).ok()?));
    }
    let summary = format!(
        "{}\n{}",
        serde_json::to_string(targets).ok()?,
        lines.join("\n")
    );
    (summary.chars().count() <= 520
        && !summary
            .chars()
            .any(|character| character.is_control() && character != '\n'))
    .then_some(summary)
}

fn card_content(
    config: &FeishuConfig,
    task_id: Uuid,
    status: Status,
    actions: Option<CardActionContext<'_>>,
    approval: Option<PendingApproval<'_>>,
    retry: bool,
) -> Value {
    let mut elements = vec![json!({
        "tag": "div",
        "text": {
            "tag": "plain_text",
            "content": format!("{} {}", feishu_t(config, "feishu.card.task_id", "Task ID"), task_id),
        }
    })];
    let mut buttons = Vec::new();
    if let Some(url) = workbench_url(&config.feishu.task_workbench_url, task_id) {
        buttons.push(json!({
                "tag": "button",
                "text": {"tag": "plain_text", "content": feishu_t(config, "feishu.card.open_workbench", "Open task")},
                "url": url.as_str(),
                "type": "default",
        }));
    }
    if let Some(actions) = actions.filter(|_| config.feishu.task_card_actions) {
        if matches!(status, Status::Queued | Status::Running) {
            buttons.extend(actions.button(Action::Cancel, None));
        }
        if retry && actions.owner.private_chat && actions.owner.text_only {
            buttons.extend(actions.button(Action::Retry, None));
        }
        if let Some(approval) = approval.filter(|_| actions.owner.private_chat) {
            let choices = approval
                .detail
                .get("allowed_decisions")
                .and_then(Value::as_array);
            let allowed = |name| {
                choices
                    .is_some_and(|choices| choices.iter().any(|value| value.as_str() == Some(name)))
            };
            let scope = Some((approval.id, approval.expires));
            if let Some(detail) = approval_preview(approval).filter(|_| allowed("approve_once")) {
                elements.push(json!({"tag":"div","text":{"tag":"plain_text","content":detail}}));
                buttons.extend(actions.button(Action::ApproveOnce, scope));
            }
            if allowed("deny") {
                buttons.extend(actions.button(Action::Deny, scope));
            }
        }
    }
    if !buttons.is_empty() {
        elements.push(json!({"tag":"action", "actions":buttons}));
    }
    json!({
        "header": { "title": { "tag": "plain_text", "content": status.title(config) } },
        "elements": elements,
    })
}

fn workbench_url(raw: &str, task_id: Uuid) -> Option<Url> {
    let mut url = Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.query_pairs_mut()
        .append_pair("page", "tasks")
        .append_pair("task", &task_id.to_string());
    Some(url)
}

#[cfg(test)]
#[path = "task_card_tests.rs"]
mod tests;
