use super::*;
#[test]
fn exclusive_namespace_blocks_direct_alternate_and_mixed_reads() {
    let s = SourceScope {
        skill: "fixture".into(),
        namespace: "alpha".into(),
    };
    let names = BTreeSet::from(["fixture.read".to_string()]);
    let call = |name: &str, n: &str| AgentAction::CallCapability {
        capability: name.into(),
        args: json!({"namespace":n}),
    };
    assert!(s.permits(&names, &call("fixture.read", "alpha")));
    for a in [
        call("fixture.write", "alpha"),
        call("fixture.read", "beta"),
        call("other.read", "alpha"),
        AgentAction::CallSkill {
            skill: "fixture".into(),
            args: json!({"namespace":"alpha"}),
        },
    ] {
        assert!(!s.permits(&names, &a));
    }
    assert!(!valid_namespace(&json!("{{step_1}}")));
    assert!(!valid_namespace(&Value::Null));
}
#[test]
fn discovery_continues_only_for_metadata_and_coalesces_identical_requests() {
    let a = AgentAction::CallTool {
        tool: RUNTIME_CAPABILITY_LOADER_TOOL.into(),
        args: json!({"op":"search","query":"fixture"}),
    };
    let b = AgentAction::CallCapability {
        capability: crate::mcp_runtime::MCP_CATALOG_SEARCH_CAPABILITY.into(),
        args: json!({"query":"fixture"}),
    };
    let c = AgentAction::CallCapability {
        capability: "fixture.upload".into(),
        args: json!({}),
    };
    assert!(can_continue_search(&a, Some(&b)));
    assert!(!can_continue_search(&a, Some(&c)));
    assert_eq!(
        coalesce_searches(vec![a.clone(), a.clone(), b, c, a]).len(),
        4
    );
    let mut output = json!({"matches":(0..100).collect::<Vec<_>>()});
    bound_search(&mut output);
    assert_eq!(output["match_count"], 100);
    assert_eq!(output["matches"].as_array().unwrap().len(), 8);
    assert_eq!(output["complete"], false);
}

#[test]
fn normalized_searches_respect_expansion_boundaries_and_result_references() {
    let state = crate::AppState::test_default_with_fixture_provider();
    let search = |q: &str, n: u64| AgentAction::CallTool {
        tool: RUNTIME_CAPABILITY_LOADER_TOOL.to_owned(),
        args: json!({"op":"search","query":q,"expand_top":n}),
    };
    let normalize = |actions| {
        super::super::planning_action_normalization::normalize_planned_actions(&state, actions)
    };
    let pair = vec![search("  id  ", 1), search("id", 1)];
    assert_eq!(normalize(pair.clone()).len(), 1);
    assert_eq!(normalize(vec![search("id", 1), search("id", 2)]).len(), 2);
    assert_eq!(normalize(vec![search("id", 1), search("ID", 1)]).len(), 2);
    let mut dependent = pair;
    dependent.push(search("{{step_2}}", 1));
    assert_eq!(normalize(dependent).len(), 3);
}
