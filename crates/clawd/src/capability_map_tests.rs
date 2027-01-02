use super::*;
use claw_core::skill_registry::{
    CapabilityExecutionMode, CapabilityIsolationProfile, PlannerCapabilityEffect,
    PlannerCapabilityMapping, RegistryDedupScope, SkillRiskLevel, SkillsRegistry,
};
use std::path::Path;

// Schema inventory tests need the entire registry, including administrator tools.
fn full_catalog_state() -> crate::AppState {
    let mut state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let config = claw_core::config::ToolsConfig {
        access_profile: "full".into(),
        ..Default::default()
    };
    state.skill_rt.tools_policy =
        std::sync::Arc::new(crate::ToolsPolicy::from_config(&config).unwrap());
    state
}

fn task_with_payload(user_key: Option<&str>, payload: serde_json::Value) -> crate::ClaimedTask {
    crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "capability-map-policy".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: user_key.map(str::to_string),
        channel: "ui".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: payload.to_string(),
    }
}

fn registry_entry_from(toml: &str, name: &str) -> SkillRegistryEntry {
    let path = std::env::temp_dir().join(format!("capability_map_{name}.toml"));
    std::fs::write(&path, toml).unwrap();
    let registry = SkillsRegistry::load_from_path(&path).unwrap();
    let entry = registry.get(name).unwrap().clone();
    let _ = std::fs::remove_file(path);
    entry
}

#[test]
fn registry_group_controls_capability_group_token() {
    let entry = registry_entry_from(
        r#"
[[skills]]
name = "custom_web_tool"
enabled = true
planner_kind = "tool"
group = "news/web"
capabilities = ["net"]
"#,
        "custom_web_tool",
    );
    assert_eq!(registry_group_token(&entry).as_deref(), Some("news/web"));
}

#[test]
fn leaf_descriptions_compact_whitespace_without_truncating_semantics() {
    let description = format!(
        "typed discovery   {}   preserve_this_final_constraint",
        "capability detail ".repeat(20)
    );

    let compact = compact_leaf_description(&description);

    assert!(!compact.contains("  "));
    assert!(compact.len() > 160);
    assert!(compact.ends_with("preserve_this_final_constraint"));
}

#[test]
fn machine_skill_name_cannot_override_registry_group() {
    let entry = registry_entry_from(
        r#"
[[skills]]
name = "task_control"
enabled = true
planner_kind = "tool"
group = "ops"
"#,
        "task_control",
    );
    assert_eq!(registry_group_token(&entry).as_deref(), Some("ops"));
}

#[test]
fn arbitrary_registry_group_survives_without_compiled_taxonomy() {
    let entry = registry_entry_from(
        r#"
[[skills]]
name = "custom_science_tool"
enabled = true
planner_kind = "tool"
group = "Science/Lab"
"#,
        "custom_science_tool",
    );
    assert_eq!(registry_group_token(&entry).as_deref(), Some("science/lab"));
}

#[test]
fn missing_registry_group_remains_explicitly_ungrouped() {
    let entry = registry_entry_from(
        r#"
[[skills]]
name = "custom_reader"
enabled = true
planner_kind = "tool"
capabilities = ["fs.read"]
"#,
        "custom_reader",
    );
    assert_eq!(registry_group_token(&entry), None);
}

#[test]
fn planner_capability_hint_includes_structured_contract() {
    let hint = planner_capability_hint(&PlannerCapabilityMapping {
        name: "filesystem.list_entries".to_string(),
        required_companions: vec!["filesystem.stat_paths".to_string()],
        action: Some("list_dir".to_string()),
        description: Some("List direct workspace entries in one bounded observation.".to_string()),
        semantic_tags: vec!["directory_listing".to_string()],
        effect: Some(PlannerCapabilityEffect::Observe),
        required: vec!["path".to_string()],
        optional: vec!["names_only".to_string()],
        current_request_evidence: Vec::new(),
        risk_level: Some(SkillRiskLevel::Low),
        auto_invocable: None,
        requires_confirmation: None,
        preferred: true,
        once_per_task: Some(false),
        dedup_scope: Some(RegistryDedupScope::Args),
        dedup_fields: Vec::new(),
        idempotent: Some(true),
        execution_mode: Some(CapabilityExecutionMode::AsyncRequired),
        timeout_seconds: None,
        resource_request: None,
        async_adapter_kind: Some("media_job_poll".to_string()),
        isolation_profile: Some(CapabilityIsolationProfile::ReadOnly),
        network_access: Some(false),
        filesystem_write: Some(false),
        external_publish: Some(false),
        credential_access: Some(false),
        credential_scope: None,
        subprocess: None,
        package_install: None,
        privilege_escalation: None,
        reconciliation_capability: None,
        approval_preview_fields: Vec::new(),
        final_answer_shape: Some("summary_with_evidence".to_string()),
    });
    assert_eq!(
        hint,
        "filesystem.list_entries(required_companions=filesystem.stat_paths,action=list_dir,purpose=List direct workspace entries in one bounded observation.,semantic_tags=directory_listing,effect=observe,required=path,optional=names_only,risk=low,preferred=true,once_per_task=false,dedup_scope=args,idempotent=true,execution_mode=async_required,async_adapter_kind=media_job_poll,isolation_profile=read_only,network_access=false,filesystem_write=false,external_publish=false,credential_access=false,final_answer_shape=summary_with_evidence)"
    );
}

#[test]
fn real_config_capability_hints_keep_leaf_semantics_distinct() {
    let registry_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml"),
    )
    .expect("read registry");
    let validate_entry = registry_entry_from(&registry_toml, "config_basic");
    let guard_entry = registry_entry_from(&registry_toml, "config_edit");
    let validate = validate_entry
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "config.validate")
        .expect("validate mapping");
    let guard = guard_entry
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "config.guard_config")
        .expect("guard mapping");

    let validate_hint = planner_capability_hint(validate);
    let guard_hint = planner_capability_hint(guard);
    assert!(validate_hint.contains("semantic_tags=syntax_validation|structured_parse"));
    assert!(validate_hint.contains("does not assess safety"));
    assert!(guard_hint
        .contains("semantic_tags=host_config_safety|config_risk_scan|config_problem_check"));
    assert!(guard_hint.contains("instead of reading raw file text"));
}

#[test]
fn real_registry_keeps_document_content_and_office_structure_semantics_distinct() {
    let registry_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml"),
    )
    .expect("read registry");
    let doc_parse = registry_entry_from(&registry_toml, "doc_parse");
    let office = registry_entry_from(&registry_toml, "office_workspace");

    assert!(doc_parse
        .description
        .as_deref()
        .is_some_and(|description| description.contains("not for OOXML package integrity")));
    assert!(!doc_parse
        .semantic_tags
        .iter()
        .any(|tag| tag == "ooxml_structural_inspection"));
    assert!(office
        .semantic_tags
        .iter()
        .any(|tag| tag == "ooxml_structural_inspection"));

    let doc_hint = doc_parse
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "doc_parse")
        .map(planner_capability_hint)
        .expect("doc_parse planner capability");
    let office_hint = office
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "office.inspect")
        .map(planner_capability_hint)
        .expect("office.inspect planner capability");
    assert!(doc_hint.contains("document_content_extraction"));
    assert!(doc_hint.contains("use office.inspect instead"));
    assert!(office_hint.contains("ooxml_structural_inspection"));
    assert!(office_hint.contains("input is unavailable"));
}

#[test]
fn real_registry_leaves_semantic_source_selection_to_the_agent_loop() {
    let registry_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml"),
    )
    .expect("read registry");
    let web_search = registry_entry_from(&registry_toml, "web_search_extract");
    let search_results = web_search
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "web.search_results")
        .expect("web.search_results mapping");

    assert!(search_results.required_companions.is_empty());
    assert!(search_results
        .description
        .as_deref()
        .is_some_and(|description| description.contains("explicit web-only requests remain")));
}

#[test]
fn real_registry_does_not_charge_remote_audio_actions_for_local_model_memory() {
    let registry_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml"),
    )
    .expect("read registry");
    let audio = registry_entry_from(&registry_toml, "audio_transcribe");
    let preview = audio
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "audio.preview_transcribe")
        .and_then(|mapping| mapping.resource_request.as_ref())
        .expect("preview resource request");
    let transcribe = audio
        .planner_capabilities
        .iter()
        .find(|mapping| mapping.name == "audio.transcribe")
        .and_then(|mapping| mapping.resource_request.as_ref())
        .expect("remote transcription resource request");

    assert_eq!(preview.class.as_token(), "general");
    assert_eq!(preview.memory_mb, 128);
    assert_eq!(transcribe.class.as_token(), "network");
    assert_eq!(transcribe.memory_mb, 64);
    assert_eq!(transcribe.network_slots, 1);
}

#[test]
fn real_registry_treats_remote_image_understanding_as_a_small_network_task() {
    let registry_toml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs/skills_registry.toml"),
    )
    .expect("read registry");
    let image_vision = registry_entry_from(&registry_toml, "image_vision");
    let request = image_vision
        .resource_request
        .as_ref()
        .expect("image vision resource request");

    assert_eq!(request.class.as_token(), "network");
    assert_eq!(request.cpu_cores, 1);
    assert_eq!(request.memory_mb, 64);
    assert_eq!(request.network_slots, 1);
    assert_eq!(request.provider_slots, 1);
}

#[test]
fn real_config_native_schemas_preserve_nonempty_and_nested_read_contracts() {
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "config-native-schema-contract".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let config = planner_native_capability_groups_for_task(&state, &task)
        .into_iter()
        .find(|group| group.skill_name == "config_basic")
        .expect("config_basic native group");
    let read_fields = config
        .capability_argument_schemas
        .get("config.read_fields")
        .expect("read_fields schema");
    let list_keys = config
        .capability_argument_schemas
        .get("config.list_keys")
        .expect("list_keys schema");
    let summarize = config
        .capability_argument_schemas
        .get("config.summarize_structure")
        .expect("summarize_structure schema");

    assert_eq!(
        read_fields["properties"]["field_paths"]["anyOf"][1]["minItems"],
        serde_json::json!(1)
    );
    assert_eq!(
        read_fields["properties"]["field_paths"]["anyOf"][1]["items"]["minLength"],
        serde_json::json!(1)
    );
    assert!(list_keys["properties"].get("field_path").is_some());
    assert!(list_keys["properties"].get("format").is_some());
    assert!(summarize["properties"].get("field_path").is_some());
    assert_eq!(
        summarize["properties"]["max_paths"]["maximum"],
        serde_json::json!(1000)
    );
}

#[test]
fn task_plan_native_schema_and_description_expose_stable_nested_ids() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "task-plan-native-schema-contract".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let task_plan = planner_native_capability_groups_for_task(&state, &task)
        .into_iter()
        .find(|group| group.skill_name == "task_plan")
        .expect("task_plan native group");
    let set_plan = &task_plan.capability_argument_schemas["task.plan_set"];
    let update_plan = &task_plan.capability_argument_schemas["task.plan_update"];

    assert_eq!(set_plan["required"], serde_json::json!(["steps"]));
    assert_eq!(
        set_plan["properties"]["steps"]["items"]["required"],
        serde_json::json!(["step_id", "title", "status"])
    );
    assert_eq!(
        set_plan["properties"]["steps"]["items"]["additionalProperties"],
        serde_json::json!(false)
    );
    assert_eq!(
        update_plan["properties"]["updates"]["items"]["required"],
        serde_json::json!(["step_id"])
    );
    assert!(task_plan.capability_descriptions["task.plan_set"]
        .contains("never use id or step as a field alias"));
    assert!(task_plan.capability_descriptions["task.plan_update"].contains("stable step_id"));
}

#[test]
fn subagent_native_schemas_bind_roles_from_runtime_policy() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "subagent-native-role-schema".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let group = planner_native_capability_groups_for_task(&state, &task)
        .into_iter()
        .find(|group| group.skill_name == "subagent")
        .expect("subagent native group");
    let expected = crate::agent_runtime_contract::load_subagent_role_definitions(
        &state
            .skill_rt
            .workspace_root
            .join("configs/agent_guard.toml"),
    )
    .into_iter()
    .map(|role| Value::String(role.token))
    .collect::<Vec<_>>();

    assert_eq!(
        group.capability_argument_schemas["agent.subagent"]["properties"]["role"]["enum"],
        Value::Array(expected.clone())
    );
    for capability in ["agent.subagent", "agent.subagent_persistent"] {
        let properties = &group.capability_argument_schemas[capability]["properties"];
        assert_eq!(
            properties["capability_argument_constraints"]["type"],
            "array"
        );
        assert_eq!(properties["node_id"]["type"], "string");
    }
    assert_eq!(
        group.capability_argument_schemas["agent.subagent_batch"]["properties"]["children"]
            ["items"]["properties"]["role"]["enum"],
        Value::Array(expected)
    );
    let mut inspected = 0;
    let mut scopes = 0;
    for schema in group.capability_argument_schemas.values() {
        for path in [
            "/properties/capability_argument_constraints",
            "/properties/children/items/properties/capability_argument_constraints",
        ] {
            if let Some(scope) = schema.pointer(path) {
                scopes += 1;
                let text = scope["description"].as_str().unwrap();
                assert!(text.contains(r#""required":["path"]"#));
                assert!(text.contains("JSON numbers"));
                assert_eq!(scope["items"]["properties"]["allowed_args"]["type"], "array");
            }
        }
        for path in ["/properties/budget", "/properties/children/items/properties/budget"] {
            if let Some(budget) = schema.pointer(path) {
                inspected += 1;
                let fields = &budget["properties"];
                assert!(fields.get("max_context_chars").is_none());
                assert_eq!(fields["max_tokens"]["type"], "integer");
                assert_eq!(fields["max_tokens"]["minimum"], 1);
                assert_eq!(fields["capability_call_limits"]["type"], "array");
                assert!(budget["description"].as_str().unwrap().contains("host allocation"));
            }
        }
    }
    assert!(inspected >= 2);
    assert!(scopes >= 3);
}

#[test]
fn native_capability_groups_expose_distinct_registry_tools() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "native-capability-groups".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };

    let groups = planner_native_capability_groups_for_task(&state, &task);
    let doc_parse = groups
        .iter()
        .find(|group| group.capability_names.contains(&"doc_parse".to_string()))
        .expect("doc_parse native group");
    let filesystem = groups
        .iter()
        .find(|group| {
            group
                .capability_names
                .contains(&"filesystem.read_text_range".to_string())
        })
        .expect("filesystem native group");

    assert_eq!(doc_parse.tool_name, "call_doc_parse");
    assert!(doc_parse.description.contains("document_summary"));
    assert_ne!(doc_parse.tool_name, filesystem.tool_name);
    assert_eq!(filesystem.capability_names.len(), 23);
    assert!(filesystem
        .capability_names
        .contains(&"filesystem.read_text_range".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"filesystem.count_entries".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"filesystem.find_images".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"workspace.preview_replace_text".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"workspace.replace_text".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"workspace.preview_edit_text".to_string()));
    assert!(filesystem
        .capability_names
        .contains(&"workspace.edit_text".to_string()));
    assert!(!filesystem
        .capability_names
        .contains(&"fs.count_entries".to_string()));
    assert!(!filesystem
        .capability_names
        .contains(&"filesystem.read_file".to_string()));
    assert!(!filesystem
        .capability_names
        .contains(&"fs_basic.read_file".to_string()));
    assert!(groups.iter().all(|group| {
        !group.capability_names.is_empty()
            && group.tool_name.chars().count() <= NATIVE_GROUP_TOOL_NAME_CHAR_BUDGET
            && group.description.chars().count() <= NATIVE_GROUP_DESCRIPTION_CHAR_BUDGET
    }));
}

#[test]
fn disclosed_native_groups_keep_core_eager_and_domain_groups_loadable() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "native-capability-disclosure".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };

    let full = planner_native_capability_groups_for_task(&state, &task);
    let initial =
        planner_disclosed_native_capability_groups_for_task(&state, &task, &BTreeSet::new());
    let loadable =
        planner_loadable_capability_group_names_for_task(&state, &task, &BTreeSet::new());
    let loadable_members =
        planner_loadable_capability_group_members_for_task(&state, &task, &BTreeSet::new());
    let exact_loadable = loadable_members
        .iter()
        .filter_map(|(token, members)| {
            (members.len() == 1 && members.first() == Some(token)).then_some(token.clone())
        })
        .collect::<Vec<_>>();
    assert!(!initial.is_empty());
    assert!(initial.iter().all(|group| {
        state.get_skills_registry().is_some_and(|registry| {
            registry
                .get(&group.skill_name)
                .is_some_and(|entry| entry.planner_eager_load)
        })
    }));
    assert!(!exact_loadable.is_empty());
    assert!(loadable.len() >= exact_loadable.len());
    assert_eq!(full.len(), initial.len() + exact_loadable.len());
    assert!(initial
        .iter()
        .any(|group| group.tool_name == "call_fs_basic"));
    // High-surface groups keep their discovery entries but send schemas on demand.
    for group in ["run_cmd", "task_plan"] {
        assert!(loadable.contains(&group.to_string()));
        let expanded = planner_disclosed_native_capability_groups_for_task(
            &state, &task, &BTreeSet::from([group.to_owned()]),
        );
        let expanded = expanded.iter().find(|g| g.skill_name == group).unwrap();
        let canonical = full.iter().find(|g| g.skill_name == group).unwrap();
        assert_eq!(expanded.capability_argument_schemas, canonical.capability_argument_schemas);
    }
    let initial_capability_count = initial
        .iter()
        .map(|group| group.capability_names.len())
        .sum::<usize>();
    assert!(
        initial_capability_count <= 26,
        "the first planner turn exceeded the canonical capability budget: {initial_capability_count}"
    );
    for on_demand_group in [
        "run_cmd", "task_plan",
        "memory_store",
        "code_index",
        "schedule",
        "subagent",
        "system_basic",
        "git_basic",
        "task_control",
        "kb",
        "media_download",
    ] {
        assert!(!initial
            .iter()
            .any(|group| group.skill_name == on_demand_group));
        assert_eq!(
            loadable.contains(&on_demand_group.to_string()),
            full.iter().any(|group| group.skill_name == on_demand_group),
            "deferred disclosure must follow host availability: {on_demand_group}"
        );
    }
    let task_control = full
        .iter()
        .find(|group| group.skill_name == "task_control")
        .expect("task_control must remain discoverable on demand");
    assert!(task_control
        .capability_names
        .contains(&"session.bind_alias".to_string()));
    assert!(task_control
        .capability_descriptions
        .get("session.bind_alias")
        .is_some_and(|description| {
            description.contains("Persist a user-defined shorthand reference")
                && description.contains("typed machine target")
                && description.contains("Never use this capability for a fact")
        }));
    let domain_group = exact_loadable
        .first()
        .cloned()
        .expect("fixture must expose an on-demand group");
    assert!(!initial.iter().any(|group| group.skill_name == domain_group));
    assert!(initial.iter().all(|group| {
        group.capability_names.iter().all(|capability| {
            state.get_skills_registry().is_some_and(|registry| {
                registry.canonical_planner_capability_name(capability) == Some(capability.as_str())
            })
        })
    }));

    let loaded = BTreeSet::from([domain_group.clone()]);
    let expanded = planner_disclosed_native_capability_groups_for_task(&state, &task, &loaded);
    assert!(expanded
        .iter()
        .any(|group| group.skill_name == domain_group));
    assert!(
        !planner_loadable_capability_group_names_for_task(&state, &task, &loaded)
            .contains(&domain_group)
    );
}

#[test]
fn deferred_knowledge_base_loading_preserves_all_authorized_contracts() {
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "deferred-kb-contracts".into(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json: "{}".into(),
    };
    let full = planner_native_capability_groups_for_task(&state, &task);
    let expected = full.iter().find(|g| g.skill_name == "kb").unwrap();
    let first =
        planner_disclosed_native_capability_groups_for_task(&state, &task, &BTreeSet::new());
    assert!(first.iter().all(|g| g.skill_name != "kb"));
    assert!(
        planner_loadable_capability_group_names_for_task(&state, &task, &BTreeSet::new())
            .contains(&"kb".to_string())
    );
    let loaded = planner_disclosed_native_capability_groups_for_task(
        &state,
        &task,
        &BTreeSet::from(["kb".to_string()]),
    );
    let actual = loaded.iter().find(|g| g.skill_name == "kb").unwrap();
    assert_eq!(actual.capability_names, expected.capability_names);
    assert_eq!(
        actual.capability_argument_schemas,
        expected.capability_argument_schemas
    );
    assert_eq!(
        actual.capability_descriptions,
        expected.capability_descriptions
    );
}

#[test]
fn scoped_text_catalog_discloses_only_active_groups_and_loader_tokens() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "scoped-text-capability-catalog".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };
    let loadable =
        planner_loadable_capability_group_names_for_task(&state, &task, &BTreeSet::new());
    let selected = loadable
        .iter()
        .find(|skill| {
            state.get_skills_registry().is_some_and(|registry| {
                registry
                    .planner_exposed_capabilities(skill)
                    .into_iter()
                    .any(|mapping| mapping.name != **skill)
            })
        })
        .cloned()
        .expect("domain group with a distinct capability token");
    let capability = state
        .get_skills_registry()
        .and_then(|registry| {
            registry
                .planner_exposed_capabilities(&selected)
                .into_iter()
                .find(|mapping| mapping.name != selected)
                .map(|mapping| mapping.name.clone())
        })
        .expect("selected capability");

    let initial = build_scoped_compact_capability_map_for_task(
        &state,
        &task,
        &BTreeSet::new(),
        &BTreeSet::new(),
    );
    assert!(initial.contains("loadable_capability_groups="));
    assert!(initial.contains(&selected));
    assert!(!initial.contains(&capability));

    let loaded = build_scoped_compact_capability_map_for_task(
        &state,
        &task,
        &BTreeSet::from([selected.clone()]),
        &BTreeSet::new(),
    );
    assert!(loaded.contains(&capability));
    assert!(!loaded
        .lines()
        .find(|line| line.starts_with("loadable_capability_groups="))
        .and_then(|line| line.split_once('=').map(|(_, tokens)| tokens))
        .is_some_and(|tokens| tokens.split(',').any(|token| token == selected)));
}

#[test]
fn permission_profile_hint_uses_registry_machine_fields() {
    let entry = registry_entry_from(
        r#"
[[skills]]
name = "writer"
enabled = true
risk_level = "high"
requires_confirmation = true
side_effect = true
auto_invocable = false
once_per_task = true
dedup_scope = "action"
idempotent = false
"#,
        "writer",
    );
    assert_eq!(
        skill_permission_profile_hint(&entry).as_deref(),
        Some("risk=high,requires_confirmation=true,side_effect=true,auto_invocable=false,once_per_task=true,dedup_scope=action,idempotent=false")
    );
}

#[test]
fn compact_capability_map_omits_registry_skill_detail_duplication() {
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "compact-capability-map".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };

    let full = build_capability_map_for_task_with_detail(&state, &task, true);
    let compact = build_compact_capability_map_for_task(&state, &task);

    assert!(compact.contains("runtime_callable_capability_catalog_v1"));
    assert!(compact.contains("capability_value_contract=exact_catalog_token"));
    assert!(compact.contains("agent_runtime_protocols="));
    assert!(compact.contains("callable_capabilities="));
    assert!(!compact.contains("visible_skills="));
    assert!(!compact.contains("Registry skill hints:"));
    assert!(compact.len() < full.len());
}

#[test]
fn authenticated_admin_yolo_capability_map_keeps_configured_network_boundary() {
    let user_key = "rk-capability-map-admin";
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    state.seed_test_auth_identity(user_key, "admin");
    let identity = crate::resolve_auth_identity_by_key(&state, user_key)
        .expect("resolve admin")
        .expect("admin identity");
    let mut payload = serde_json::json!({"text": "inspect capabilities"});
    crate::task_execution_policy::stamp_authenticated_submission_policy(
        &mut payload,
        Some(&identity),
        Some("ui"),
        None,
    )
    .expect("stamp yolo policy");
    let task = task_with_payload(Some(user_key), payload);

    let compact = build_compact_capability_map_for_task(&state, &task);

    assert!(compact.contains("\"authority_scope\":\"configured\""));
    assert!(compact.contains("\"network\":\"denied\""));
    assert!(!compact.contains("\"network\":\"inherited\""));
}

#[test]
fn task_callable_catalog_exposes_capabilities_not_execution_skill_names() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "callable-capability-catalog".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    };

    let names = planner_callable_capability_names_for_task(&state, &task);
    let compact = build_compact_capability_map_for_task(&state, &task);

    assert!(names.contains(&"process.ps".to_string()));
    assert!(names.contains(&"process.port_list".to_string()));
    assert!(names.contains(&"agent.subagent".to_string()));
    assert!(names.contains(&"agent.subagent_batch".to_string()));
    assert!(names.contains(&"agent.subagent_persistent".to_string()));
    assert!(!names.contains(&"process_basic".to_string()));
    assert!(compact.contains("process.ps"));
    assert!(compact.contains("agent.subagent"));
    assert!(compact.contains("agent.subagent_batch"));
    assert!(!compact.contains("process_basic"));
}

#[test]
fn child_task_catalog_exposes_only_contract_allowed_capabilities() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "child-capability-catalog".to_string(),
        user_id: 1,
        chat_id: 2,
        user_key: None,
        channel: "test".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: serde_json::json!({
            "task_role": "subagent_child",
            "child_task_contract": {
                "scope": {
                    "allowed_capabilities": [
                        "filesystem.read_text_range",
                        "filesystem.find_entries"
                    ]
                }
            }
        })
        .to_string(),
    };

    let names = planner_callable_capability_names_for_task(&state, &task);
    let native_group_names = planner_native_capability_groups_for_task(&state, &task)
        .into_iter()
        .flat_map(|group| group.capability_names)
        .collect::<BTreeSet<_>>();
    let disclosed_group_names =
        planner_disclosed_native_capability_groups_for_task(&state, &task, &BTreeSet::new())
            .into_iter()
            .flat_map(|group| group.capability_names)
            .collect::<BTreeSet<_>>();
    let loadable_groups =
        planner_loadable_capability_group_names_for_task(&state, &task, &BTreeSet::new());
    let compact = build_capability_map_for_task_with_detail(&state, &task, true);

    assert_eq!(
        names,
        vec![
            "filesystem.find_entries".to_string(),
            "filesystem.read_text_range".to_string()
        ]
    );
    assert_eq!(native_group_names, names.iter().cloned().collect());
    assert_eq!(disclosed_group_names, native_group_names);
    assert!(loadable_groups.is_empty());
    assert!(compact.contains("filesystem.find_entries"));
    assert!(compact.contains("filesystem.read_text_range"));
    assert!(!compact.contains("agent.subagent"));
    assert!(!compact.contains("process.ps"));
}

#[test]
fn scoped_single_leaf_uses_capability_identity_and_direct_argument_schema() {
    let state = full_catalog_state();
    let task = crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "scoped-leaf".into(),
        user_id: 1,
        chat_id: 1,
        user_key: None,
        channel: "test".into(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".into(),
        payload_json:
            serde_json::json!({"task_role":"subagent_child","child_task_contract":{"scope":{
            "allowed_capabilities":["filesystem.read_text_range"]}}})
            .to_string(),
    };
    let groups = planner_native_capability_groups_for_task(&state, &task);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].tool_name, "call_filesystem_read_text_range");
    let schema = &groups[0].capability_argument_schemas["filesystem.read_text_range"];
    assert!(schema["properties"]["path"].is_object());
    assert_eq!(
        schema["properties"]["mode"]["enum"],
        serde_json::json!(["head", "tail", "range", "last_non_empty"])
    );
    assert!(schema["properties"].get("action").is_none());
    assert_eq!(
        planner_callable_capability_names_for_task(&state, &task),
        vec!["filesystem.read_text_range"]
    );
}

#[test]
fn planner_access_matches_execution_for_authenticated_profiles_and_invalid_keys() {
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    for (key, role, permitted) in [
        ("fixture-standard", Some("user"), false),
        ("fixture-admin", Some("admin"), true),
        ("fixture-unknown", None, false),
    ] {
        if let Some(role) = role {
            state.seed_test_auth_identity(key, role);
        }
        let task = task_with_payload(Some(key), serde_json::json!({}));
        let names = planner_callable_capability_names_for_task(&state, &task);
        let native = planner_native_capability_groups_for_task(&state, &task);
        let compact = build_compact_capability_map_for_task(&state, &task);
        assert_eq!(names.iter().any(|name| name == "task.plan_read"), permitted);
        assert_eq!(
            native.iter().any(|group| group.skill_name == "task_plan"),
            permitted
        );
        assert_eq!(compact.contains("task.plan_read"), permitted);
        assert_eq!(
            crate::skills::ensure_task_skill_access(
                &state,
                &task,
                "task_plan",
                &serde_json::json!({"action":"read_plan"})
            )
            .is_ok(),
            permitted
        );
        assert_eq!(
            names
                .iter()
                .any(|name| name == "filesystem.read_text_range"),
            role.is_some()
        );
    }
}

#[test]
fn real_native_content_search_and_read_exclude_precautionary_stat() {
    let state = full_catalog_state();
    let task = task_with_payload(None, serde_json::json!({}));
    let groups =
        planner_disclosed_native_capability_groups_for_task(&state, &task, &BTreeSet::new());
    let description = |name: &str| {
        groups
            .iter()
            .find_map(|group| group.capability_descriptions.get(name))
            .expect("native file capability description")
    };
    assert!(description("filesystem.read_text_range").contains("call this alone"));
    assert!(description("filesystem.stat_paths").contains("before or alongside"));
}

#[test]
fn real_native_content_search_separates_query_from_filename_filter() {
    let state = full_catalog_state();
    let task = task_with_payload(None, serde_json::json!({}));
    let groups =
        planner_disclosed_native_capability_groups_for_task(&state, &task, &BTreeSet::new());
    let schema = groups
        .iter()
        .find_map(|group| {
            group
                .capability_argument_schemas
                .get("filesystem.grep_text")
        })
        .expect("content search visible before expansion");
    assert_eq!(schema["required"], serde_json::json!(["query"]));
    let args = &schema["properties"];
    assert_eq!(args["query"]["minLength"], 1);
    assert!(args["query"]["description"]
        .as_str()
        .unwrap()
        .contains("inside files"));
    assert!(args["pattern"]["description"]
        .as_str()
        .unwrap()
        .contains("Filename filter only"));
    assert_eq!(
        args["pattern_kind"]["enum"],
        serde_json::json!(["literal", "regex"])
    );
}

#[test]
fn restrictive_catalog_omits_declared_writes_across_disclosure_and_expansion() {
    let state = full_catalog_state();
    let ordinary = task_with_payload(None, serde_json::json!({}));
    let mut payload = serde_json::json!({});
    crate::task_execution_policy::stamp_authenticated_submission_policy(
        &mut payload,
        None,
        None,
        Some("safe"),
    )
    .unwrap();
    let safe = task_with_payload(None, payload);
    let before = planner_callable_capability_names_for_task(&state, &ordinary);
    let after = planner_callable_capability_names_for_task(&state, &safe);
    assert!(before.iter().any(|n| n == "filesystem.write_file"));
    assert!(after.iter().all(|n| before.contains(n)));
    assert!(!after.iter().any(|n| n == "filesystem.write_file"));
    assert!(after.iter().any(|n| n == "filesystem.read_text_range"));
    let loaded = planner_loadable_capability_group_names_for_task(&state, &safe, &BTreeSet::new())
        .into_iter()
        .collect::<BTreeSet<_>>();
    for selected in [&BTreeSet::new(), &loaded] {
        let groups = planner_disclosed_native_capability_groups_for_task(&state, &safe, selected);
        assert!(groups.iter().any(|g| g
            .capability_argument_schemas
            .contains_key("filesystem.read_text_range")));
        for group in groups {
            assert!(group.capability_names.iter().all(|n| after.contains(n)));
            assert!(!group
                .capability_argument_schemas
                .contains_key("filesystem.write_file"));
        }
    }
    let projected = build_capability_map_for_task_with_detail(&state, &safe, true);
    assert!(!projected.contains("filesystem.write_file("));
    assert_eq!(
        before,
        planner_callable_capability_names_for_task(&state, &ordinary)
    );
}
