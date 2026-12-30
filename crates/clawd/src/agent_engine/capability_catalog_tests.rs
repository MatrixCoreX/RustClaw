use super::*;

fn fixture_task() -> ClaimedTask {
    ClaimedTask {
        claim_attempt: 0,
        task_id: "capability-catalog-test".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

#[test]
fn authorized_catalog_search_and_expansion_share_contract_hash() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let entries = catalog_entries_for_task(&state, &task);
    let entry = entries.first().expect("fixture capability");
    let query = entry
        .semantic_tags
        .first()
        .cloned()
        .unwrap_or_else(|| entry.capability_id.clone());
    let search = search_catalog(&state, &task, &query);
    let search_match = search["matches"]
        .as_array()
        .and_then(|matches| {
            matches
                .iter()
                .find(|candidate| candidate["capability_ref"] == entry.capability_ref)
        })
        .expect("searched exact catalog entry");
    let (expanded, groups) =
        expand_catalog(&state, &task, std::slice::from_ref(&entry.capability_ref))
            .expect("expand authorized entry");

    assert_eq!(search["complete"], true);
    assert_eq!(expanded["complete"], true);
    assert_eq!(groups, vec![entry.skill_id.clone()]);
    assert_eq!(
        search_match["contract_sha256"],
        expanded["contracts"][0]["contract_sha256"]
    );
    assert!(expanded["contracts"][0]["contract"]["argument_schema"].is_object());
}

#[test]
fn expansion_cannot_grant_a_hidden_or_unknown_contract() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let error = expand_catalog(
        &state,
        &fixture_task(),
        &["capability:not_visible/root".to_string()],
    )
    .unwrap_err();
    assert!(error.contains("capability_contract_not_authorized"));
}

#[test]
fn canonical_contract_hash_is_object_order_invariant() {
    let left = json!({"z": [3, 2, 1], "a": {"y": true, "b": "value"}});
    let right = json!({"a": {"b": "value", "y": true}, "z": [3, 2, 1]});
    assert_eq!(canonical_json(&left), canonical_json(&right));
    assert_eq!(
        sha256_hex(canonical_json(&left).as_bytes()),
        sha256_hex(canonical_json(&right).as_bytes())
    );
}

#[test]
fn exact_expansion_returns_action_documentation_with_the_original_contract_digest() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let entry = catalog_entries_for_task(&state, &task)
        .into_iter()
        .find(|e| e.capability_id == "filesystem.read_text_range")
        .unwrap();
    let (value, _) = expand_catalog(&state, &task, &[entry.capability_ref]).unwrap();
    let expanded = &value["contracts"][0];
    assert_eq!(expanded["contract_sha256"], entry.contract_sha256);
    let text = expanded["action_documentation"]["text"].as_str().unwrap();
    assert!(text.contains("## Boundaries"));
    assert!(!text.contains("<!--a1:"));
    let parameters = text
        .split("## Parameter Contract")
        .nth(1)
        .unwrap()
        .split("## Boundaries")
        .next()
        .unwrap();
    assert!(parameters.contains("| `read_text_range` |"));
    assert!(!parameters.contains("| `write_text` |"));
}

#[test]
fn child_catalog_and_expansion_share_the_same_allowed_capability_scope_as_native_tools() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let mut task = fixture_task();
    let entries = catalog_entries_for_task(&state, &task);
    assert!(entries.len() > 1);
    let allowed = entries[0].capability_id.clone();
    let forbidden = entries[1].capability_ref.clone();
    task.payload_json=json!({"task_role":"subagent_child","child_task_contract":{"scope":{"allowed_capabilities":[allowed]}}}).to_string();
    let scoped = catalog_entries_for_task(&state, &task);
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].capability_id, allowed);
    let denied = search_catalog(&state, &task, &forbidden);
    let unknown = search_catalog(&state, &task, "capability:missing/unregistered");
    assert_eq!(denied["catalog_preflight"], unknown["catalog_preflight"]);
    assert_eq!(denied["catalog_preflight"]["capability_status"], "unverified");
    assert!(expand_catalog(&state, &task, &[forbidden]).is_err());
}

#[test]
fn planner_access_filters_denied_leaf_from_search_expansion_and_native_schema() {
    let mut state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let config = claw_core::config::ToolsConfig {
        deny: vec!["capability:config.read_fields".into()],
        ..Default::default()
    };
    state.skill_rt.tools_policy =
        std::sync::Arc::new(crate::ToolsPolicy::from_config(&config).unwrap());
    let task = fixture_task();
    let entries = catalog_entries_for_task(&state, &task);
    assert!(entries
        .iter()
        .any(|entry| entry.capability_id == "config.list_keys"));
    assert!(!entries
        .iter()
        .any(|entry| entry.capability_id == "config.read_fields"));
    let denied_ref = capability_ref("config_basic", "config.read_fields");
    assert!(expand_catalog(&state, &task, &[denied_ref]).is_err());
    let groups = crate::capability_map::planner_native_capability_groups_for_task(&state, &task);
    let config = groups
        .iter()
        .find(|group| group.skill_name == "config_basic")
        .unwrap();
    assert!(config
        .capability_argument_schemas
        .contains_key("config.list_keys"));
    assert!(!config
        .capability_argument_schemas
        .contains_key("config.read_fields"));
    let compact = crate::capability_map::build_compact_capability_map_for_task(&state, &task);
    assert!(!compact.contains("config.read_fields"));
    assert!(compact.contains("config.list_keys"));
}

#[test]
fn weak_substrings_remain_searchable_without_loading_whole_groups() {
    let entry = CapabilityCatalogEntry {
        capability_id: "ledger.record_order".into(),
        skill_id: "ledger".into(),
        action: Some("record_order".into()),
        purpose: "Store tracking references".into(),
        semantic_tags: vec!["entry_create".into()],
        capability_ref: String::new(),
        contract_sha256: String::new(),
        contract: Value::Null,
        playbook_artifact: None,
    };
    for query in ["tracking", "ord", "order logistics tracking", "!!!"] {
        let terms = query_terms(query);
        assert!(search_score(&entry, &terms) > 0);
        assert!(!supports_expansion(&entry, query, &terms));
    }
    for query in [
        "ledger.record_order",
        "order",
        "record order",
        "entry_create",
    ] {
        assert!(supports_expansion(&entry, query, &query_terms(query)));
    }
}

#[test]
fn declared_fields_support_anchored_discovery_without_matching_payloads() {
    let entry = CapabilityCatalogEntry {
        capability_id: "ledger.inspect".into(),
        skill_id: "ledger".into(),
        action: Some("inspect".into()),
        purpose: "Inspect ledger. Returns posted_total and currency.".into(),
        semantic_tags: vec![],
        capability_ref: String::new(),
        contract_sha256: String::new(),
        contract: json!({"required":["account_id|owner_id"],"optional":["range_start"],
                         "argument_schema":{"examples":[{"id":"private_example"}]}}),
        playbook_artifact: None,
    };
    let query = "ledger account_id range_start posted_total details";
    assert!(supports_expansion(&entry, query, &query_terms(query)));
    for weak in [
        "range_start",
        "posted_total",
        "owner_id",
        "ledger counts optional",
    ] {
        assert!(!supports_expansion(&entry, weak, &query_terms(weak)));
    }
    assert_eq!(search_score(&entry, &query_terms("private_example")), 0);
    assert!(search_score(&entry, &query_terms("owner_id")) > 0);
    assert_eq!(search_score(&entry, &query_terms("owner_i")), 0);
}

#[test]
fn structured_policy_metadata_can_expand_the_authorized_preview() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let query =
        "provider quota exhaustion failure_class retry_policy waiting_state checkpoint dry-run";
    let mut result = search_catalog(&state, &task, query);
    super::super::source_scope::bound_search(&mut result);
    let selected = result["matches"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["auto_expand"] == true)
        .take(3);
    assert!(selected
        .into_iter()
        .any(|entry| entry["capability_id"] == "task_control.preview_provider_failure"));
}

#[test]
fn catalog_preflight_is_distinct_from_ranked_results_and_execution() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let entries = catalog_entries_for_task(&state, &task);
    let entry = entries.first().expect("fixture entry");
    for selector in [&entry.capability_id, &entry.capability_ref] {
        let result = search_catalog(&state, &task, selector);
        let check = &result["catalog_preflight"];
        assert_eq!(check["scope"], "task_authorized_catalog");
        assert_eq!(check["capability_status"], "listed");
        assert_eq!(check["reason_code"], "exact_authorized_catalog_match");
        assert_eq!(check["provider_checked"], false);
        assert!(check.get("dry_run").is_none());
    }

    let query = format!("{} other-qualifier", entry.capability_id);
    let mut result = search_catalog(&state, &task, &query);
    assert!(!result["matches"].as_array().unwrap().is_empty());
    let check = result["catalog_preflight"].clone();
    assert_eq!(check["reason_code"], "no_exact_authorized_catalog_match");
    assert_eq!(check["capability_status"], "unverified");
    result["matches"] = json!(vec![result["matches"][0].clone(); 10]);
    super::super::source_scope::bound_search(&mut result);
    assert_eq!(result["truncated"], true);
    assert_eq!(result["complete"], false);
    assert_eq!(result["catalog_preflight"], check);
    assert_eq!(check["lookup_complete"], true);
}

#[test]
fn ranked_page_matches_full_search_and_prioritizes_exact_references() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let entries = catalog_entries_for_task(&state, &task);
    let entry = entries.last().unwrap();
    for selector in [&entry.capability_id, &entry.capability_ref] {
        let page = search_page(&state, &task, selector, 1);
        assert_eq!(page["matches"][0]["capability_ref"], entry.capability_ref);
        assert_eq!(page["catalog_preflight"]["capability_status"], "listed");
    }
    for query in ["a", "!!!", "missing_unique_keyword_423"] {
        let mut all = search_catalog(&state, &task, query);
        super::super::source_scope::bound_search(&mut all);
        assert_eq!(
            search_page(
                &state,
                &task,
                query,
                super::super::source_scope::SEARCH_LIMIT
            ),
            all
        );
    }
}

#[test]
fn light_catalog_views_keep_identity_navigation_and_search_without_retaining_full_schemas() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let full = catalog_entries_for_task(&state, &task);
    let navigation = navigation_entries(&state, &task);
    let search = collect_catalog(&state, &task, None, CatalogView::Search);
    assert!(!full.is_empty());
    assert_eq!(navigation.len(), full.len());
    assert_eq!(search.len(), full.len());
    for ((original, index), hit) in full.iter().zip(&navigation).zip(&search) {
        for light in [index, hit] {
            assert_eq!(original.capability_ref, light.capability_ref);
            assert_eq!(original.contract_sha256, light.contract_sha256);
            assert!(light.playbook_artifact.is_none());
        }
        assert!(index.contract.is_null());
        assert_eq!(
            navigation_catalog_line(original, None),
            navigation_catalog_line(index, None)
        );
        assert_eq!(hit.contract.as_object().unwrap().len(), 2);
        assert_eq!(field_tokens(original), field_tokens(hit));
        for key in ["required", "optional"] {
            assert_eq!(hit.contract[key], original.contract[key]);
        }
    }
    let sizes =
        [&full, &navigation, &search].map(|entries| serde_json::to_vec(entries).unwrap().len());
    eprintln!(
        "catalog serialized bytes full={} navigation={} search={}",
        sizes[0], sizes[1], sizes[2]
    );
    assert!(sizes[1] < sizes[0] && sizes[2] < sizes[0]);
}

#[test]
fn selective_expansion_preserves_duplicates_policy_and_documentation_snapshot() {
    let state = AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = fixture_task();
    let full = catalog_entries_for_task(&state, &task);
    let entry = full
        .iter()
        .find(|e| e.playbook_artifact.is_some())
        .expect("documented capability");
    let requested = vec![entry.capability_ref.clone(); 2];
    let (result, _) = expand_catalog(&state, &task, &requested).unwrap();
    assert_eq!(result["contracts"].as_array().unwrap().len(), 1);
    let expanded = &result["contracts"][0];
    assert_eq!(expanded["contract"], entry.contract);
    assert_eq!(
        &expanded["playbook_artifact"],
        entry.playbook_artifact.as_ref().unwrap()
    );
    let mut mixed = requested;
    mixed.push("capability:not_visible/root".to_string());
    assert!(expand_catalog(&state, &task, &mixed)
        .unwrap_err()
        .contains("capability_contract_not_authorized"));
}
