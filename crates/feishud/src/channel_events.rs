use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::*;

pub(super) const MESSAGE: &str = "im.message.receive_v1";
pub(super) const OBSERVABLE: &[&str] = &[
    "im.message.reaction.created_v1",
    "im.message.reaction.deleted_v1",
    "drive.file.edit_v1",
    "drive.file.bitable_field_changed_v1",
    "drive.file.bitable_record_changed_v1",
    "approval.instance.status_changed_v4",
    "approval.task.status_changed_v4",
    "task.task.update_user_access_v2",
    "vc.meeting.recording_ready_v1",
];

#[derive(Default)]
pub(super) struct Diagnostics {
    pub(super) connected: AtomicBool,
    pub(super) last_delivery: AtomicU64,
    latest: Mutex<BTreeMap<&'static str, u64>>,
}

pub(super) fn event_type(value: &Value) -> Option<&str> {
    value.pointer("/header/event_type").and_then(Value::as_str)
}

pub(super) fn app_matches(section: &FeishuSection, value: &Value) -> bool {
    value.pointer("/header/app_id").and_then(Value::as_str) == Some(section.app_id.as_str())
        && (section.event_tenant_key.is_empty()
            || value.pointer("/header/tenant_key").and_then(Value::as_str)
                == Some(section.event_tenant_key.as_str()))
}

pub(super) fn subscriptions(section: &FeishuSection) -> impl Iterator<Item = &'static str> + '_ {
    OBSERVABLE.iter().copied().filter(|event| {
        section
            .observed_event_types
            .iter()
            .any(|name| name == event)
    })
}

pub(super) fn now() -> u64 {
    UNIX_EPOCH.elapsed().unwrap_or_default().as_secs()
}

impl Diagnostics {
    pub(super) fn record(&self, event: &'static str) {
        if let Ok(mut latest) = self.latest.lock() {
            latest.insert(event, now());
        }
    }
}

pub(super) async fn observe_event(state: AppState, body: Value) -> bool {
    let Some(event) = event_type(&body) else {
        return true;
    };
    if event == MESSAGE {
        let succeeded = dispatch_im_incoming_event(state.clone(), body).await;
        if succeeded {
            state.diagnostics.record(MESSAGE);
        }
        return succeeded;
    }
    if event == card_actions::EVENT_TYPE {
        return card_actions::dispatch(&state, &body).await;
    }
    if app_matches(&state.config.feishu, &body) {
        if let Some(kind) = subscriptions(&state.config.feishu).find(|kind| *kind == event) {
            state.diagnostics.record(kind);
        }
    }
    true
}

pub(super) async fn status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let allowed = headers
        .get(claw_core::channel_http::CHANNEL_ACCESS_HEADER)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|key| {
            claw_core::channel_http::verify_channel_access(&state.workspace_root, key)
        });
    if !allowed {
        return StatusCode::FORBIDDEN.into_response();
    }
    let connection = match state.config.feishu.mode {
        FeishuMode::Webhook => "listening",
        FeishuMode::LongConnection if state.diagnostics.connected.load(Ordering::Relaxed) => {
            "connected"
        }
        FeishuMode::LongConnection => "connecting",
    };
    let latest = state
        .diagnostics
        .latest
        .lock()
        .map(|last| last.clone())
        .unwrap_or_default();
    let last_delivery = state.diagnostics.last_delivery.load(Ordering::Relaxed);
    Json(json!({
        "connection": connection,
        "observed_event_types": subscriptions(&state.config.feishu).collect::<Vec<_>>(),
        "last_received": latest,
        "last_delivery": (last_delivery != 0).then_some(last_delivery),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_accept_only_explicitly_enabled_events_for_the_configured_app_and_tenant() {
        let mut section = FeishuSection {
            app_id: "cli_fixture".into(),
            event_tenant_key: "tenant_a".into(),
            observed_event_types: vec![
                "unknown.event".into(),
                OBSERVABLE[0].into(),
                OBSERVABLE[0].into(),
            ],
            ..FeishuSection::default()
        };
        assert_eq!(subscriptions(&section).collect::<Vec<_>>(), [OBSERVABLE[0]]);
        let event = json!({"header":{"event_type":OBSERVABLE[0], "app_id":"cli_fixture","tenant_key":"tenant_a"}});
        assert_eq!(event_type(&event), Some(OBSERVABLE[0]));
        assert!(app_matches(&section, &event));
        section.event_tenant_key = "tenant_b".into();
        assert!(!app_matches(&section, &event));
        section.event_tenant_key.clear();
        section.app_id = "cli_other".into();
        assert!(!app_matches(&section, &event));
    }
}
