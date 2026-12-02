use serde_json::json;

use super::*;

#[test]
fn feishu_minutes_followups_require_exact_tenant_meeting_and_subscribed_owner() {
    let rule = MeetingFollowupRule {
        meeting_id: "123456".into(),
        owner_open_id: "ou_owner".into(),
        connection: "minutes".into(),
    };
    let rules = [rule.clone()];
    let event = json!({
        "schema": "2.0",
        "header": {"app_id":"cli_test","tenant_key":"tenant_a","event_id":"event_a",
            "event_type":MINUTES_GENERATED_EVENT},
        "event": {"minute_token":"obcn_original", "minute_source":{"source_type":"meeting",
                   "source_entity_id":"123456"},"subscriber_ids":[{"open_id":"ou_owner"}]},
    });
    let decode = |body| serde_json::from_value::<MinutesGenerated>(body).unwrap();
    let initial = decode(event.clone());
    assert!(initial
        .eligible_rule("cli_test", "tenant_a", &rules)
        .is_some());
    assert!(initial
        .eligible_rule("cli_other", "tenant_a", &rules)
        .is_none());
    assert!(initial.eligible_rule("cli_test", "", &rules).is_none());
    assert!(initial
        .eligible_rule("cli_test", "tenant_b", &rules)
        .is_none());
    assert!(initial
        .eligible_rule("cli_test", "tenant_a", &[rule.clone(), rule.clone()])
        .is_none());

    for (path, value) in [
        ("/event/subscriber_ids", json!([{"open_id":"ou_other"}])),
        ("/event/minute_source", json!(null)),
        ("/event/minute_source/source_entity_id", json!("other")),
        ("/event/minute_token", json!("../outside")),
        ("/header/event_type", json!("vc.meeting.recording_ready_v1")),
    ] {
        let mut altered = event.clone();
        *altered.pointer_mut(path).unwrap() = value;
        assert!(decode(altered)
            .eligible_rule("cli_test", "tenant_a", &rules)
            .is_none());
    }

    let mut redelivery = event.clone();
    redelivery["header"]["event_id"] = json!("event_b");
    assert_eq!(
        initial.idempotency_key(&rule),
        decode(redelivery).idempotency_key(&rule)
    );
}
