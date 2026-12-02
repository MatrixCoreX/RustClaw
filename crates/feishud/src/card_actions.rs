use aws_lc_rs::hmac;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::*;

pub(super) const EVENT_TYPE: &str = "card.action.trigger";
const TICKET_SECONDS: u64 = 86_400;

pub(super) struct CardOwner {
    pub(super) open_id: String,
    pub(super) key: String,
    pub(super) private_chat: bool,
    pub(super) text_only: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Cancel,
    Retry,
    ApproveOnce,
    Deny,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    task_id: Uuid,
    action: Action,
    approval_id: Option<String>,
    expires: u64,
}

#[derive(Deserialize)]
struct SignedTicket {
    ticket: String,
    signature: String,
}

fn mac_key(section: &FeishuSection) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, section.app_secret.as_bytes())
}

fn mac_input(section: &FeishuSection, owner: &CardOwner, chat_id: &str, ticket: &[u8]) -> Vec<u8> {
    let components: [&[u8]; 6] = [
        b"feishu-task-card-v1",
        section.app_id.as_bytes(),
        owner.open_id.as_bytes(),
        owner.key.as_bytes(),
        chat_id.as_bytes(),
        ticket,
    ];
    let mut message = Vec::new();
    for component in components {
        message.extend((component.len() as u64).to_be_bytes());
        message.extend(component);
    }
    message
}

pub(super) struct CardActionContext<'a> {
    pub(super) config: &'a FeishuConfig,
    pub(super) owner: &'a CardOwner,
    pub(super) chat_id: &'a str,
    pub(super) task_id: Uuid,
}

impl CardActionContext<'_> {
    pub(super) fn button(&self, action: Action, approval: Option<(&str, u64)>) -> Option<Value> {
        let now = channel_events::now();
        let deadline = now + TICKET_SECONDS;
        let ticket = Ticket {
            task_id: self.task_id,
            action,
            approval_id: approval.map(|(id, _)| id.into()),
            expires: approval.map_or(deadline, |(_, expires)| expires.min(deadline)),
        };
        let encoded = serde_json::to_vec(&ticket).ok()?;
        let section = &self.config.feishu;
        let input = mac_input(section, self.owner, self.chat_id, &encoded);
        let tag = hmac::sign(&mac_key(section), &input);
        let (key, fallback, button_type) = match action {
            Action::Cancel => ("feishu.card.cancel", "Cancel task", "danger"),
            Action::Retry => ("feishu.card.retry", "Retry task", "primary"),
            Action::ApproveOnce => ("feishu.card.approve_once", "Approve once", "primary"),
            Action::Deny => ("feishu.card.deny", "Decline", "danger"),
        };
        Some(json!({
            "tag": "button",
            "type": button_type,
            "text": {"tag":"plain_text", "content":feishu_t(self.config, key, fallback)},
            "value": {
                "ticket": URL_SAFE_NO_PAD.encode(&encoded),
                "signature": URL_SAFE_NO_PAD.encode(tag.as_ref()),
            },
        }))
    }
}

pub(super) async fn dispatch(state: &AppState, body: &Value) -> bool {
    let section = &state.config.feishu;
    if !section.task_status_cards
        || !section.task_card_actions
        || !channel_events::app_matches(section, body)
    {
        return true;
    }
    let string = |path| {
        body.pointer(path)
            .and_then(Value::as_str)
            .unwrap_or_default()
    };
    let open_id = string("/event/operator/open_id");
    let chat_id = string("/event/context/open_chat_id");
    if !valid_provider_id(open_id, "ou_")
        || !valid_provider_id(chat_id, "oc_")
        || !valid_provider_id(string("/event/context/open_message_id"), "om_")
    {
        return true;
    }
    let Some(signed) = body
        .pointer("/event/action/value")
        .and_then(|value| serde_json::from_value::<SignedTicket>(value.clone()).ok())
        .filter(|value| value.ticket.len() <= 512 && value.signature.len() == 43)
    else {
        return true;
    };
    let Ok((ticket, signature)) = URL_SAFE_NO_PAD.decode(&signed.ticket).and_then(|ticket| {
        URL_SAFE_NO_PAD
            .decode(&signed.signature)
            .map(|signature| (ticket, signature))
    }) else {
        return true;
    };
    let Ok(parsed) = serde_json::from_slice::<Ticket>(&ticket) else {
        return true;
    };
    if parsed.expires <= channel_events::now() {
        return true;
    }
    let identity = match resolve_feishu_identity(
        &state.core_client,
        &section.clawd_base_url,
        open_id,
        chat_id,
    )
    .await
    {
        Ok(Some(identity)) => identity,
        Ok(None) => return true,
        Err(_) => return false,
    };
    let owner = CardOwner {
        open_id: open_id.into(),
        key: identity.user_key,
        private_chat: false,
        text_only: false,
    };
    if !verify(section, &owner, chat_id, &ticket, &signature) {
        return true;
    }
    let replay_key = format!("feishu-card-{}", &signed.signature);
    let (path, data) = match (parsed.action, parsed.approval_id) {
        (Action::Retry, None) => return retry_task(state, parsed.task_id, owner, chat_id).await,
        (Action::Cancel, None) => (
            "/v1/tasks/cancel-by-task-id",
            json!({
                "task_id": parsed.task_id, "idempotency_key": replay_key,
            }),
        ),
        (action @ (Action::ApproveOnce | Action::Deny), Some(approval_id)) => (
            "/v1/tasks/resume-by-task-id",
            json!({
                "task_id": parsed.task_id, "approval_request_id": approval_id,
                "approval_decision": if matches!(action, Action::ApproveOnce) { "approve_once" } else { "deny" },
                "idempotency_key": replay_key,
            }),
        ),
        _ => return true,
    };
    let request = state
        .core_client
        .post(format!(
            "{}{path}",
            section.clawd_base_url.trim_end_matches('/')
        ))
        .header("X-Agent-Key", owner.key)
        .json(&data);
    match request.send().await {
        Ok(response) => {
            !response.status().is_server_error()
                && response.status() != StatusCode::TOO_MANY_REQUESTS
        }
        Err(_) => false,
    }
}

#[derive(Deserialize)]
struct RetrySource {
    text: String,
    message_id: String,
}

async fn retry_task(state: &AppState, task_id: Uuid, owner: CardOwner, chat_id: &str) -> bool {
    let section = &state.config.feishu;
    let url = format!(
        "{}/v1/internal/channel/feishu/retry-source",
        section.clawd_base_url.trim_end_matches('/')
    );
    let response = claw_core::channel_http::channel_control_post(&state.core_client, &url)
        .header("X-Agent-Key", &owner.key)
        .json(&json!({"task_id": task_id, "app_id": section.app_id, "open_id": owner.open_id, "chat_id": chat_id}))
        .send().await;
    let Ok(response) = response else {
        return false;
    };
    if !response.status().is_success() {
        return response.status().is_client_error()
            && response.status() != StatusCode::TOO_MANY_REQUESTS;
    }
    let Ok(body) = response.json::<ApiResponse<RetrySource>>().await else {
        return false;
    };
    let Some(source) = body.data.filter(|_| body.ok) else {
        return false;
    };
    if !valid_provider_id(&source.message_id, "om_") {
        return true;
    }
    handle_text_message_to_clawd(
        state.clone(),
        owner.open_id,
        chat_id.into(),
        source.message_id,
        source.text,
        Vec::new(),
        Some(owner.key),
        None,
        FeishuMessageMetadata {
            retry_of_task: Some(task_id),
            ..FeishuMessageMetadata::default()
        },
    )
    .await
}

fn valid_provider_id(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        !suffix.is_empty()
            && suffix.len() <= 128
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    })
}

fn verify(
    section: &FeishuSection,
    owner: &CardOwner,
    chat: &str,
    ticket: &[u8],
    signature: &[u8],
) -> bool {
    hmac::verify(
        &mac_key(section),
        &mac_input(section, owner, chat, ticket),
        signature,
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_action_signature_is_scoped_to_the_owner_binding_app_and_chat() {
        let mut config = FeishuConfig {
            feishu: FeishuSection {
                app_id: "cli_1".into(),
                app_secret: "fixture".into(),
                ..FeishuSection::default()
            },
        };
        let mut owner = CardOwner {
            open_id: "ou_1".into(),
            key: "fixture-private-owner-key".into(),
            private_chat: true,
            text_only: true,
        };
        let button = CardActionContext {
            config: &config,
            owner: &owner,
            chat_id: "oc_1",
            task_id: Uuid::nil(),
        }
        .button(
            Action::ApproveOnce,
            Some(("approval_1", channel_events::now() + 30)),
        )
        .unwrap();
        assert!(!button.to_string().contains(&owner.key));
        let signed: SignedTicket = serde_json::from_value(button["value"].clone()).unwrap();
        let data = URL_SAFE_NO_PAD.decode(signed.ticket).unwrap();
        let signature = URL_SAFE_NO_PAD.decode(signed.signature).unwrap();
        assert!(verify(&config.feishu, &owner, "oc_1", &data, &signature));
        assert!(!verify(&config.feishu, &owner, "oc_2", &data, &signature));
        config.feishu.app_id = "cli_2".into();
        assert!(!verify(&config.feishu, &owner, "oc_1", &data, &signature));
        config.feishu.app_id = "cli_1".into();
        owner.open_id = "ou_2".into();
        assert!(!verify(&config.feishu, &owner, "oc_1", &data, &signature));
        owner.open_id = "ou_1".into();
        owner.key = "replacement-key".into();
        assert!(!verify(&config.feishu, &owner, "oc_1", &data, &signature));
    }
}
