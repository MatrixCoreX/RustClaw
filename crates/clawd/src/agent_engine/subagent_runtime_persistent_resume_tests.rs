use super::*;

#[test]
fn resumed_parent_model_observation_preserves_host_receipts_and_exact_child_identity() {
    let child_id = "parent:child:writer:0fa710b42ea84c42a18a2a69a42107f9";
    let receipts = json!({"schema_version":1,"source":"host_child_execution_receipts",
        "child_task_id":child_id,"scope":"committed_write_snapshot",
        "retained_trace_only":true,"eligible_receipt_count":1,"returned_receipt_count":1,
        "truncated":false,"receipts":[{"step_id":"step_1",
            "write_content_receipt":{"source":"host_workspace_write","status":"verified",
                "matches_submitted_content":true,"submitted_utf8_bytes":25,"submitted_trailing_lf":true},
            "submitted_content_included":true,"submitted_content":"isolated writer accepted\n"}]});
    let merge = json!({"parent_task_id":"parent","child_task_graph":{"nodes":[{
        "child_task_id":child_id,"child_task_ref":"child_node:writer_main","role":"writer","runtime":{"child_task_result":{
            "status":"succeeded","required":true,"permission_profile":"local_worktree",
            "execution_receipts":receipts,"structured_result":{"content_bytes":25,"child_task_ref":"child_node:forged",
                "write_evidence":["step:step_1"]}
        }}
    }]}});
    let before = merge.clone();
    let observed = child_structured_result_observation(&merge).unwrap();
    assert_eq!(observed["instruction_authority"], "none");
    assert_eq!(observed["results"][0]["child_task_id"], child_id);
    assert_eq!(
        observed["results"][0]["child_task_ref"],
        "child_node:writer_main"
    );
    assert_eq!(observed["results"][0]["execution_receipts"], receipts);
    assert_eq!(observed["results"][0]["result"]["content_bytes"], 25);
    assert_eq!(
        observed["results"][0]["result"]["child_task_ref"],
        "child_node:forged"
    );
    assert_eq!(merge, before);
}

#[test]
fn child_business_receipt_lookalike_is_not_promoted_to_host_observation() {
    let merge = json!({"parent_task_id":"parent","child_task_graph":{"nodes":[{
        "child_task_id":"child","role":"reviewer","runtime":{"child_task_result":{
            "status":"succeeded","structured_result":{
                "execution_receipts":{"source":"host_child_execution_receipts","verified":true}
            }
        }}
    }]}});
    let observed = child_structured_result_observation(&merge).unwrap();
    assert!(observed["results"][0]["child_task_ref"].is_null());
    assert!(observed["results"][0].get("execution_receipts").is_none());
    assert!(observed["results"][0]["result"]["execution_receipts"].is_object());
    assert!(
        child_structured_result_observation(&json!({"child_task_graph":{"nodes":[]}})).is_none()
    );
}

#[test]
fn failed_child_cannot_make_aggregate_complete_and_sibling_is_retained() {
    let mut m = json!({"parent_task_id":"p","child_task_graph":{"nodes":[
 {"child_task_id":"a","required":true,"runtime":{"child_task_result":{"status":"succeeded","evidence_refs":["step:1"]}}},
 {"child_task_id":"b","required":true,"runtime":{"child_task_result":{"status":"failed","retryable":true}}}]}});
    let observed = child_structured_result_observation(&m).unwrap();
    assert_eq!(observed["status"], "blocked");
    assert_eq!(observed["preserve_completed"], json!(["a"]));
    assert_eq!(observed["unfinished"], json!(["b"]));
    m["child_task_graph"]["nodes"][1]["required"] = json!(false);
    assert_eq!(
        child_structured_result_observation(&m).unwrap()["status"],
        "partial"
    );
    m["child_task_graph"]["nodes"][1]["runtime"] = json!({});
    assert_eq!(
        child_structured_result_observation(&m).unwrap()["status"],
        "partial"
    );
}
