use claw_core::capability_result::CapabilityResultEnvelope;
use serde_json::json;

use super::*;
use crate::answer_verifier::{AnswerContract, AnswerVerificationOutcome};
use crate::task_journal::TaskJournalStepTrace;

const TASK_ID: &str = "size-evidence-task";
const FILE_NAME: &str = "fixture.mp4";
const SIZE_BYTES: u64 = 5_683_041;

fn delivery_fixture() -> (tempfile::TempDir, TaskJournal, String) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE_NAME);
    std::fs::File::create(&file)
        .unwrap()
        .set_len(SIZE_BYTES)
        .unwrap();
    let mut result = CapabilityResultEnvelope::ok("fixture.download", None, json!({}));
    result.delivery.intent = CapabilityDeliveryIntent::Artifact;
    result.artifacts.push(
        serde_json::from_value(json!({
            "visibility": "user_delivery", "path": file, "filename": FILE_NAME,
        }))
        .unwrap(),
    );
    crate::capability_result::bind_artifacts_to_task(&mut result, TASK_ID, "step_3", None);
    let reference = result.artifacts[0].artifact_ref.clone().unwrap();
    let mut journal = TaskJournal::for_task(TASK_ID, "ask", "download the video");
    journal.capability_results.push(result);
    (dir, journal, reference)
}

#[test]
fn host_grounding_accepts_rounded_mib_for_wechat_video() {
    let (_dir, journal, reference) = delivery_fixture();
    let reply = format!(
        "- {FILE_NAME} 视频（video/mp4），5,683,041 字节（约 5.42 MiB）\nVIDEO_FILE:{reference}"
    );
    for span in ["约 5.42 MiB", "5.42 MiB"] {
        assert!(all_claims_grounded(
            TASK_ID,
            &journal,
            &reply,
            &[span.into()]
        ));
    }
    let reply = format!("- {FILE_NAME}: 5683041 bytes (about 5.68 MB)\nVIDEO_FILE:{reference}");
    assert!(all_claims_grounded(
        TASK_ID,
        &journal,
        &reply,
        &["about 5.68 MB".into()]
    ));
}

#[test]
fn host_grounding_preserves_other_claims_and_wrong_values() {
    let (_dir, journal, reference) = delivery_fixture();
    for (row, claim) in [
        ("fixture.mp4: 5683041 bytes (5.41 MiB)", "5.41 MiB"),
        ("fixture.mp4: 5683041 bytes (5.42 MB)", "5.42 MB"),
        ("fixture.mp4: 5000000 bytes (5.42 MiB)", "5.42 MiB"),
        ("other_fixture.mp4: 5683041 bytes (5.42 MiB)", "5.42 MiB"),
        ("fixture.mp4: 5683041 bytes (not 5.42 MiB)", "5.42 MiB"),
    ] {
        let reply = format!("{row}\nVIDEO_FILE:{reference}");
        assert!(
            !all_claims_grounded(TASK_ID, &journal, &reply, &[claim.into()]),
            "{row}"
        );
    }
    let reply = format!(
        "fixture.mp4: 5683041 bytes (5.42 MiB)\nPlatform returned no text\nVIDEO_FILE:{reference}"
    );
    assert!(!all_claims_grounded(
        TASK_ID,
        &journal,
        &reply,
        &["5.42 MiB".into(), "Platform returned no text".into()],
    ));
    assert!(!all_claims_grounded(
        TASK_ID,
        &journal,
        &reply,
        &["not in draft".into()]
    ));
    assert!(!all_claims_grounded(TASK_ID, &journal, &reply, &[]));
}

#[test]
fn host_grounding_requires_a_matching_task_reference_and_verified_delivery() {
    let (_dir, mut journal, reference) = delivery_fixture();
    let row = "fixture.mp4: 5683041 bytes (5.42 MiB)";
    let size = ["5.42 MiB".into()];
    assert!(!all_claims_grounded(TASK_ID, &journal, row, &size));
    let reply = format!("{row}\nVIDEO_FILE:{reference}");
    assert!(!all_claims_grounded("other-task", &journal, &reply, &size));
    journal.capability_results[0].artifacts[0].metadata = json!({});
    assert!(!all_claims_grounded(TASK_ID, &journal, &reply, &size));
}

#[tokio::test]
async fn wechat_video_reply_passes_when_model_rejects_only_the_correct_rounding() {
    let (_dir, mut journal, reference) = delivery_fixture();
    let request = "download the video";
    let candidate =
        format!("- {FILE_NAME}: 5,683,041 bytes (about 5.42 MiB)\nVIDEO_FILE:{reference}");
    journal.step_results.push(TaskJournalStepTrace::ok(
        "step_3",
        "fixture",
        r#"{"status":"ok"}"#,
    ));
    journal.task_observations.push(json!({
        "schema_version": 1, "owner_layer": "task_journal",
        "observation_kind": "checkpoint_step_provenance", "step_id": "step_3",
        "requested_action_type": "call_capability", "requested_capability": "fixture.download",
        "resolved_capability": "fixture.download", "resolved_tool_or_skill": "fixture",
        "dispatch_executed": true,
    }));
    let reply = json!({
        "operation_checks": [{"requested_operation":"download the video",
            "required_dispatches":[{"action_type":"call_capability","action_ref":"fixture.download"}],
            "evidence_step_ids":["step_3"],"method_observed":true,"result_observed":true}],
        "output_field_checks": [], "unsupported_claims": ["about 5.42 MiB"],
        "pass":false,"missing_evidence_fields":["unsupported_claims"],
        "answer_incomplete_reason":"incorrect conversion","should_retry":true,
        "retry_instruction":"remove rounded value","confidence":0.97,
    });
    let app = axum::Router::new().fallback(move || {
        let reply = reply.to_string();
        async move {
            axum::Json(json!({"choices":[{"message":{"role":"assistant","content":reply},
                "finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":10,"total_tokens":20}}))
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut provider =
        crate::providers::fixture_replay::build_fixture_replay_runtime("size-fixture");
    let runtime = std::sync::Arc::get_mut(&mut provider).unwrap();
    runtime.config.provider_type = "openai_compat".into();
    runtime.config.base_url = format!("http://{}", listener.local_addr().unwrap());
    runtime.client = reqwest::Client::builder().no_proxy().build().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let mut state = crate::AppState::test_default_with_fixture_provider()
        .with_seeded_db_schema()
        .with_prompt_layers_installed();
    state.core.llm_providers = vec![provider];
    state.core.active_provider_type = Some("openai_compat".into());
    let task = crate::ClaimedTask {
        claim_attempt: 1,
        task_id: TASK_ID.into(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "wechat".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: "{}".into(),
    };
    state.core.db.get().unwrap().execute(
        "INSERT INTO tasks(task_id,user_id,chat_id,channel,kind,payload_json,status,created_at,updated_at,lease_owner,claim_attempt) VALUES (?1,1,2,'wechat','ask','{}','running',0,0,?2,1)",
        rusqlite::params![TASK_ID,state.worker.worker_id.as_str()],
    ).unwrap();
    let contract = AnswerContract::new(request, crate::IntentOutputContract::default());
    let outcome = super::super::verify_answer_observe_only(
        &state, &task, request, &contract, &journal, &candidate,
    )
    .await;
    server.abort();
    assert!(matches!(outcome, AnswerVerificationOutcome::Passed(None)));
}
