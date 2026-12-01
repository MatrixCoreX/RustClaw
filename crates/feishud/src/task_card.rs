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
    published: Option<(String, Status)>,
    failed: bool,
}

impl TaskCard {
    pub(super) fn new(task_id: &str, reply: Option<FeishuReplyAnchor>) -> Option<Self> {
        Some(Self {
            task_id: Uuid::parse_str(task_id).ok()?,
            reply,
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
        if self.failed
            || self
                .published
                .as_ref()
                .is_some_and(|(_, old)| *old == status)
        {
            return;
        }
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            self.publish(config, client, token_cache, chat_id, status),
        )
        .await;
        if let Ok(Ok(message_id)) = result {
            self.published = Some((message_id, status));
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
    ) -> Result<String, ()> {
        let token = get_tenant_access_token(&config.feishu, client, token_cache)
            .await
            .map_err(|_| ())?;
        let base = config.feishu.api_base_url.trim_end_matches('/');
        let content = card_content(config, self.task_id, status).to_string();
        let request = if let Some((message_id, _)) = self.published.as_ref() {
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
        if let Some((message_id, _)) = self.published.as_ref() {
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

fn card_content(config: &FeishuConfig, task_id: Uuid, status: Status) -> Value {
    let mut elements = vec![json!({
        "tag": "div",
        "text": {
            "tag": "plain_text",
            "content": format!("{} {}", feishu_t(config, "feishu.card.task_id", "Task ID"), task_id),
        }
    })];
    if let Some(url) = workbench_url(&config.feishu.task_workbench_url, task_id) {
        elements.push(json!({
            "tag": "action",
            "actions": [{
                "tag": "button",
                "text": {"tag": "plain_text", "content": feishu_t(config, "feishu.card.open_workbench", "Open task")},
                "url": url.as_str(),
                "type": "default",
            }],
        }));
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
