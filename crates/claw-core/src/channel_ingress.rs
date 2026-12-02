use serde::{Deserialize, Serialize};

use crate::channel_event_admission::{sign_admission_request, verify_admission_request_signature};
use crate::types::ChannelKind;

pub const CHANNEL_INGRESS_SCHEMA_VERSION: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelReplyTargetKind {
    Chat,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelReplyTarget {
    pub kind: ChannelReplyTargetKind,
    pub external_id: String,
}

impl ChannelReplyTarget {
    pub fn chat(external_id: impl Into<String>) -> Self {
        Self {
            kind: ChannelReplyTargetKind::Chat,
            external_id: external_id.into(),
        }
    }

    pub fn user(external_id: impl Into<String>) -> Self {
        Self {
            kind: ChannelReplyTargetKind::User,
            external_id: external_id.into(),
        }
    }
}

/// Provider message routing attested by the Feishu adapter after receiving the event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeishuReplyAnchor {
    message_id: String,
    in_thread: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    thread_id: Option<String>,
    signature: String,
}

pub fn valid_feishu_thread_id(value: &str) -> bool {
    value.strip_prefix("omt_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 128
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

impl FeishuReplyAnchor {
    const SIGNATURE_VERSION: u64 = 1;

    fn body(
        app_id: &str,
        chat_id: &str,
        sender_id: &str,
        message_id: &str,
        in_thread: bool,
        thread_id: Option<&str>,
    ) -> Option<Vec<u8>> {
        let suffix = message_id.strip_prefix("om_")?;
        if suffix.is_empty()
            || suffix.len() > 128
            || !suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            || [app_id, chat_id, sender_id].iter().any(|id| id.is_empty())
        {
            return None;
        }
        let route = (
            "feishu-result-reply",
            app_id,
            chat_id,
            sender_id,
            message_id,
            in_thread,
        );
        match thread_id {
            Some(thread) if in_thread && valid_feishu_thread_id(thread) => {
                serde_json::to_vec(&(route, thread)).ok()
            }
            Some(_) => None,
            None => serde_json::to_vec(&route).ok(),
        }
    }

    pub fn sign(
        secret: &str,
        app_id: &str,
        chat_id: &str,
        sender_id: &str,
        message_id: &str,
        in_thread: bool,
    ) -> Option<Self> {
        Self::sign_route(
            secret, app_id, chat_id, sender_id, message_id, in_thread, None,
        )
    }

    pub fn sign_topic(
        secret: &str,
        app_id: &str,
        chat_id: &str,
        sender_id: &str,
        message_id: &str,
        thread_id: &str,
    ) -> Option<Self> {
        Self::sign_route(
            secret,
            app_id,
            chat_id,
            sender_id,
            message_id,
            true,
            Some(thread_id),
        )
    }

    fn sign_route(
        secret: &str,
        app_id: &str,
        chat_id: &str,
        sender_id: &str,
        message_id: &str,
        in_thread: bool,
        thread_id: Option<&str>,
    ) -> Option<Self> {
        let body = Self::body(app_id, chat_id, sender_id, message_id, in_thread, thread_id)?;
        let signature =
            sign_admission_request(secret.trim(), Self::SIGNATURE_VERSION, &body).ok()?;
        Some(Self {
            message_id: message_id.to_string(),
            in_thread,
            thread_id: thread_id.map(str::to_owned),
            signature,
        })
    }

    pub fn verify(&self, secret: &str, app_id: &str, chat_id: &str, sender_id: &str) -> bool {
        let secret = secret.trim();
        !secret.is_empty()
            && Self::body(
                app_id,
                chat_id,
                sender_id,
                &self.message_id,
                self.in_thread,
                self.thread_id.as_deref(),
            )
            .is_some_and(|body| {
                verify_admission_request_signature(
                    secret,
                    Self::SIGNATURE_VERSION,
                    &body,
                    &self.signature,
                )
            })
    }

    pub fn message_id(&self) -> &str {
        &self.message_id
    }

    pub fn in_thread(&self) -> bool {
        self.in_thread
    }

    pub fn topic_conversation_id(&self, chat_id: &str) -> Option<String> {
        self.thread_id
            .as_deref()
            .map(|thread_id| feishu_topic_conversation_id(chat_id, thread_id))
    }
}

pub fn feishu_topic_conversation_id(chat_id: &str, thread_id: &str) -> String {
    let digest =
        crate::channel_event_admission::sha256_hex(format!("{chat_id}\0{thread_id}").as_bytes());
    format!("feishu-topic-v1:{digest}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelIngressAttachment {
    pub kind: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelIngressEnvelope {
    pub schema_version: u16,
    pub channel: ChannelKind,
    pub adapter: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_user_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_chat_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at_ts: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_target: Option<ChannelReplyTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feishu_reply_anchor: Option<FeishuReplyAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    /// Locale observed from the transport before the runtime pins the final
    /// conversation locale.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_locale: Option<String>,
    /// Machine token describing which resolver layer selected `locale`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale_source: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<ChannelIngressAttachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_token: Option<String>,
}

impl ChannelIngressEnvelope {
    pub fn new(channel: ChannelKind, adapter: impl Into<String>) -> Self {
        Self {
            schema_version: CHANNEL_INGRESS_SCHEMA_VERSION,
            channel,
            adapter: adapter.into(),
            account_id: None,
            bound_user_id: None,
            conversation_chat_id: None,
            external_user_id: None,
            external_chat_id: None,
            message_id: None,
            received_at_ts: None,
            reply_target: None,
            feishu_reply_anchor: None,
            locale: None,
            platform_locale: None,
            locale_source: None,
            attachments: Vec::new(),
            context_token: None,
        }
    }

    pub fn with_account_id(mut self, account_id: impl Into<String>) -> Self {
        self.account_id = Some(account_id.into());
        self
    }

    pub fn with_external_ids(
        mut self,
        external_user_id: impl Into<String>,
        external_chat_id: impl Into<String>,
    ) -> Self {
        self.external_user_id = Some(external_user_id.into());
        self.external_chat_id = Some(external_chat_id.into());
        self
    }

    pub fn with_message_id(mut self, message_id: impl Into<String>) -> Self {
        self.message_id = Some(message_id.into());
        self
    }

    pub fn with_received_at_ts(mut self, received_at_ts: u64) -> Self {
        self.received_at_ts = Some(received_at_ts);
        self
    }

    pub fn with_reply_target(mut self, reply_target: ChannelReplyTarget) -> Self {
        self.reply_target = Some(reply_target);
        self
    }

    pub fn with_locale(mut self, locale: impl Into<String>) -> Self {
        let locale = locale.into();
        self.locale = Some(locale.clone());
        self.platform_locale = Some(locale);
        self
    }

    pub fn with_context_token(mut self, context_token: impl Into<String>) -> Self {
        self.context_token = Some(context_token.into());
        self
    }
}

pub fn default_adapter_for_channel(channel: ChannelKind) -> &'static str {
    match channel {
        ChannelKind::Telegram => "telegram_bot",
        ChannelKind::Whatsapp => "whatsapp_cloud",
        ChannelKind::Ui => "web_ui",
        ChannelKind::Wechat => "wechat_ilink",
        ChannelKind::Feishu => "feishu_open_platform",
        ChannelKind::Lark => "lark_open_platform",
    }
}

pub fn default_reply_target(
    channel: ChannelKind,
    external_user_id: Option<&str>,
    external_chat_id: Option<&str>,
) -> Option<ChannelReplyTarget> {
    match channel {
        ChannelKind::Whatsapp | ChannelKind::Wechat => external_user_id
            .or(external_chat_id)
            .map(ChannelReplyTarget::user),
        ChannelKind::Telegram | ChannelKind::Ui | ChannelKind::Feishu | ChannelKind::Lark => {
            external_chat_id
                .or(external_user_id)
                .map(ChannelReplyTarget::chat)
        }
    }
}

#[cfg(test)]
#[path = "channel_ingress_tests.rs"]
mod tests;
