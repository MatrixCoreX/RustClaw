use claw_core::channel_ingress::ChannelIngressAttachment;
use claw_core::channel_open_platform::{decode_open_platform_response, OpenPlatformRegion};
use serde_json::Value;

use super::{
    build_feishu_inbox_rel_path, download_feishu_message_resource, get_tenant_access_token,
    message_text, AppState, FeishuMessageMetadata,
};

const MAX_CONTEXT_CHARS: usize = 6_000;
const MAX_INLINE_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

fn bot_open_id(id: &str) -> bool {
    id.strip_prefix("ou_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 128
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

fn bot_mentioned(body: &Value, open_id: &str) -> bool {
    body.pointer("/event/message/mentions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|mention| mention.pointer("/id/open_id").and_then(Value::as_str) == Some(open_id))
}

pub(super) async fn should_dispatch(state: &AppState, body: &Value) -> Result<bool, ()> {
    if body
        .pointer("/event/sender/sender_type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "user")
    {
        return Ok(false);
    }
    if !state.config.feishu.group_require_mention
        || body
            .pointer("/event/message/chat_type")
            .and_then(Value::as_str)
            != Some("group")
    {
        return Ok(true);
    }
    if !body
        .pointer("/event/message/mentions")
        .and_then(Value::as_array)
        .is_some_and(|mentions| !mentions.is_empty())
    {
        return Ok(false);
    }
    let configured = state.config.feishu.bot_open_id.trim();
    let open_id = if configured.is_empty() {
        state
            .bot_open_id
            .get_or_try_init(|| fetch_bot_open_id(state))
            .await?
    } else if bot_open_id(configured) {
        configured
    } else {
        return Err(());
    };
    Ok(bot_mentioned(body, open_id))
}

async fn fetch_bot_open_id(state: &AppState) -> Result<String, ()> {
    let section = &state.config.feishu;
    let token = get_tenant_access_token(section, &state.client, &state.token_cache)
        .await
        .map_err(|_| ())?;
    let base_url = section.api_base_url.trim_end_matches('/');
    let response = state
        .client
        .get(format!("{base_url}/open-apis/bot/v3/info"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| ())?;
    let status = response.status().as_u16();
    let raw = response.text().await.map_err(|_| ())?;
    let data =
        decode_open_platform_response(OpenPlatformRegion::Feishu, "get_bot_info", status, &raw)
            .map_err(|_| ())?;
    data.pointer("/bot/open_id")
        .or_else(|| data.pointer("/data/bot/open_id"))
        .and_then(Value::as_str)
        .filter(|id| bot_open_id(id))
        .map(str::to_owned)
        .ok_or(())
}

pub(super) fn valid_message_id(id: &str) -> bool {
    id.strip_prefix("om_").is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 128
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

pub(super) async fn prepare_input(
    state: &AppState,
    chat_id: &str,
    message_id: &str,
    mut text: String,
    metadata: &FeishuMessageMetadata,
) -> Result<(String, Vec<ChannelIngressAttachment>), ()> {
    if metadata.image_keys.is_empty() && metadata.parent_message_id.is_none() && !metadata.forwarded
    {
        return Ok((text, Vec::new()));
    }
    let section = &state.config.feishu;
    let token = get_tenant_access_token(section, &state.client, &state.token_cache)
        .await
        .map_err(|_| ())?;
    let mut attachments = Vec::new();
    for key in &metadata.image_keys {
        let digest = claw_core::channel_event_admission::sha256_hex(
            format!("{message_id}\0{key}").as_bytes(),
        );
        let filename = format!("{}.jpg", &digest[..32]);
        let relative = build_feishu_inbox_rel_path(&section.image_inbox_dir, chat_id, &filename);
        match download_feishu_message_resource(
            &state.client,
            &section.api_base_url,
            &token,
            message_id,
            key,
            "image",
            &state.workspace_root.join(&relative),
            MAX_INLINE_IMAGE_BYTES,
        )
        .await
        {
            Ok(size) => attachments.push(ChannelIngressAttachment {
                kind: "image".into(),
                path: relative,
                mime_type: Some("image/jpeg".into()),
                size: Some(size),
            }),
            Err(error) => tracing::warn!(%error, "feishu inline image download failed"),
        }
    }
    let context_id = if metadata.forwarded {
        Some(message_id)
    } else {
        metadata.parent_message_id.as_deref()
    };
    if let Some(id) = context_id.filter(|id| valid_message_id(id)) {
        match fetch_context(state, &token, id, chat_id, metadata.forwarded).await {
            Ok(context) if !context.is_empty() => {
                let label = if section.language.starts_with("zh") {
                    "飞书消息参考"
                } else {
                    "Feishu message context"
                };
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(label);
                text.push('\n');
                text.push_str(&context);
            }
            Ok(_) => {}
            Err(()) => tracing::warn!("feishu quoted or forwarded message unavailable"),
        }
    }
    Ok((text, attachments))
}

async fn fetch_context(
    state: &AppState,
    token: &str,
    message_id: &str,
    chat_id: &str,
    forwarded: bool,
) -> Result<String, ()> {
    let base_url = state.config.feishu.api_base_url.trim_end_matches('/');
    let response = state
        .client
        .get(format!("{base_url}/open-apis/im/v1/messages/{message_id}"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| ())?;
    let status = response.status().as_u16();
    let raw = response.text().await.map_err(|_| ())?;
    let payload = decode_open_platform_response(
        OpenPlatformRegion::Feishu,
        "get_message_context",
        status,
        &raw,
    )
    .map_err(|_| ())?;
    Ok(context_text(&payload, message_id, chat_id, forwarded))
}

fn context_text(payload: &Value, message_id: &str, chat_id: &str, forwarded: bool) -> String {
    let Some(items) = payload.pointer("/data/items").and_then(Value::as_array) else {
        return String::new();
    };
    if !items.iter().any(|item| {
        item.get("message_id").and_then(Value::as_str) == Some(message_id)
            && item.get("chat_id").and_then(Value::as_str) == Some(chat_id)
            && item.get("deleted").and_then(Value::as_bool) != Some(true)
    }) {
        return String::new();
    }
    items
        .iter()
        .take(40)
        .filter(|item| item.get("deleted").and_then(Value::as_bool) != Some(true))
        .filter(|item| {
            let is_root = item.get("message_id").and_then(Value::as_str) == Some(message_id)
                && item.get("chat_id").and_then(Value::as_str) == Some(chat_id);
            is_root
                || (forwarded
                    && item.get("upper_message_id").and_then(Value::as_str) == Some(message_id))
        })
        .filter_map(|item| {
            let kind = item.get("msg_type")?.as_str()?;
            let content = serde_json::from_str(item.pointer("/body/content")?.as_str()?).ok()?;
            message_text::message_text(kind, &content)
        })
        .map(|text| text.chars().take(MAX_CONTEXT_CHARS).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
        .chars()
        .take(MAX_CONTEXT_CHARS)
        .collect()
}

#[cfg(test)]
#[path = "inbound_context_tests.rs"]
mod tests;
