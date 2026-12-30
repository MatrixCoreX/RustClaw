use super::*;
use serde_json::json;

fn with_native_semantics(
    state: &AppState,
    task: &ClaimedTask,
    capability: &str,
    index: &str,
) -> String {
    let descriptions = crate::capability_map::planner_disclosed_native_capability_groups_for_task(
        state,
        task,
        &BTreeSet::new(),
    )
    .into_iter()
    .filter(|group| group.capability_names.iter().any(|name| name == capability))
    .flat_map(|group| {
        group
            .capability_names
            .iter()
            .map(|name| group.native_description_for(name))
            .collect::<Vec<_>>()
    })
    .collect::<Vec<_>>();
    format!("{index}\n{}", descriptions.join("\n"))
}

fn task() -> crate::ClaimedTask {
    crate::ClaimedTask {
        claim_attempt: 0,
        task_id: "planner-skill-context-test".to_string(),
        user_id: 1,
        chat_id: 1,
        user_key: Some("planner-skill-context-user".to_string()),
        channel: "ui".to_string(),
        external_user_id: None,
        external_chat_id: None,
        kind: "ask".to_string(),
        payload_json: "{}".to_string(),
    }
}

fn state() -> crate::AppState {
    let state = crate::AppState::test_default_with_fixture_provider()
        .with_prompt_layers_installed()
        .with_real_skill_registry();
    state.seed_test_auth_identity(task().user_key.as_deref().unwrap(), "admin");
    state
}

#[test]
fn task_list_defaults_do_not_promote_an_unrequested_detail_fetch() {
    let state = state();
    let registry = state.get_skills_registry().expect("registry");
    let entry = registry.get("task_control").expect("task control");
    let list = entry
        .planner_capabilities
        .iter()
        .find(|item| item.name == "task_control.list")
        .unwrap();
    let detail = entry
        .planner_capabilities
        .iter()
        .find(|item| item.name == "task_control.list_with_first_detail")
        .unwrap();
    assert!(list.preferred);
    assert!(!detail.preferred);
    assert!(list
        .description
        .as_deref()
        .unwrap()
        .starts_with("Default read"));
    assert!(detail
        .description
        .as_deref()
        .unwrap()
        .starts_with("Optional combined read"));
}

fn state_with_all_bundled_skills_enabled() -> crate::AppState {
    let state =
        crate::AppState::test_default_with_fixture_provider().with_prompt_layers_installed();
    state.seed_test_auth_identity(task().user_key.as_deref().unwrap(), "admin");
    let registry_path = state
        .skill_rt
        .workspace_root
        .join("configs/skills_registry.toml");
    let registry = claw_core::skill_registry::SkillsRegistry::load_from_path(&registry_path)
        .expect("real skill registry");
    let enabled = registry.all_names().into_iter().collect();
    *state.core.skill_views_snapshot.write().unwrap() =
        std::sync::Arc::new(crate::SkillViewsSnapshot {
            binding: Default::default(),
            registry: Some(std::sync::Arc::new(registry)),
            skills_list: std::sync::Arc::new(enabled),
        });
    state
}

fn full_visible_playbook_chars(state: &crate::AppState, task: &crate::ClaimedTask) -> usize {
    state
        .planner_available_skills_for_task(task)
        .into_iter()
        .filter_map(|skill| state.skill_registry_prompt_rel_path(&skill))
        .map(|path| crate::load_prompt_template_for_state(state, &path, "").0)
        .map(|text| text.chars().count())
        .sum()
}

fn plan_with_step(action_type: &str, skill: &str, args: serde_json::Value) -> crate::PlanResult {
    crate::PlanResult {
        goal: "fixture_goal".to_string(),
        missing_slots: Vec::new(),
        needs_confirmation: false,
        output_contract: None,
        steps: vec![crate::PlanStep {
            step_id: "step_1".to_string(),
            action_type: action_type.to_string(),
            skill: skill.to_string(),
            args,
            depends_on: Vec::new(),
            why: "fixture".to_string(),
        }],
        planner_notes: String::new(),
        plan_kind: crate::PlanKind::Single,
        raw_plan_text: "{}".to_string(),
    }
}

fn loop_state_with_plan(plan: crate::PlanResult) -> super::super::LoopState {
    let mut loop_state = super::super::LoopState {
        round_no: 2,
        ..Default::default()
    };
    loop_state
        .round_traces
        .push(crate::task_journal::TaskJournalRoundTrace {
            effective_output_contract: None,
            round_no: 1,
            goal: plan.goal.clone(),
            execution_recipe_summary: None,
            plan_result: Some(plan),
            verify_result: None,
        });
    loop_state
}

#[test]
fn first_round_uses_complete_compact_index_without_playbooks() {
    let state = state();
    let task = task();
    let loop_state = super::super::LoopState {
        round_no: 1,
        ..Default::default()
    };
    // Exercise the full index before the provider navigation limit.
    let context = build_with_catalog_limit(&state, &task, &loop_state, usize::MAX, None);

    assert_eq!(context.disclosure_mode, "compact_index");
    assert!(context.selected_skills.is_empty());
    assert!(context.text.contains("runtime_skill_context_v3"));
    assert!(context.text.contains("Compact skill index:"));
    assert!(!context.text.contains("Selected skill playbooks:"));
    assert!(context
        .quick_index_text
        .contains("capability_catalog_v1 complete=true"));
    assert!(!context
        .quick_index_text
        .contains("capability_detail_views_v1"));
    assert_eq!(context.playbook_chars, 0);
    assert!(context.text.chars().count() < full_visible_playbook_chars(&state, &task));
    let task_control_line = context
        .text
        .lines()
        .find(|line| line.contains("task_control.list(action=list"));
    assert!(
        context
            .text
            .contains("summary=List, inspect, cancel, resume, and pause agent tasks"),
        "task_control_line={task_control_line:?}"
    );
    assert!(context.text.contains("coding_workflow.preview_repair"));
    let kb_line = context
        .text
        .lines()
        .find(|line| line.contains("kb.search(action=search"))
        .expect("KB compact-index line");
    let kb_line = with_native_semantics(&state, &task, "kb.search", kb_line);
    assert!(
        kb_line.contains("namespace is a logical KB identifier")
            && kb_line.contains("semantic_tags=knowledge_base_search")
            && kb_line.contains("do not substitute filesystem search"),
        "kb_line={kb_line}"
    );
    assert!(
        context.text.contains("schedule.create_structured"),
        "fixed-on eager schedule capabilities must remain visible in the first round"
    );
    let task_control_line = with_native_semantics(
        &state,
        &task,
        "task_control.list",
        task_control_line.expect("task_control compact-index line"),
    );
    assert!(
        task_control_line.contains("provider_cause_policy"),
        "task_control_line={task_control_line}"
    );
    assert!(
        task_control_line.contains("failure_ownership_attribution")
            && task_control_line.contains("external_blocker"),
        "task_control_line={task_control_line}"
    );
    let run_cmd_line = context
        .text
        .lines()
        .find(|line| line.contains("system.run_command"))
        .expect("run_cmd compact-index line");
    assert!(
        run_cmd_line.contains("system.preview_background_command"),
        "run_cmd_line={run_cmd_line}"
    );
    let system_basic_line = context
        .text
        .lines()
        .find(|line| line.contains("system.runtime_status(action=runtime_status"))
        .expect("system_basic compact-index line");
    assert!(system_basic_line.contains("system.runtime_status(action=runtime_status"));
    let entries = super::super::capability_catalog::catalog_entries_for_task(&state, &task);
    let entry = entries
        .iter()
        .find(|entry| entry.capability_id == "system.runtime_status")
        .unwrap();
    let (expanded, _) = super::super::capability_catalog::expand_catalog(
        &state,
        &task,
        &[entry.capability_ref.clone()],
    )
    .unwrap();
    assert!(expanded["contracts"][0]["contract"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value == "kind"));
    let fs_basic_line = context
        .text
        .lines()
        .find(|line| line.contains("filesystem.list_entries"))
        .expect("fs_basic compact-index line");
    for capability in [
        "filesystem.stat_paths",
        "filesystem.list_entries",
        "filesystem.read_text_range",
        "filesystem.find_entries",
        "filesystem.grep_text",
        "filesystem.write_file",
        "workspace.apply_patch",
        "workspace.review_child_patch",
    ] {
        assert!(
            fs_basic_line.contains(capability),
            "missing capability={capability}; fs_basic_line={fs_basic_line}"
        );
    }
    let loadable_groups = crate::capability_map::planner_loadable_capability_group_names_for_task(
        &state,
        &task,
        &BTreeSet::new(),
    );
    for deferred_skill in ["install_module", "process_basic", "video_generate"] {
        assert!(
            loadable_groups.iter().any(|skill| skill == deferred_skill),
            "deferred_skill={deferred_skill}; loadable_groups={loadable_groups:?}"
        );
    }
}

#[test]
fn discovery_index_retains_every_authorized_reference_without_duplicating_policy_details() {
    let state = state_with_all_bundled_skills_enabled();
    let task = task();
    // Exercise the full index before the provider navigation limit.
    let context = build_with_catalog_limit(
        &state,
        &task,
        &super::super::LoopState::default(),
        usize::MAX,
        None,
    );
    let entries = super::super::capability_catalog::catalog_entries_for_task(&state, &task);
    let (expanded, _) = super::super::capability_catalog::expand_catalog(
        &state,
        &task,
        &entries
            .iter()
            .map(|entry| entry.capability_ref.clone())
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let contracts = expanded["contracts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| (entry["capability_ref"].as_str().unwrap(), entry))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert!(context
        .quick_index_text
        .contains("catalog_contract_sha256="));
    let mut previous_chars = 0;
    for skill in state.planner_available_skills_for_task(&task) {
        let manifest = state.skill_manifest(&skill).unwrap();
        previous_chars += super::super::skill_quick_index::planner_capabilities(&manifest)
            .chars()
            .count();
    }
    for entry in &entries {
        assert!(
            context.quick_index_text.contains(&entry.capability_ref),
            "missing {}",
            entry.capability_ref
        );
        assert_eq!(
            contracts[entry.capability_ref.as_str()]["contract_sha256"],
            entry.contract_sha256
        );
        assert_eq!(
            contracts[entry.capability_ref.as_str()]["contract"],
            entry.contract
        );
        let surface = with_native_semantics(
            &state,
            &task,
            &entry.capability_id,
            &context.quick_index_text,
        );
        assert!(
            surface.contains(&entry.purpose),
            "missing purpose for {}",
            entry.capability_ref
        );
        for tag in &entry.semantic_tags {
            assert!(surface.contains(tag), "missing semantic tag {tag}");
        }
        assert_eq!(
            context
                .quick_index_text
                .matches(&format!("expand_ref={})", entry.capability_ref))
                .count(),
            1
        );
        previous_chars += super::super::capability_catalog::discovery_catalog_line(entry)
            .chars()
            .count()
            + entry.capability_id.chars().count()
            + entry.contract_sha256.len()
            + entry.capability_ref.len()
            + 32;
    }
    assert!(!context
        .quick_index_text
        .contains("capability_detail_views_v1"));
    assert!(!context.quick_index_text.contains("credential_access="));
    assert!(
        context.quick_index_chars < previous_chars,
        "new={} previous={previous_chars}",
        context.quick_index_chars
    );
    println!(
        "DISCOVERY_INDEX_CHARS new={} previous_contract_sections={previous_chars} capabilities={}",
        context.quick_index_chars,
        entries.len()
    );
}

#[test]
fn first_round_media_capability_eagerly_exposes_app_and_web_share_default_download() {
    let state = state_with_all_bundled_skills_enabled();
    let task = task();
    let loop_state = super::super::LoopState {
        round_no: 1,
        ..Default::default()
    };
    // Exercise the full index before the provider navigation limit.
    let context = build_with_catalog_limit(&state, &task, &loop_state, usize::MAX, None);
    let media_line = context
        .quick_index_text
        .lines()
        .find(|line| line.contains("media_download.download(action=download"))
        .expect("media download compact-index line");
    let media_line = with_native_semantics(&state, &task, "media_download.download", media_line);

    for expected in [
        "purpose=Default action for one current supported public copied App share",
        "website share URL",
        "without asking which operation is wanted",
        "single-share delivery capability is distinct from media_discovery",
        "Treat UI and every communication channel identically",
        "semantic_tags=default_media_share_action",
        "single_media_share_delivery",
        "article_text_delivery",
        "douyin_share",
        "kuaishou_share",
        "xiaohongshu_share",
        "tiktok_share",
        "youtube_share",
        "wechat_channels_share",
        "https://weixin.qq.com/sph/<short-code>",
        "must use this dedicated media-delivery capability by default",
        "Do not use generic browser page extraction",
    ] {
        assert!(
            media_line.contains(expected),
            "missing `{expected}` in media_line={media_line}"
        );
    }

    let registry = state.get_skills_registry().expect("skills registry");
    let download = registry
        .get("media_download")
        .expect("media download registry entry");
    assert!(
        !download.planner_eager_load,
        "media delivery must retain complete discovery metadata with its schemas loaded on demand"
    );
    let discovery = registry
        .get("media_discovery")
        .expect("media discovery registry entry");
    assert!(
        !discovery.planner_eager_load,
        "domain collection must be loaded by semantic selection, not exposed as an eager first-round tool"
    );
    let run_once = discovery
        .planner_capabilities
        .iter()
        .find(|capability| capability.name == "media_discovery.run_once")
        .expect("media discovery run_once capability");
    for expected in [
        "batch_collection_run",
        "collection_report_generation",
        "lone copied share or URL",
        "media_download.download",
    ] {
        assert!(
            run_once
                .description
                .as_deref()
                .is_some_and(|description| description.contains(expected))
                || run_once.semantic_tags.iter().any(|tag| tag == expected),
            "missing `{expected}` from media discovery boundary: {run_once:?}"
        );
    }
    let download_originals = discovery
        .input_schema
        .as_ref()
        .and_then(|schema| schema.get("properties"))
        .and_then(|properties| properties.get("download_originals"))
        .expect("media collection declares the download option");
    assert_eq!(
        download_originals.get("type").and_then(toml::Value::as_str),
        Some("boolean")
    );
    assert_ne!(
        download_originals.get("default").and_then(toml::Value::as_bool),
        Some(true)
    );
    assert!(run_once.optional.iter().any(|arg| arg == "download_originals"));
    assert!(!run_once.required.iter().any(|arg| arg == "download_originals"));
    for forbidden in [
        "single_media_share_delivery",
        "immediate_media_delivery",
        "article_text_delivery",
    ] {
        assert!(
            !run_once.semantic_tags.iter().any(|tag| tag == forbidden),
            "media discovery must not claim single-share delivery tag `{forbidden}`"
        );
    }
    for capability_name in [
        "media_discovery.run_once",
        "media_discovery.run_enabled_once",
    ] {
        let capability = discovery
            .planner_capabilities
            .iter()
            .find(|capability| capability.name == capability_name)
            .unwrap_or_else(|| panic!("missing {capability_name}"));
        assert_eq!(capability.network_access, Some(true), "{capability_name}");
        assert_eq!(capability.subprocess, Some(true), "{capability_name}");
        if capability_name == "media_discovery.run_enabled_once" {
            assert!(!capability.optional.iter().any(|arg| arg == "download_originals"));
        }
        assert_eq!(
            capability.credential_access,
            Some(false),
            "the skill-owned browser profile is not host credential-broker access"
        );
    }

    let initial = crate::capability_map::planner_disclosed_native_capability_groups_for_task(
        &state,
        &task,
        &BTreeSet::new(),
    );
    assert!(
        initial
            .iter()
            .all(|group| group.skill_name != "media_discovery"),
        "media discovery must not bypass semantic capability loading"
    );
    assert!(initial
        .iter()
        .all(|group| group.skill_name != "media_download"));
    let expanded = crate::capability_map::planner_disclosed_native_capability_groups_for_task(
        &state,
        &task,
        &BTreeSet::from(["media_download".to_string()]),
    );
    let download_group = expanded
        .iter()
        .find(|group| group.skill_name == "media_download")
        .expect("explicitly loaded media download must expose its native capability group");
    assert!(
        download_group
            .capability_names
            .iter()
            .any(|name| name == "media_download.download"),
        "loaded media group must expose media_download.download: {download_group:?}"
    );
    let loadable = crate::capability_map::planner_loadable_capability_group_names_for_task(
        &state,
        &task,
        &BTreeSet::new(),
    );
    let available = state.planner_available_skills_for_task(&task);
    for skill in ["media_discovery", "media_download"] {
        assert_eq!(
            loadable.iter().any(|candidate| candidate == skill),
            available.iter().any(|candidate| candidate == skill),
            "deferred capability disclosure must follow host dependency availability: skill={skill}"
        );
    }
    assert!(
        loadable
            .iter()
            .any(|candidate| candidate == "media_download"),
        "media delivery must remain discoverable before explicit loading"
    );
}

#[test]
fn small_provider_window_uses_searchable_catalog_reference_without_data_loss() {
    let mut state = state();
    let provider = std::sync::Arc::make_mut(
        state
            .core
            .llm_providers
            .first_mut()
            .expect("fixture provider"),
    );
    provider.config.context_window_tokens = Some(256);
    provider.config.params.default_max_tokens = Some(64);
    let loop_state = super::super::LoopState {
        round_no: 1,
        ..Default::default()
    };
    let context = build_planner_skill_context(&state, &task(), &loop_state);

    assert_eq!(context.disclosure_mode, "provider_fitted_catalog");
    assert!(context.quick_index_text.contains("complete=false"));
    assert!(context.quick_index_text.contains("canonical_complete=true"));
    assert!(context.quick_index_text.contains("canonical_ref=catalog:"));
    assert!(context
        .quick_index_text
        .contains("recovery=load_capability_groups(op=search|expand)"));
}

#[test]
fn large_provider_window_uses_bounded_navigation_and_preserves_complete_expansion() {
    let mut state = state_with_all_bundled_skills_enabled();
    let provider = std::sync::Arc::make_mut(
        state
            .core
            .llm_providers
            .first_mut()
            .expect("fixture provider"),
    );
    provider.config.context_window_tokens = Some(1_000_000);
    provider.config.params.default_max_tokens = Some(32_768);
    let loop_state = super::super::LoopState {
        round_no: 1,
        ..Default::default()
    };
    let context = build_planner_skill_context(&state, &task(), &loop_state);

    assert_eq!(context.disclosure_mode, "provider_fitted_catalog");
    assert!(context.quick_index_text.contains("canonical_complete=true"));
    assert!(context
        .quick_index_text
        .contains("recovery=load_capability_groups(op=search|expand)"));
    assert!(context
        .quick_index_text
        .contains("provider_catalog_budget_tokens=2048"));
    let canonical = build_skill_quick_index_text_scoped(&state, &task(), None);
    assert!(canonical.contains("complete=true"));
    assert!(canonical.contains("media_download.download(action=download"));
    let entries = super::super::capability_catalog::catalog_entries_for_task(&state, &task());
    let entry = entries
        .iter()
        .find(|entry| entry.capability_id == "media_download.download")
        .expect("canonical media capability");
    let (expanded, _) = super::super::capability_catalog::expand_catalog(
        &state,
        &task(),
        std::slice::from_ref(&entry.capability_ref),
    )
    .unwrap();
    assert_eq!(
        expanded["contracts"][0]["contract_sha256"],
        entry.contract_sha256
    );
}

#[test]
fn generated_prompt_summary_prefers_capability_content_over_role_boilerplate() {
    let prompt = r#"
## Role & Boundaries
- You are the `demo` skill planner.

## Capability Summary (from interface)
- Observe a machine contract without side effects.

## Actions
- `preview`
"#;

    assert_eq!(
        first_non_heading_line(prompt).as_deref(),
        Some("- Observe a machine contract without side effects.")
    );
}

#[test]
fn layered_prompt_summary_prefers_capability_section_over_common_preamble() {
    let prompt = r#"
Shared skill prompt contract:
- Common rules that apply to every skill.

## schedule — schedule semantic compiler

## Capability
- Compile scheduling requests into structured plans.
"#;

    assert_eq!(
        first_non_heading_line(prompt).as_deref(),
        Some("- Compile scheduling requests into structured plans.")
    );
}

#[test]
fn later_round_expands_playbook_from_structured_capability_only() {
    let state = state();
    let loop_state = loop_state_with_plan(plan_with_step(
        "call_capability",
        "filesystem.list_entries",
        json!({"path": "."}),
    ));
    let context = build_planner_skill_context(&state, &task(), &loop_state);

    assert_eq!(context.disclosure_mode, "scoped_playbooks");
    assert_eq!(context.selected_skills, vec!["fs_basic".to_string()]);
    assert!(context.text.contains("Selected skill playbooks:"));
    assert!(context.text.contains("### fs_basic"));
    assert_eq!(
        context.playbook_chars,
        context.playbook_text.chars().count()
    );
}

#[test]
fn structured_plan_can_select_three_skill_playbooks_without_a_fixed_count_cap() {
    let state = state();
    let mut plan = plan_with_step(
        "call_capability",
        "filesystem.list_entries",
        json!({"path": "."}),
    );
    plan.steps.push(crate::PlanStep {
        step_id: "step_2".to_string(),
        action_type: "call_capability".to_string(),
        skill: "system.runtime_status".to_string(),
        args: json!({"kind": "current_time"}),
        depends_on: Vec::new(),
        why: "fixture".to_string(),
    });
    plan.steps.push(crate::PlanStep {
        step_id: "step_3".to_string(),
        action_type: "call_capability".to_string(),
        skill: "task_control.list".to_string(),
        args: json!({"action": "list"}),
        depends_on: Vec::new(),
        why: "fixture".to_string(),
    });
    let loop_state = loop_state_with_plan(plan);

    let scope = candidate_skill_scope_from_loop_state(&state, &task(), &loop_state);
    assert_eq!(scope.len(), 3, "scope={scope:?}");
    assert!(scope.contains_key("fs_basic"));
    assert!(scope.contains_key("system_basic"));
    assert!(scope.contains_key("task_control"));
}

#[test]
fn user_visible_response_text_never_selects_a_skill_playbook() {
    let state = state();
    let loop_state = loop_state_with_plan(plan_with_step(
        "respond",
        "respond",
        json!({"content": "fs_basic filesystem.list_entries"}),
    ));
    let context = build_planner_skill_context(&state, &task(), &loop_state);

    assert_eq!(context.disclosure_mode, "provider_fitted_catalog");
    assert!(context.selected_skills.is_empty());
    assert!(!context.text.contains("Selected skill playbooks:"));
}

#[test]
fn native_action_protocol_scopes_output_constraints_semantically() {
    const PROMPT: &str =
        include_str!("../../../../prompts/layers/overlays/native_action_protocol.md");

    assert!(PROMPT.contains("Bind each language/length/count/tone/shape constraint"));
    assert!(PROMPT.contains("Preserve siblings"));
    assert!(PROMPT.contains("never duplicate a constrained component"));
    assert!(PROMPT.contains("payload-only"));
    assert!(PROMPT.contains("Evidence inspection alone is not a sibling deliverable"));
    assert!(PROMPT.contains("across the whole answer"));
    assert!(PROMPT.contains("Selected highlights need a grounded compact subset"));
    assert!(PROMPT.contains("not the full inventory or new categories"));
    assert!(PROMPT.contains("in input_seq and instruction_revision order"));
    assert!(PROMPT.contains("scope/content/language/count/shape"));
    assert!(PROMPT.contains("discard superseded drafts/literals/markers"));
    assert!(PROMPT.contains("replacement deliverables amend work"));
    assert!(PROMPT.contains("not lifecycle-stop it"));
}

#[test]
fn action_scoped_playbook_keeps_other_capabilities_discoverable() {
    let state = state();
    let loop_state = loop_state_with_plan(plan_with_step(
        "call_capability",
        "filesystem.read_text_range",
        json!({"path":"README.md","start_line":1,"end_line":1}),
    ));
    let context = build_planner_skill_context(&state, &task(), &loop_state);
    let parameters = context
        .playbook_text
        .split("## Parameter Contract")
        .nth(1)
        .unwrap()
        .split("## Boundaries")
        .next()
        .unwrap();
    assert!(parameters.contains("| `read_text_range` |"));
    assert!(!parameters.contains("| `write_text` |"));
    assert!(context.quick_index_text.contains("filesystem.write_file"));
    assert!(context.playbook_text.contains("## Boundaries"));
}

fn multi_round_fixture() -> super::super::LoopState {
    let mut runtime = loop_state_with_plan(plan_with_step(
        "call_capability",
        "filesystem.list_entries",
        json!({"path":"."}),
    ));
    for (name, args) in [
        ("system.runtime_status", json!({"kind":"current_time"})),
        ("task_control.list", json!({"action":"list"})),
    ] {
        let mut trace = runtime.round_traces[0].clone();
        trace.round_no = runtime.round_no;
        trace.plan_result = Some(plan_with_step("call_capability", name, args));
        runtime.round_traces.push(trace);
        runtime.round_no += 1;
    }
    runtime
}

#[test]
fn measure_multi_round_playbook_disclosure() {
    let state = state();
    let context = build_planner_skill_context(&state, &task(), &multi_round_fixture());
    assert!(context.selected_skills.iter().any(|s| s == "task_control"));
    assert!(context.quick_index_text.contains("filesystem.list_entries"));
    println!(
        "PLAYBOOK_SAMPLE {}",
        json!({
            "chars": context.text.chars().count(),
            "playbook_chars": context.playbook_chars,
            "index_chars": context.quick_index_chars,
            "skills": context.selected_skills,
        })
    );
}

#[test]
fn later_round_retires_old_playbooks_without_hiding_tools_or_manual_loads() {
    let state = state();
    let mut runtime = multi_round_fixture();
    let current = build_planner_skill_context(&state, &task(), &runtime);
    assert_eq!(current.selected_skills, ["task_control"]);
    assert!(current.quick_index_text.contains("filesystem.list_entries"));
    assert!(current.quick_index_text.contains("system.runtime_status"));
    runtime.loaded_capability_skills.insert("fs_basic".into());
    runtime
        .loaded_capability_skills
        .insert("unknown_skill".into());
    let loaded = build_planner_skill_context(&state, &task(), &runtime);
    assert_eq!(loaded.selected_skills, ["fs_basic", "task_control"]);
    assert_eq!(loaded.quick_index_text, current.quick_index_text);
    assert!(loaded.playbook_chars > current.playbook_chars);
    assert_eq!(runtime.round_traces.len(), 3);
}

#[test]
fn latest_plan_selects_all_its_actions_but_not_earlier_operations() {
    let state = state();
    let mut runtime = multi_round_fixture();
    let mut plan = plan_with_step(
        "call_capability",
        "filesystem.read_text_range",
        json!({"path":"README.md","start_line":1,"end_line":1}),
    );
    plan.steps.extend(
        plan_with_step(
            "call_capability",
            "system.runtime_status",
            json!({"kind":"current_time"}),
        )
        .steps,
    );
    runtime.round_traces.last_mut().unwrap().plan_result = Some(plan);
    let scope = candidate_skill_scope_from_loop_state(&state, &task(), &runtime);
    assert_eq!(
        scope.keys().cloned().collect::<Vec<_>>(),
        ["fs_basic", "system_basic"]
    );
    assert_eq!(
        scope["fs_basic"],
        BTreeSet::from(["read_text_range".to_string()])
    );
}

#[test]
fn unknown_window_bounds_navigation_without_granting_or_hiding_groups() {
    let state = state();
    let task = task();
    let first = super::super::LoopState {
        round_no: 1,
        ..Default::default()
    };
    let full = build_skill_quick_index_text_scoped(&state, &task, None);
    let ctx = build_planner_skill_context(&state, &task, &first);
    assert_eq!(ctx.disclosure_mode, "provider_fitted_catalog");
    assert!(ctx
        .quick_index_text
        .contains("provider_context_window_tokens=unknown"));
    assert!(ctx.quick_index_text.contains("canonical_complete=true"));
    assert!(ctx
        .quick_index_text
        .contains("recovery=load_capability_groups(op=search|expand)"));
    assert!(ctx.quick_index_chars * 2 < full.chars().count());
    assert!(ctx.playbook_text.is_empty());
    let shown: BTreeSet<_> = ctx
        .quick_index_text
        .lines()
        .find_map(|line| line.strip_prefix("- catalog_skills="))
        .unwrap()
        .split('|')
        .collect();
    let entries = super::super::capability_catalog::catalog_entries_for_task(&state, &task);
    assert_eq!(
        shown,
        entries
            .iter()
            .map(|e| e.skill_id.as_str())
            .collect::<BTreeSet<_>>()
    );
    let (_, groups) = super::super::capability_catalog::expand_catalog(
        &state,
        &task,
        &[entries[0].capability_ref.clone()],
    )
    .unwrap();
    assert!(groups.contains(&entries[0].skill_id));
    assert!(super::super::capability_catalog::expand_catalog(
        &state,
        &task,
        &["capability:absent/missing".to_owned()]
    )
    .is_err());
}
