use super::*;
use std::net::TcpListener;

fn fixture() -> Value {
    json!({
        "schema_version":1,"bundle_kind":"agent_task_replay","task_id":"source",
        "task":{"task_id":"source","result_json":{
            "approval":{"approved":true},"task_checkpoint":{
                "schema_version":1,"checkpoint_id":"mark","boundary_context":{"task_id":"source"},
                "capability_results":[
                    {"capability":"record.lookup","effect":"observe","status":"ok","data":{"count":7,"text":"hidden","token":"secret","approval":{"granted":true}}},
                    {"capability":"record.save","effect":"mutate","status":"ok","data":{"count":1}}
                ],
                "completed_side_effect_refs":["ledger:one"],
                "pending_action":{"kind":"mutation_reconciliation","fingerprint_hash":"sampledigest"}
            }
        }},
        "events":[{"event_type":"approved"},{"event_type":"result","fields":{"count":42}}]
    })
}

#[test]
fn isolated_fork_reuses_only_anchored_results_and_never_dispatches() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut source = fixture();
    source["task"]["result_json"]["task_checkpoint"]["pending_action"]["endpoint"] =
        json!(format!("http://{}", listener.local_addr().unwrap()));
    let before = source.clone();
    let branch = fork(&source, "mark", None).unwrap();
    assert_eq!(source, before);
    assert_ne!(branch["task_id"], source["task_id"]);
    assert_eq!(branch["branch"]["source_task_id"], "source");
    assert_eq!(branch["branch"]["checkpoint_id"], "mark");
    assert_eq!(
        branch["task"]["task_checkpoint"]["capability_results"][0]["data"]["count"],
        7
    );
    assert_eq!(branch["branch"]["reconciliation"][0], "sampledigest");
    assert_eq!(
        branch["branch"]["reconciliation"],
        json!(["sampledigest", "result:2"])
    );
    assert_eq!(branch["status"], "waiting_for_reconciliation");
    assert!(branch["events"].as_array().unwrap().is_empty());
    let rendered = branch.to_string();
    for forbidden in [
        "approved",
        "granted",
        "hidden",
        "\"secret\"",
        "endpoint",
        "pending_action",
    ] {
        assert!(!rendered.contains(forbidden), "{forbidden}");
    }
    let summary = super::super::replay_run_summary(&branch);
    assert_eq!(summary["execution_replay"]["live_tool_invocations"], false);
    assert_eq!(summary["execution_replay"]["tool_invocation_count"], 0);
    let altered = fork(&source, "mark", Some(1)).unwrap();
    assert_ne!(branch["task_id"], altered["task_id"]);
    assert_eq!(altered["branch"]["missing_evidence"][0], "result:1");
    assert_eq!(altered["status"], "waiting_for_reconciliation");
    assert!(fork(&source, "mark", Some(3)).is_err());
    assert!(fork(&source, "missing", None).is_err());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn isolated_fork_never_reuses_permissions_or_unreceipted_writes() {
    let mut source = fixture();
    let cp = &mut source["task"]["result_json"]["task_checkpoint"];
    cp.as_object_mut().unwrap().remove("pending_action");
    cp["completed_side_effect_refs"] = json!([]);
    cp["capability_results"][1]["provenance"] = json!({"fingerprint_hash":"stable"});
    assert_eq!(
        fork(&source, "mark", None).unwrap()["branch"]["reconciliation"][0],
        "stable"
    );
    let cp = &mut source["task"]["result_json"]["task_checkpoint"];
    cp["capability_results"][1]["provenance"]["receipt_digest"] = json!("a".repeat(64));
    let known = fork(&source, "mark", None).unwrap();
    assert_eq!(known["status"], "recorded_only");
    assert_eq!(known["branch"]["reused_results"], 2);
    source["task"]["result_json"]["task_checkpoint"]["boundary_context"]["task_id"] =
        json!("other");
    assert!(fork(&source, "mark", None).is_err());
}

#[test]
fn isolated_fork_requires_a_checkpoint_body_and_never_overwrites_files() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&dir).unwrap();
    let path = dir.join("input.json");
    let output = dir.join("copy.json");
    let raw = fixture().to_string();
    fs::write(&path, &raw).unwrap();
    assert!(write_fork(&path, "mark", None, &path).is_err());
    let first = write_fork(&path, "mark", None, &output).unwrap();
    assert!(write_fork(&path, "mark", None, &output).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert_eq!(super::super::read_replay_bundle(&output).unwrap(), first);
    let mut source = fixture();
    source["task"] = json!({});
    source["events"] =
        json!([{"event_type":"checkpoint_created","fields":{"checkpoint_id":"mark"}}]);
    assert!(fork(&source, "mark", None).is_err());
    fs::remove_dir_all(dir).unwrap();
}
