use super::*;
use crate::repo::channel_event_admission::{self, ClaimChannelEventOutcome};
use claw_core::channel_event_admission::ChannelEventClaimRequest;
use claw_core::feishu_meeting_followups::{FOLLOWUP_LEASE_HEADER, MINUTES_GENERATED_EVENT};
use claw_core::types::ChannelKind;

#[tokio::test]
async fn accepted_meeting_event_queues_one_private_read_only_draft_for_the_bound_owner() {
    let mut state = AppState::test_default_with_fixture_provider().with_seeded_db_schema();
    let root = tempfile::tempdir().unwrap();
    state.skill_rt.workspace_root = root.path().to_owned();
    let registry_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml");
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)
        .expect("load the configured capability mappings");
    *state.core.skill_views_snapshot.write().unwrap() =
        std::sync::Arc::new(crate::SkillViewsSnapshot {
            binding: Default::default(),
            registry: Some(std::sync::Arc::new(registry)),
            skills_list: std::sync::Arc::new(["feishu_office".to_owned()].into_iter().collect()),
        });
    state.channels.feishu_send_config = Some(crate::channel_send::FeishuSendConfig {
        app_id: "cli_fixture".into(),
        app_secret: "fixture".into(),
        api_base_url: String::new(),
    });
    fs::create_dir(root.path().join(".pids")).unwrap();
    claw_core::channel_http::publish_channel_access_key(root.path()).unwrap();
    let private = fs::read_to_string(root.path().join(".pids/channel-access.key")).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        claw_core::channel_http::CHANNEL_ACCESS_HEADER,
        private.parse().unwrap(),
    );
    fs::create_dir_all(root.path().join("configs/channels")).unwrap();
    fs::write(
        root.path().join("configs/channels/feishu.toml"),
        r#"
[feishu]
enabled = true
event_tenant_key = "tenant_fixture"
[[feishu.meeting_followups]]
meeting_id = "123456"
owner_open_id = "ou_fixture"
connection = "minutes"
"#,
    )
    .unwrap();
    channel_event_admission::ensure_channel_event_admission_schema(&state.core.db.get().unwrap())
        .unwrap();
    let key = create_auth_key(&state, "admin").unwrap();
    let owner = bind_channel_identity(&state, "feishu", Some("ou_fixture"), None, &key)
        .unwrap()
        .unwrap();
    let body = |event_id: &str| -> axum::body::Bytes {
        axum::body::Bytes::from(json!({
            "schema":"2.0",
            "header":{"event_type":MINUTES_GENERATED_EVENT,"app_id":"cli_fixture","tenant_key":"tenant_fixture","event_id":event_id},
            "event":{"minute_token":"obcn_fixture","minute_source":{"source_type":"meeting","source_entity_id":"123456"},
                "subscriber_ids":[{"open_id":"ou_fixture"}]}
        }).to_string())
    };
    let admitted = |event_id: &str| {
        let body = body(event_id);
        let claim = ChannelEventClaimRequest::new(
            ChannelKind::Feishu,
            "cli_fixture",
            event_id.to_owned(),
            &body,
        );
        let ClaimChannelEventOutcome::Acquired { lease_token, .. } =
            channel_event_admission::claim_channel_event(&state.core.db, &claim).unwrap()
        else {
            panic!("expected acquired event lease")
        };
        let mut headers = headers.clone();
        headers.insert(FOLLOWUP_LEASE_HEADER, lease_token.parse().unwrap());
        (body, headers)
    };
    let (first, first_headers) = admitted("event_first");
    assert_eq!(
        submit_feishu_meeting_followup(State(state.clone()), HeaderMap::new(), first.clone()).await,
        StatusCode::FORBIDDEN
    );
    // A valid lease for an event ID cannot be reused with changed content.
    let mut changed: Value = serde_json::from_slice(&first).unwrap();
    changed["event"]["minute_token"] = json!("other_minute");
    assert_eq!(
        submit_feishu_meeting_followup(
            State(state.clone()),
            first_headers.clone(),
            axum::body::Bytes::from(changed.to_string())
        )
        .await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        submit_feishu_meeting_followup(State(state.clone()), first_headers, first).await,
        StatusCode::NO_CONTENT
    );
    let (duplicate, duplicate_headers) = admitted("event_duplicate");
    assert_eq!(
        submit_feishu_meeting_followup(State(state.clone()), duplicate_headers, duplicate).await,
        StatusCode::NO_CONTENT
    );

    let db = state.core.db.get().unwrap();
    let (count, task_owner, payload): (u64, String, String) = db
        .query_row(
            "SELECT COUNT(*), MAX(principal_id), MAX(payload_json) FROM tasks
         WHERE channel='ui' AND kind='run_skill' AND external_chat_id IS NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(task_owner, owner.principal_id);
    let task: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(task["skill_name"], "feishu_office");
    assert_eq!(task["args"]["action"], "preview_minutes_followups");
    assert_eq!(task["args"]["resource"]["minute_token"], "obcn_fixture");
    assert_eq!(task["args"]["data"]["owner_open_id"], "ou_fixture");
    assert_eq!(
        task[crate::task_execution_policy::POLICY_PAYLOAD_FIELD]["mode"],
        "ask"
    );
}
