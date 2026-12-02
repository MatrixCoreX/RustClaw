//! Wire contract for preparing a private follow-up after meeting Minutes are generated.
use serde::Deserialize;

pub const MINUTES_GENERATED_EVENT: &str = "minutes.minute.generated_v1";
pub const FOLLOWUP_PATH: &str = "/v1/internal/channel/feishu/meeting-followup";
pub const FOLLOWUP_LEASE_HEADER: &str = "x-agent-feishu-event-lease";
pub const MAX_FOLLOWUP_EVENT_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeetingFollowupRule {
    pub meeting_id: String,
    pub owner_open_id: String,
    pub connection: String,
}

#[derive(Deserialize)]
pub struct MinutesGenerated {
    schema: String,
    pub header: MinutesHeader,
    pub event: MinutesEvent,
}

#[derive(Deserialize)]
pub struct MinutesHeader {
    event_type: String,
    pub app_id: String,
    pub tenant_key: String,
    pub event_id: String,
}

#[derive(Deserialize)]
pub struct MinutesEvent {
    pub minute_token: String,
    pub minute_source: Option<MinutesSource>,
    #[serde(default)]
    subscriber_ids: Vec<SubscriberId>,
}

#[derive(Deserialize)]
pub struct MinutesSource {
    source_type: String,
    pub source_entity_id: String,
}

#[derive(Deserialize)]
struct SubscriberId {
    open_id: Option<String>,
}

impl MinutesGenerated {
    pub fn eligible_rule<'a>(
        &self,
        app_id: &str,
        tenant_key: &str,
        rules: &'a [MeetingFollowupRule],
    ) -> Option<&'a MeetingFollowupRule> {
        if self.schema != "2.0"
            || self.header.event_type != MINUTES_GENERATED_EVENT
            || !valid_identifier(app_id, 128)
            || !valid_identifier(tenant_key, 128)
            || self.header.app_id != app_id
            || self.header.tenant_key != tenant_key
            || !valid_identifier(&self.header.event_id, 128)
            || !valid_identifier(&self.event.minute_token, 128)
            || rules.len() > 64
        {
            return None;
        }
        let source = self.event.minute_source.as_ref()?;
        if source.source_type != "meeting" || !valid_identifier(&source.source_entity_id, 64) {
            return None;
        }
        let mut matching = rules
            .iter()
            .filter(|rule| rule.meeting_id == source.source_entity_id);
        let rule = matching.next()?;
        if matching.next().is_some()
            || !rule.owner_open_id.starts_with("ou_")
            || rule.owner_open_id.len() <= 3
            || !valid_identifier(&rule.owner_open_id, 128)
            || !valid_identifier(&rule.connection, 64)
            || !self.event.subscriber_ids.iter().any(|subscriber| {
                subscriber.open_id.as_deref() == Some(rule.owner_open_id.as_str())
            })
        {
            return None;
        }
        Some(rule)
    }

    pub fn idempotency_key(&self, rule: &MeetingFollowupRule) -> String {
        let fields = [
            self.header.app_id.as_str(),
            self.header.tenant_key.as_str(),
            rule.meeting_id.as_str(),
            rule.owner_open_id.as_str(),
            self.event.minute_token.as_str(),
        ];
        format!(
            "feishu-meeting-followup-v1:{}",
            crate::channel_event_admission::sha256_hex(fields.join("\0").as_bytes())
        )
    }
}

fn valid_identifier(value: &str, max_length: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

#[cfg(test)]
#[path = "feishu_meeting_followups_tests.rs"]
mod tests;
