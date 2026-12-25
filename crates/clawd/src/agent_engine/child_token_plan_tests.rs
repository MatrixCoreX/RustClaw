use super::*;

#[test]
fn child_token_plan_reserves_context_before_fair_sharing_and_honors_caps() {
    let minimum = first_turn_reserve(0);
    assert!(minimum > 8_000);
    assert!(grants(u64::MAX, &[(8_000, minimum)]).is_none());
    assert!(grants(29_999, &[(50_000, 10_000), (50_000, 20_000)]).is_none());
    assert_eq!(
        grants(40_000, &[(50_000, 10_000), (50_000, 20_000)]),
        Some(vec![15_000, 25_000])
    );
    assert_eq!(
        grants(40_000, &[(11_000, 10_000), (50_000, 20_000)]),
        Some(vec![11_000, 29_000])
    );
    assert_eq!(
        grants(99_000, &[(11_000, 10_000), (50_000, 20_000)]),
        Some(vec![11_000, 50_000])
    );
    assert!(grants(u64::MAX, &[(u64::MAX, u64::MAX), (1, 1)]).is_none());
}

#[test]
fn explicit_child_limit_fails_before_enqueue_and_does_not_change_siblings() {
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "task-persistent-twenty-nodes".to_string(),
        user_id: 42,
        chat_id: 7,
        user_key: Some("test-key".to_string()),
        channel: "ui".to_string(),
        external_user_id: Some("ui-user".to_string()),
        external_chat_id: Some("ui-chat".to_string()),
        kind: "ask".to_string(),
        payload_json: serde_json::json!({"text": "parent task"}).to_string(),
    };

    let args = json!({"children":[
        {"role":"explorer","objective":"a","allowed_capabilities":["filesystem.read_text_range"]},
        {"role":"explorer","objective":"b","allowed_capabilities":["filesystem.read_text_range"],"budget":{"max_tokens":8000}}
    ]});
    let mut specs = super::super::persistent_child_specs(
        &task,
        &args,
        &super::super::SubagentRuntimeConfig::default(),
    )
    .unwrap();
    let mut duplicate = args.clone();
    duplicate["children"][1] = args["children"][0].clone();
    let repeated = vec![specs[0].clone(), specs[0].clone()];
    let issues = super::super::child_admission::duplicate_reads(&repeated, &duplicate);
    assert_eq!(issues[0]["duplicate_of"], 0);
    duplicate["children"][1]["node_id"] = json!("review");
    assert!(super::super::child_admission::duplicate_reads(&repeated, &duplicate).is_empty());
    let before = specs[0].budget.max_tokens;
    let issues = prepare(&mut specs, 1_000_000, &args).unwrap_err();
    assert_eq!(issues[0]["path"], "/children/1/budget/max_tokens");
    assert_eq!(issues[0]["requested_tokens"], 8000);
    assert!(issues[0]["minimum_tokens"].as_u64().unwrap() > 8000);
    assert_eq!(specs[0].budget.max_tokens, before);
    assert_eq!(specs[1].budget.max_tokens, 8000);
    assert!(specs[0].scope.get("first_turn_reserve_tokens").is_none());
}
