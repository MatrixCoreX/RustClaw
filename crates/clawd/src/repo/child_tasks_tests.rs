use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use serde_json::{json, Value};

use super::*;

#[test]
fn legacy_success_without_machine_data_cannot_fabricate_a_structured_result_reference() {
    let payload = json!({"task_role":"subagent_child","child_task_contract":{
        "parent_task_id":"parent","child_task_id":"child","role":"explorer","required":true,
        "result_contract":{"output_format":"machine_json","required_keys":["value"]}
    }});
    let missing =
        child_task_result_projection("succeeded", &payload, &json!({"text":"visible prose only"}));
    assert_eq!(missing["status"], "succeeded");
    assert_eq!(missing["finding_refs"], json!([]));
    assert!(missing.get("structured_result").is_none());
    let actual = child_task_result_projection(
        "succeeded",
        &payload,
        &json!({"structured_result":{"value":"observed"}}),
    );
    assert_eq!(
        actual["finding_refs"][0],
        "child_task:child:structured_result"
    );
    assert_eq!(actual["structured_result"]["value"], "observed");
}

#[test]
fn interactive_approval_availability_is_stamped_from_trusted_parent_metadata() {
    assert!(!parent_interactive_approval_available(
        &json!({"schedule_triggered": true}).to_string()
    ));
    assert!(!parent_interactive_approval_available(
        &json!({
            "child_execution": {"interactive_approval_available": false}
        })
        .to_string()
    ));
    assert!(parent_interactive_approval_available(
        &json!({"schedule_triggered": false}).to_string()
    ));
}
use crate::child_task_contract::{
    ChildTaskBudget, ChildTaskMergePolicy, ChildTaskPermissionProfile,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("agent_{prefix}_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn child_completion_settles_parent_budget_and_reclaims_unused_units() {
    let mut slice = crate::task_budget_contract::TaskBudgetSlice::new(
        crate::task_budget_contract::TaskBudgetProfile::MultiStepWorkspace,
        300_000,
        crate::task_budget_contract::BudgetHardCeilings::default(),
    );
    slice
        .allocate(
            "child:task-child-budget",
            "child_task:task-child-budget",
            crate::task_budget_contract::BudgetAllocationKind::ChildTask,
            crate::task_budget_contract::BudgetUnits {
                model_turns: 5,
                tool_calls: 20,
                tokens: 50_000,
                elapsed_ms: 120_000,
            },
        )
        .unwrap();
    let mut parent = json!({
        "task_checkpoint": {
            "boundary_context": {"task_budget_slice": slice.to_machine_json()}
        }
    });
    settle_parent_child_budget_allocations(
        &mut parent,
        &[json!({
            "budget_allocation_id": "child:task-child-budget",
            "budget_consumed": {
                "model_turns": 2,
                "tool_calls": 7,
                "tokens": 4_000,
                "elapsed_ms": 30_000
            }
        })],
    );
    let restored = crate::task_budget_contract::TaskBudgetSlice::from_machine_json(
        parent
            .pointer("/task_checkpoint/boundary_context/task_budget_slice")
            .unwrap(),
    )
    .unwrap();
    assert!(restored.allocations[0].settled);
    assert_eq!(restored.allocations[0].reclaimed.tool_calls, 13);
    assert_eq!(restored.delegated_consumed.model_turns, 2);
    assert_eq!(restored.delegated_consumed.tokens, 4_000);
}

fn file_db_pool(path: &Path) -> crate::db_init::DbPool {
    let manager = r2d2_sqlite::SqliteConnectionManager::file(path).with_init(
        |conn: &mut rusqlite::Connection| {
            conn.busy_timeout(Duration::from_millis(5_000))?;
            conn.pragma_update(None, "journal_mode", "WAL")?;
            conn.pragma_update(None, "synchronous", "NORMAL")?;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            Ok(())
        },
    );
    r2d2::Pool::builder()
        .max_size(2)
        .build(manager)
        .expect("build file-backed test db pool")
}

fn file_backed_state_with_schema(db_path: &Path) -> crate::AppState {
    let mut state = crate::AppState::test_default_with_fixture_provider();
    state.core.db = file_db_pool(db_path);
    state.reload_ctx.config_path_for_reload = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs/config.toml")
        .display()
        .to_string();
    state.with_seeded_db_schema()
}

fn sample_child_spec(parent_task_id: &str, child_task_id: &str, required: bool) -> ChildTaskSpec {
    ChildTaskSpec {
        parent_task_id: parent_task_id.to_string(),
        child_task_id: child_task_id.to_string(),
        role: if required { "explorer" } else { "verifier" }.to_string(),
        scope: json!({
            "objective": format!("machine_child_objective:{child_task_id}"),
            "scope_ref": "workspace:current"
        }),
        permission_profile: ChildTaskPermissionProfile::ReadOnly,
        required,
        budget: ChildTaskBudget::readonly_default(),
        result_contract: json!({
            "kind": "structured_findings",
            "required_keys": ["finding_refs", "evidence_refs"]
        }),
        merge_policy: ChildTaskMergePolicy::StructuredFindings,
    }
}

fn child_payload(spec: &ChildTaskSpec) -> Value {
    json!({
        "text": "visible child objective",
        "task_role": "subagent_child",
        "parent_task_id": spec.parent_task_id,
        "child_task_id": spec.child_task_id,
        "child_task_contract": spec.to_json()
    })
}

#[test]
fn terminal_projection_exposes_only_validated_machine_result_contract_fields() {
    let temp = TempDirGuard::new("child_structured_result_projection");
    let state = file_backed_state_with_schema(&temp.path.join("tasks.sqlite"));
    let mut spec = sample_child_spec(
        "task-parent-structured-result",
        "task-child-structured-result",
        true,
    );
    spec.result_contract = json!({
        "output_format": "machine_json",
        "required_keys": ["first_line_text", "heading_level"]
    });
    let payload = child_payload(&spec);
    insert_task(
        &state,
        &spec.child_task_id,
        "succeeded",
        &payload,
        &json!({
            "text": "{\"first_line_text\":\"# Agent Runtime\",\"heading_level\":1,\"unrequested\":\"not projected\"}"
        }),
    );

    assert!(
        record_child_task_terminal_projection(&state, &spec.child_task_id, &payload)
            .expect("record terminal projection")
    );
    let result = stored_result_json(&state, &spec.child_task_id);
    assert_eq!(
        result["child_task_result"]["structured_result"],
        json!({
            "first_line_text": "# Agent Runtime",
            "heading_level": 1
        })
    );
    assert!(result["child_task_result"]["structured_result"]
        .get("unrequested")
        .is_none());
}

fn insert_task(
    state: &crate::AppState,
    task_id: &str,
    status: &str,
    payload: &Value,
    result: &Value,
) {
    let db = state.core.db.get().expect("get db");
    db.execute(
        "INSERT INTO tasks (
            task_id, user_id, chat_id, user_key, channel, kind, payload_json,
            status, result_json, error_text, created_at, updated_at
        )
        VALUES (?1, 42, 7, 'test-key', 'ui', 'ask', ?2, ?3, ?4, NULL, '1', '1')",
        rusqlite::params![task_id, payload.to_string(), status, result.to_string()],
    )
    .expect("insert task");
}

fn stored_result_json(state: &crate::AppState, task_id: &str) -> Value {
    let db = state.core.db.get().expect("get db");
    let raw: String = db
        .query_row(
            "SELECT result_json FROM tasks WHERE task_id = ?1",
            rusqlite::params![task_id],
            |row| row.get(0),
        )
        .expect("select result_json");
    serde_json::from_str(&raw).expect("parse result_json")
}

#[test]
fn terminal_child_result_retains_task_scoped_execution_projection() {
    let temp = TempDirGuard::new("child_execution_scope");
    let db_path = temp.path.join("tasks.sqlite");
    let state = file_backed_state_with_schema(&db_path);
    let spec = sample_child_spec("task-parent-scope", "task-child-scope", true);
    let payload = child_payload(&spec);
    insert_task(
        &state,
        "task-child-scope",
        "succeeded",
        &payload,
        &json!({
            "text": "child result",
            "task_journal": {
                "summary": {
                    "coding_workflow": {
                        "schema_version": 1,
                        "verification_status": "verified",
                        "verification_command_count": 1,
                        "verification_commands": ["cargo test -p fixture"],
                        "failure_kind_count": 0,
                        "failure_kinds": [],
                        "changed_file_count": 1,
                        "changed_files": ["src/lib.rs"],
                        "checkpoint_refs": ["checkpoint:child-scope"],
                        "validation_gate": {
                            "gate_status": "satisfied",
                            "can_report_fully_verified": true
                        }
                    }
                }
            }
        }),
    );
    let projection = json!({
        "schema_version": 1,
        "owner_layer": "child_task_execution_scope",
        "permission_profile": "local_worktree",
        "workspace_binding": "isolated_worktree",
        "artifact_refs": [{
            "kind": "execution_isolation_workspace",
            "cleanup_ref": "isolation:worktrees:task-child-scope"
        }]
    });

    assert!(
        record_child_task_execution_scope(&state, "task-child-scope", &projection)
            .expect("record child execution scope")
    );
    assert!(
        record_child_task_terminal_projection(&state, "task-child-scope", &payload,)
            .expect("record terminal projection")
    );

    let result = stored_result_json(&state, "task-child-scope");
    assert_eq!(
        result["child_task_execution_scope"]["workspace_binding"],
        "isolated_worktree"
    );
    assert_eq!(
        result["child_task_execution_scope"]["artifact_refs"][0]["cleanup_ref"],
        "isolation:worktrees:task-child-scope"
    );
    assert_eq!(result["child_task_result"]["status"], "succeeded");
    assert_eq!(
        result["child_task_result"]["artifact_refs"][0],
        "isolation:worktrees:task-child-scope"
    );
    assert_eq!(
        result["child_task_result"]["verification_artifact"]["verification_status"],
        "verified"
    );
    assert_eq!(
        result["child_task_result"]["verification_artifact"]["verification_commands"][0],
        "cargo test -p fixture"
    );
    assert!(result["child_task_result"]["evidence_refs"]
        .as_array()
        .expect("evidence refs")
        .contains(&json!("task:task-child-scope:verification")));
}

#[test]
fn child_budget_exhaustion_remains_distinct_from_runtime_timeout() {
    let temp = TempDirGuard::new("child_budget_exhausted");
    let state = file_backed_state_with_schema(&temp.path.join("tasks.sqlite"));
    let spec = sample_child_spec("task-parent-budget-limit", "task-child-budget-limit", true);
    let payload = child_payload(&spec);
    insert_task(
        &state,
        "task-child-budget-limit",
        "failed",
        &payload,
        &json!({
            "status_code": "administrator_model_turn_budget_exhausted",
            "error_code": "administrator_model_turn_budget_exhausted",
            "message_key": "clawd.task.budget_exhausted",
            "retryable": true,
            "task_lifecycle": {
                "state": "failed",
                "reason_code": "budget_exhausted"
            }
        }),
    );

    assert!(
        record_child_task_terminal_projection(&state, "task-child-budget-limit", &payload,)
            .expect("record budget exhausted child")
    );
    let result = stored_result_json(&state, "task-child-budget-limit");
    assert_eq!(result["child_task_result"]["status"], "failed");
    assert_eq!(
        result["child_task_result"]["error_code"],
        "administrator_model_turn_budget_exhausted"
    );
    assert_eq!(result["child_task_result"]["retryable"], true);
    assert_eq!(result["task_lifecycle"]["state"], "failed");
    assert!(result["task_lifecycle"]["timeout_class"].is_null());
    assert_ne!(result["task_lifecycle"]["execution_state"], "timed_out");
}

#[test]
fn child_timeout_projection_blocks_required_parent_after_restart() {
    let temp = TempDirGuard::new("child_timeout_restart");
    let db_path = temp.path.join("tasks.sqlite");
    let first_state = file_backed_state_with_schema(&db_path);
    let parent_payload = json!({"text": "visible parent request"});
    insert_task(
        &first_state,
        "task-parent-timeout-restart",
        "running",
        &parent_payload,
        &json!({
            "child_task_ids": ["task-child-timeout-restart"],
            "text": "visible parent prose"
        }),
    );
    let spec = sample_child_spec(
        "task-parent-timeout-restart",
        "task-child-timeout-restart",
        true,
    );
    let payload = child_payload(&spec);
    insert_task(
        &first_state,
        "task-child-timeout-restart",
        "timeout",
        &payload,
        &json!({
            "text": "visible child timeout prose",
            "error_text": "visible child timeout error"
        }),
    );
    drop(first_state);

    let restarted_state = file_backed_state_with_schema(&db_path);
    assert!(record_child_task_terminal_projection(
        &restarted_state,
        "task-child-timeout-restart",
        &payload,
    )
    .expect("record child timeout projection after restart"));

    let child = stored_result_json(&restarted_state, "task-child-timeout-restart");
    assert_eq!(child["child_task_result"]["status"], "timed_out");
    assert_eq!(child["child_task_result"]["required"], true);
    assert!(child["child_task_result"].get("text").is_none());
    assert!(child["child_task_result"].get("error_text").is_none());

    let parent = stored_result_json(&restarted_state, "task-parent-timeout-restart");
    let merge = &parent["child_task_merge"];
    assert_eq!(merge["parent_continuation"]["status"], "blocked");
    assert_eq!(
        merge["parent_continuation"]["reason_code"],
        "required_child_failed"
    );
    assert_eq!(merge["merge"]["required_failed_count"], 1);
    assert_eq!(merge["merge"]["parent_can_continue"], false);
    assert!(merge
        .to_string()
        .find("visible child timeout prose")
        .is_none());
    assert!(merge
        .to_string()
        .find("visible child timeout error")
        .is_none());
}

#[test]
fn parent_child_merge_recovers_child_ids_from_nested_journal_observations() {
    let temp = TempDirGuard::new("nested_child_ids");
    let db_path = temp.path.join("tasks.sqlite");
    let state = file_backed_state_with_schema(&db_path);
    insert_task(
        &state,
        "task-parent-nested-children",
        "running",
        &json!({"text": "visible parent request"}),
        &json!({
            "text": "checkpointed parent payload",
            "task_journal": {
                "summary": {
                    "task_observations": [
                        {
                            "owner_layer": "subagent_runtime",
                            "child_task_enqueue": {
                                "child_task_ids": ["task-child-nested-ok"]
                            }
                        }
                    ]
                }
            }
        }),
    );
    insert_task(
        &state,
        "task-child-nested-ok",
        "succeeded",
        &json!({"text": "child payload"}),
        &json!({
            "child_task_result": {
                "schema_version": 1,
                "parent_task_id": "task-parent-nested-children",
                "child_task_id": "task-child-nested-ok",
                "role": "review",
                "required": true,
                "status": "succeeded",
                "permission_profile": "read_only",
                "merge_policy": "structured_findings",
                "evidence_refs": ["task:task-child-nested-ok:result_json"],
                "finding_refs": ["child_task:task-child-nested-ok:structured_result"]
            }
        }),
    );

    let merge = refresh_parent_child_task_merge(&state, "task-parent-nested-children")
        .expect("refresh parent merge")
        .expect("nested child merge");

    assert_eq!(merge["parent_continuation"]["status"], "ready");
    assert_eq!(merge["child_task_ids"][0], "task-child-nested-ok");
    assert_eq!(merge["merge"]["required_failed_count"], 0);
    assert_eq!(
        merge["merge"]["finding_refs"][0],
        "child_task:task-child-nested-ok:structured_result"
    );
}

#[test]
fn child_completion_wakes_parent_once_without_respawning_across_repeated_waits() {
    let temp = TempDirGuard::new("child_parent_wakeup");
    let db_path = temp.path.join("tasks.sqlite");
    let state = file_backed_state_with_schema(&db_path);
    let parent_task_id = "task-parent-wakeup";
    let child_task_id = "task-child-wakeup";
    let checkpoint_id = "checkpoint-child-wait";
    insert_task(
        &state,
        parent_task_id,
        "running",
        &json!({"text": "parent"}),
        &json!({
            "child_task_ids": [child_task_id],
            "task_lifecycle": {
                "schema_version": 2,
                "state": "waiting",
                "execution_state": "waiting",
                "checkpoint_id": checkpoint_id,
                "next_check_after": i64::MAX,
                "join_wait_ms": 30_000,
                "join_wait_expires_child": false
            },
            "task_checkpoint": {
                "schema_version": 1,
                "checkpoint_id": checkpoint_id,
                "boundary_context": {},
                "last_successful_round": null,
                "last_successful_step": null,
                "pending_action": null,
                "observations": [],
                "capability_results": [],
                "evidence_refs": [],
                "artifact_refs": [],
                "completed_side_effect_refs": [],
                "budget": {
                    "round": 1,
                    "step": 1,
                    "llm_calls": 1,
                    "tool_calls": 0,
                    "elapsed_ms": 10,
                    "llm_elapsed_ms": 10,
                    "tool_elapsed_ms": 0
                },
                "attempt_ledger": null,
                "pending_async_job": null,
                "repair_signal": null,
                "resume_entrypoint": "next_planner_round"
            }
        }),
    );
    let spec = sample_child_spec(parent_task_id, child_task_id, true);
    let payload = child_payload(&spec);
    insert_task(
        &state,
        child_task_id,
        "succeeded",
        &payload,
        &json!({"status_code": "ok"}),
    );

    assert!(
        record_child_task_terminal_projection(&state, child_task_id, &payload)
            .expect("first completion projection")
    );
    let first = stored_result_json(&state, parent_task_id);
    assert_eq!(first["task_lifecycle"]["resume_due"], true);
    assert_eq!(
        first["task_lifecycle"]["resume_input"]["resume_reason"],
        "child_tasks_settled"
    );
    assert_eq!(first["child_task_ids"], json!([child_task_id]));

    assert!(
        record_child_task_terminal_projection(&state, child_task_id, &payload)
            .expect("repeated completion projection")
    );
    let repeated = stored_result_json(&state, parent_task_id);
    assert_eq!(repeated["child_task_ids"], json!([child_task_id]));
    assert_eq!(
        repeated["task_lifecycle"]["control_request"]["requested_at"],
        first["task_lifecycle"]["control_request"]["requested_at"]
    );
    assert_eq!(repeated["child_task_merge"]["terminal_child_count"], 1);
}

#[test]
fn scheduler_persists_and_serializes_overlapping_local_worktree_children() {
    let temp = TempDirGuard::new("writer_profile_capacity");
    let db_path = temp.path.join("tasks.sqlite");
    let mut state = file_backed_state_with_schema(&db_path);
    state.worker.queue_limit = 2;
    let parent_task_id = "task-parent-writer-capacity";
    insert_task(
        &state,
        parent_task_id,
        "running",
        &json!({"text": "parent", "memory_mode": "isolated"}),
        &json!({}),
    );
    let mut writer = sample_child_spec(parent_task_id, "task-child-writer", true);
    writer.role = "writer".to_string();
    writer.permission_profile = ChildTaskPermissionProfile::LocalWorktree;
    writer.scope["allowed_capabilities"] = json!(["filesystem.write_text"]);
    let mut worker = sample_child_spec(parent_task_id, "task-child-worker", true);
    worker.role = "worker".to_string();
    worker.permission_profile = ChildTaskPermissionProfile::LocalWorktree;
    worker.scope["allowed_capabilities"] = json!(["filesystem.write_text"]);
    let parent = ChildTaskParentContext {
        parent_task_id: parent_task_id.to_string(),
        user_id: 42,
        chat_id: 7,
        user_key: Some("test-key".to_string()),
        channel: "ui".to_string(),
        external_user_id: None,
        external_chat_id: None,
        execution_policy_stamp: None,
        interactive_approval_available: true,
    };

    let scheduled = enqueue_child_task_specs(&state, &parent, &[writer, worker], 4, 1, 2)
        .expect("schedule bounded writer children");

    assert_eq!(scheduled["queued_child_count"], 2);
    assert_eq!(scheduled["scheduler"]["scheduled_child_count"], 2);
    assert_eq!(scheduled["scheduler"]["ready_child_count"], 1);
    assert_eq!(scheduled["scheduler"]["blocked_child_count"], 1);
    assert_eq!(
        scheduled["scheduler"]["blocked_child_tasks"][0]["readiness"],
        "blocked_dependency"
    );
    assert_eq!(
        scheduled["child_task_graph"]["edges"][0]["edge_kind"],
        "path_ownership_serialization"
    );
    let db = state.core.db.get().expect("get db");
    for id in ["task-child-writer", "task-child-worker"] {
        let stored: String = db
            .query_row(
                "SELECT payload_json FROM tasks WHERE task_id=?1",
                rusqlite::params![id],
                |row| row.get(0),
            )
            .expect("persisted batch payload");
        let payload: Value = serde_json::from_str(&stored).expect("child payload");
        assert_eq!(payload["memory_mode"], "isolated");
        assert_eq!(payload["child_execution"]["result_projection_version"], 2);
    }
}

#[test]
fn inline_child_starts_with_independent_running_claim_and_graph_node() {
    let temp = TempDirGuard::new("inline_child_claim");
    let db_path = temp.path.join("tasks.sqlite");
    let state = file_backed_state_with_schema(&db_path);
    let parent_task_id = "task-parent-inline";
    insert_task(
        &state,
        parent_task_id,
        "running",
        &json!({"text": "parent", "memory_mode": "isolated"}),
        &json!({}),
    );
    let spec = sample_child_spec(parent_task_id, "task-child-inline", true);
    let parent = ChildTaskParentContext {
        parent_task_id: parent_task_id.to_string(),
        user_id: 42,
        chat_id: 7,
        user_key: Some("test-key".to_string()),
        channel: "ui".to_string(),
        external_user_id: Some("external-user".to_string()),
        external_chat_id: Some("external-chat".to_string()),
        execution_policy_stamp: Some(json!({
            "schema_version": 1,
            "execution_mode": "configured"
        })),
        interactive_approval_available: true,
    };

    let (claimed, payload) =
        start_inline_child_task(&state, &parent, &spec).expect("start inline child");

    assert_eq!(claimed.task_id, "task-child-inline");
    assert_eq!(claimed.claim_attempt, 1);
    assert!(crate::memory::settings::isolated(&claimed));
    assert_eq!(payload["memory_mode"], "isolated");
    assert_ne!(claimed.task_id, parent_task_id);
    assert_eq!(payload["task_role"], "subagent_child");
    assert_eq!(payload["child_execution"]["result_projection_version"], 2);
    assert_eq!(
        payload[crate::task_execution_policy::POLICY_PAYLOAD_FIELD]["execution_mode"],
        "configured"
    );
    let db = state.core.db.get().expect("get db");
    let row: (String, Option<String>, i64, String) = db
        .query_row(
            "SELECT status, lease_owner, claim_attempt, payload_json
             FROM tasks WHERE task_id = ?1",
            rusqlite::params![claimed.task_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read child task");
    assert_eq!(row.0, "running");
    assert_eq!(row.1.as_deref(), Some(state.worker.worker_id.as_str()));
    assert_eq!(row.2, 1);
    let stored_payload: Value = serde_json::from_str(&row.3).expect("parse child payload");
    assert_eq!(stored_payload["parent_task_id"], parent_task_id);
    assert_eq!(stored_payload["memory_mode"], "isolated");
    assert_eq!(
        stored_payload["child_execution"]["result_projection_version"],
        2
    );
    let readiness: String = db
        .query_row(
            "SELECT readiness FROM child_task_graph_nodes WHERE child_task_id = ?1",
            rusqlite::params![claimed.task_id],
            |row| row.get(0),
        )
        .expect("read child graph node");
    assert_eq!(readiness, "running");
}

#[test]
fn child_result_budget_origin_comes_from_frozen_contract_not_the_child_answer() {
    let request = json!({"schema_version":1,"origin":"caller","supplied":true,
        "max_tokens_explicitly_requested":false,"values":{"max_tool_calls":2}});
    let payload = json!({"child_task_contract":{"parent_task_id":"parent","child_task_id":"child",
        "budget":{"max_tokens":1000000,"max_tool_calls":2},
        "scope":{"budget_request":request,"allowed_capabilities":["filesystem.read_text_range"],"capability_call_limits":[{"capability":"filesystem.read_text_range","max_calls":2}]}}});
    let result = child_task_result_projection(
        "failed",
        &payload,
        &json!({
        "budget_request":{"max_tokens_explicitly_requested":true},"effective_allowed_capabilities":["filesystem.write_text"],"effective_budget":{"max_tokens":9999999}}),
    );
    assert_eq!(result["budget_request"], request);
    assert_eq!(result["effective_budget"]["max_tokens"], 1000000);
    assert_eq!(
        result["effective_allowed_capabilities"],
        json!(["filesystem.read_text_range"])
    );
    assert_eq!(
        result["effective_capability_call_limits"][0]["max_calls"],
        2
    );
    let legacy = child_task_result_projection("failed", &json!({}), &json!({}));
    assert!(legacy["budget_request"].is_null());
    assert!(legacy["effective_allowed_capabilities"].is_null());
}
