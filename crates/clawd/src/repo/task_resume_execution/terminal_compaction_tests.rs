use super::*;
use serde_json::json;

#[test]
fn terminal_projection_references_only_matching_journals() {
    let root = json!({"task_journal":{"summary":{"count":3}}});
    for field in ["failure_result_json", "final_result_json"] {
        let mut payload = json!({});
        payload[field] = root.clone();
        payload[field]["text"] = json!("retained");
        compact_terminal_journals(payload.as_object_mut().unwrap(), root.as_object().unwrap());
        assert_eq!(
            payload[field],
            json!({"task_journal_ref":"/task_journal","text":"retained"})
        );
        assert_eq!(
            root.pointer(payload[field]["task_journal_ref"].as_str().unwrap()),
            root.get("task_journal")
        );
        let mut distinct = json!({});
        distinct[field] = json!({"task_journal":{"summary":{"count":2}}});
        let before = distinct.clone();
        compact_terminal_journals(distinct.as_object_mut().unwrap(), root.as_object().unwrap());
        assert_eq!(distinct, before);
    }
}
