use serde_json::Value;
use std::path::{Component, Path, PathBuf};

use crate::{AppState, ClaimedTask};

#[path = "builtin_browser_session.rs"]
mod builtin_browser_session;
#[path = "builtin_child_task_patch.rs"]
mod builtin_child_task_patch;
#[path = "builtin_code_index.rs"]
mod builtin_code_index;
#[path = "builtin_list_dir.rs"]
mod builtin_list_dir;
#[path = "builtin_memory_store.rs"]
mod builtin_memory_store;
#[path = "builtin_pty_session.rs"]
mod builtin_pty_session;
#[path = "builtin_read_file.rs"]
mod builtin_read_file;
#[path = "builtin_run_cmd.rs"]
mod builtin_run_cmd;
#[path = "builtin_schedule.rs"]
mod builtin_schedule;
#[path = "builtin_task_plan.rs"]
mod builtin_task_plan;
#[path = "builtin_workspace_checkpoint_json.rs"]
mod builtin_workspace_checkpoint_json;
#[path = "builtin_workspace_mutation.rs"]
mod builtin_workspace_mutation;
#[path = "builtin_task_files.rs"]
mod builtin_task_files;
#[path = "builtin_workspace_patch.rs"]
mod builtin_workspace_patch;
#[path = "builtin_workspace_replace.rs"]
mod builtin_workspace_replace;
#[cfg(all(test, target_os = "linux"))]
#[path = "builtin_workspace_checkpoint_read_tests.rs"]
mod checkpoint_read_tests;
#[cfg(test)]
#[path = "builtin_workspace_test_support.rs"]
mod workspace_test_support;
use builtin_child_task_patch::execute_child_task_patch;
#[cfg(test)]
pub(crate) use builtin_run_cmd::run_safe_command;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use builtin_run_cmd::run_safe_command_with_sandbox;
use builtin_run_cmd::{
    command_has_shell_background_operator, looks_detached_background_command,
    prepare_durable_pty_command, run_cmd_checkpoint_claim_markers,
    run_cmd_claims_runtime_checkpoint_without_async_start, run_safe_command_detailed,
    start_async_command, RunSafeCommandError,
};
use builtin_schedule::execute_schedule_workflow_for_task;
use builtin_workspace_mutation::{
    pre_dispatch_replan_error, run_authorized_mutation_with_policy, MutationAfterShape,
};
use builtin_workspace_patch::execute_workspace_patch;

fn builtin_error(
    skill: &str,
    error_kind: &str,
    error_text: impl Into<String>,
    requested_path: Option<&str>,
    resolved_path: Option<&Path>,
    extra: Option<Value>,
) -> String {
    let error_text = error_text.into();
    let mut payload = extra.unwrap_or(Value::Null);
    if !payload.is_object() {
        payload = serde_json::json!({});
    }
    if let Some(object) = payload.as_object_mut() {
        if let Some(path) = requested_path
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            object.insert(
                "requested_path".to_string(),
                Value::String(path.to_string()),
            );
        }
        if let Some(path) = resolved_path {
            object.insert(
                "resolved_path".to_string(),
                Value::String(path.display().to_string()),
            );
        }
    }
    crate::skills::structured_skill_error_from_parts(
        skill,
        error_kind,
        &error_text,
        Some(std::env::consts::OS),
        Some(payload),
    )
}

fn checkpoint_commit_unconfirmed_error(
    source: &str,
    message_key: &str,
    task_id: &str,
    checkpoint_id: &str,
    failure_phase: &str,
    cause: String,
) -> String {
    builtin_error(
        source,
        "checkpoint_commit_unconfirmed",
        "checkpoint_commit_unconfirmed",
        None,
        None,
        Some(serde_json::json!({
            "error_code": "checkpoint_commit_unconfirmed",
            "message_key": message_key,
            "task_id": task_id,
            "checkpoint_id": checkpoint_id,
            "retryable": false,
            "complete": false,
            "failure_phase": failure_phase,
            "commit_state": "unknown",
            "side_effect_applied": null,
            "compensation_attempted": false,
            "checkpoint_cleanup_attempted": false,
            "cause": cause,
            "artifact_refs": [{
                "kind": "workspace_checkpoint",
                "ref": format!("workspace_checkpoint:{checkpoint_id}"),
            }],
            "recovery": {
                "tool": builtin_workspace_patch::TOOL_NAME,
                "action": "diff",
                "checkpoint_id": checkpoint_id,
                "auto_retry": false,
            },
        })),
    )
}

fn io_error_kind(err: &std::io::Error) -> &'static str {
    if crate::runtime::host_filesystem::HostFilesystemPolicy::is_private_access_denied(err) {
        return "host_private_directory_access_denied";
    }
    match err.kind() {
        std::io::ErrorKind::NotFound => "not_found",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        std::io::ErrorKind::AlreadyExists => "already_exists",
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidData => "invalid_args",
        std::io::ErrorKind::IsADirectory => "is_directory",
        std::io::ErrorKind::NotADirectory => "not_a_directory",
        _ => "io_error",
    }
}

fn io_builtin_error(
    skill: &str,
    operation: &str,
    err: &std::io::Error,
    requested_path: Option<&str>,
    resolved_path: Option<&Path>,
) -> String {
    let target = resolved_path
        .map(|path| path.display().to_string())
        .or_else(|| requested_path.map(str::to_string))
        .unwrap_or_else(|| "<unknown>".to_string());
    builtin_error(
        skill,
        io_error_kind(err),
        format!("{operation} failed for {target}: {err}"),
        requested_path,
        resolved_path,
        None,
    )
}

#[cfg(test)]
pub(crate) async fn execute_builtin_skill_for_task(
    state: &AppState,
    task: &ClaimedTask,
    skill_name: &str,
    args: &Value,
) -> Result<String, String> {
    execute_builtin_skill_for_task_with_resource_lease(state, task, skill_name, args, None).await
}

pub(crate) async fn execute_builtin_skill_for_task_with_resource_lease(
    state: &AppState,
    task: &ClaimedTask,
    skill_name: &str,
    args: &Value,
    resource_lease: Option<crate::resource_scheduler::ResourceLease>,
) -> Result<String, String> {
    if skill_name != "schedule" {
        return execute_builtin_skill_with_task_and_resource_lease(
            state,
            Some(task),
            skill_name,
            args,
            resource_lease,
        )
        .await;
    }
    let map = ensure_args_object(args)?;
    let action = required_string(map, "action")?.trim().to_ascii_lowercase();
    if action != "compile" {
        return execute_schedule_workflow_for_task(state, task, map, args, &action).await;
    }
    ensure_only_keys(map, &["action", "text"])?;
    let text = required_string(map, "text")?;
    let intent = crate::schedule_service::parse_schedule_intent(state, task, text)
        .await
        .ok_or_else(|| "schedule_intent_not_detected".to_string())?;
    serde_json::to_string(&intent).map_err(|e| format!("serialize schedule intent failed: {e}"))
}

/// Test-only helper: 没有 `task` 上下文时调用 builtin skill。
///
/// 生产链路一律走 [`execute_builtin_skill_for_task`]，不要再新增对此函数的依赖
/// （会绕过 LLM 预算 / model_io 日志 / provider fallback 链路）。
#[cfg(test)]
pub(crate) async fn execute_builtin_skill(
    state: &AppState,
    skill_name: &str,
    args: &Value,
) -> Result<String, String> {
    execute_builtin_skill_with_task(state, None, skill_name, args).await
}

#[cfg(test)]
pub(crate) async fn execute_builtin_skill_with_task(
    state: &AppState,
    task: Option<&ClaimedTask>,
    skill_name: &str,
    args: &Value,
) -> Result<String, String> {
    execute_builtin_skill_with_task_and_resource_lease(state, task, skill_name, args, None).await
}

async fn execute_builtin_skill_with_task_and_resource_lease(
    state: &AppState,
    task: Option<&ClaimedTask>,
    skill_name: &str,
    args: &Value,
    resource_lease: Option<crate::resource_scheduler::ResourceLease>,
) -> Result<String, String> {
    let execution_policy = task
        .map(|task| crate::task_execution_policy::effective_policy_for_task(state, task))
        .unwrap_or_else(|| crate::task_execution_policy::configured_policy(state));
    let policy_token = format!("skill:{skill_name}");
    let capability_token = super::action_scoped_planner_mapping(state, skill_name, args)
        .map(|mapping| format!("capability:{}", mapping.name));
    let tokens: Vec<&str> = std::iter::once(policy_token.as_str()).chain(capability_token.as_deref()).collect();
    if !crate::skills::task_tools_allowed(state, task, &tokens) {
        return Err(crate::skills::policy_block_error(
            "skill_policy_denied",
            vec![
                format!("skill: {skill_name}"),
                format!("policy_token: {policy_token}"),
            ],
            vec![
                "action=execute_builtin_skill".to_string(),
                "policy=tools_policy".to_string(),
                "required_decision=allow".to_string(),
            ],
        ));
    }

    let map = ensure_args_object(args)?;
    match skill_name {
        builtin_task_files::TOOL_NAME => builtin_task_files::execute(state, task, args).await,
        "browser_session" => {
            builtin_browser_session::execute(state, task, map, resource_lease).await
        }
        "memory_store" => builtin_memory_store::execute(state, task, map).await,
        "code_index" => {
            let workspace_root = state.skill_rt.files_root().clone();
            let filesystem = state.skill_rt.host_filesystem.clone();
            let backend = state.skill_rt.tools_policy.sandbox_backend;
            let args = args.clone();
            tokio::task::spawn_blocking(move || {
                builtin_code_index::execute(&workspace_root, &args, &filesystem, backend)
            })
            .await
            .map_err(|error| {
                builtin_error(
                    "code_index",
                    "worker_join_failed",
                    format!("code_index.worker_join_failed error={error}"),
                    None,
                    None,
                    None,
                )
            })?
            .map_err(|error| {
                builtin_error(
                    "code_index",
                    error.code,
                    error.detail,
                    None,
                    None,
                    error.extra,
                )
            })
        }
        "read_file" => {
            ensure_only_keys(map, &["path", "start_byte", "max_bytes"])?;
            let path = required_string(map, "path")?;
            let real_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                path,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            if real_path.is_dir() {
                return Err(builtin_error(
                    "read_file",
                    "is_directory",
                    format!(
                        "read_file requires a file, but target is a directory: {}",
                        real_path.display()
                    ),
                    Some(path),
                    Some(&real_path),
                    None,
                ));
            }
            let start_byte = map.get("start_byte").and_then(Value::as_u64).unwrap_or(0);
            let max_bytes = optional_usize(map, "max_bytes");
            let workspace_scoped =
                builtin_path_is_workspace_scoped(state.skill_rt.files_root(), &real_path);
            let value = builtin_read_file::read_file_page(
                path,
                &real_path,
                workspace_scoped.then_some(state.skill_rt.files_root().as_path()),
                &state.skill_rt.host_filesystem,
                start_byte,
                max_bytes,
            )
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "{}{}",
                        super::READ_FILE_NOT_FOUND_PREFIX,
                        real_path.display()
                    )
                } else {
                    io_builtin_error("read_file", "read file", &err, Some(path), Some(&real_path))
                }
            })?;
            Ok(value.to_string())
        }
        "write_file" => {
            ensure_only_keys(
                map,
                &[
                    "path",
                    "content",
                    "append",
                    "mode",
                    "create_parents",
                    "parents",
                    "deliver_to_user",
                    "replaces_artifact_refs",
                ],
            )?;
            let path = required_string(map, "path")?;
            let content = required_string(map, "content")?;
            let append = write_file_append_flag(map).map_err(pre_dispatch_replan_error)?;
            super::generated_file_delivery::validate(map, builtin_task_id(task), append)
                .map_err(pre_dispatch_replan_error)?;
            let create_parents =
                write_file_create_parents_flag(map).map_err(pre_dispatch_replan_error)?;
            let effective_path =
                crate::ensure_default_file_path(state.skill_rt.files_root(), path);
            let real_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                &effective_path,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            let action = if append { "append_text" } else { "write_text" };
            run_authorized_mutation_with_policy(
                state.skill_rt.files_root(),
                builtin_task_id(task),
                action,
                &real_path,
                MutationAfterShape::RegularFile,
                builtin_allows_path_outside_workspace(state, task),
                &state.skill_rt.host_filesystem,
                || {
                    let workspace_scoped = builtin_path_is_workspace_scoped(
                        state.skill_rt.files_root(),
                        &real_path,
                    );
                    if append {
                        let mut bytes = match state.skill_rt.host_filesystem.read_file(
                            workspace_scoped.then_some(state.skill_rt.files_root().as_path()),
                            &real_path,
                        ) {
                            Ok(bytes) => bytes,
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                            Err(err) => {
                                return Err(io_builtin_error(
                                    "write_file",
                                    "read_before_append",
                                    &err,
                                    Some(path),
                                    Some(&real_path),
                                ));
                            }
                        };
                        if append_needs_line_separator(&bytes, content) {
                            bytes.push(b'\n');
                        }
                        bytes.extend_from_slice(content.as_bytes());
                        atomic_write_builtin_file(
                            state.skill_rt.files_root(),
                            &real_path,
                            &bytes,
                            create_parents,
                            workspace_scoped,
                            &state.skill_rt.host_filesystem,
                        )
                        .map_err(|err| {
                            io_builtin_error(
                                "write_file",
                                "atomic_append_file",
                                &err,
                                Some(path),
                                Some(&real_path),
                            )
                        })?;
                    } else {
                        atomic_write_builtin_file(
                            state.skill_rt.files_root(),
                            &real_path,
                            content.as_bytes(),
                            create_parents,
                            workspace_scoped,
                            &state.skill_rt.host_filesystem,
                        )
                        .map_err(|err| {
                            io_builtin_error(
                                "write_file",
                                "atomic_write_file",
                                &err,
                                Some(path),
                                Some(&real_path),
                            )
                        })?;
                    }
                    Ok(())
                },
            )
        }
        "list_dir" => {
            ensure_only_keys(
                map,
                &["path", "names_only", "limit", "max_entries", "cursor"],
            )?;
            let path = optional_string(map, "path").unwrap_or(".");
            let max_entries = optional_usize(map, "limit")
                .or_else(|| optional_usize(map, "max_entries"))
                .map(|value| value.clamp(1, 200))
                .unwrap_or(200);
            let requested_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                path,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            let real_path = if requested_path.is_dir() {
                requested_path
            } else {
                match crate::delivery_utils::resolve_directory_locator_for_execution(
                    path,
                    &state.skill_rt.default_locator_search_dir,
                ) {
                    Some(crate::delivery_utils::DirectoryLocatorExecutionResolution::Resolved(
                        directory,
                    )) => directory,
                    Some(
                        crate::delivery_utils::DirectoryLocatorExecutionResolution::MultipleCandidates(
                            candidates,
                        ),
                    ) => {
                        let candidates = candidates
                            .into_iter()
                            .map(|candidate| candidate.display().to_string())
                            .collect::<Vec<_>>()
                            ;
                        return Err(builtin_error(
                            "list_dir",
                            "ambiguous_target",
                            format!(
                                "directory locator matched multiple candidates: {}",
                                candidates.join("; ")
                            ),
                            Some(path),
                            None,
                            Some(serde_json::json!({ "candidates": candidates })),
                        ));
                    }
                    Some(crate::delivery_utils::DirectoryLocatorExecutionResolution::NotFound) => {
                        return Err(builtin_error(
                            "list_dir",
                            "not_found",
                            format!("directory not found under system root and project root: {path}"),
                            Some(path),
                            Some(&requested_path),
                            None,
                        ));
                    }
                    None => requested_path,
                }
            };
            if !real_path.exists() {
                return Err(builtin_error(
                    "list_dir",
                    "not_found",
                    format!("directory not found: {}", real_path.display()),
                    Some(path),
                    Some(&real_path),
                    None,
                ));
            }
            if !real_path.is_dir() {
                return Err(builtin_error(
                    "list_dir",
                    "not_a_directory",
                    format!("list_dir requires a directory: {}", real_path.display()),
                    Some(path),
                    Some(&real_path),
                    None,
                ));
            }
            let cursor = map.get("cursor").and_then(Value::as_u64).unwrap_or(0);
            let cursor = usize::try_from(cursor).map_err(|_| {
                builtin_error(
                    "list_dir",
                    "invalid_cursor",
                    "list_dir cursor exceeds this platform's addressable range",
                    Some(path),
                    Some(&real_path),
                    None,
                )
            })?;
            let workspace_scope = (!builtin_allows_path_outside_workspace(state, task))
                .then_some(state.skill_rt.files_root().as_path());
            match builtin_list_dir::list_directory_page(
                path,
                &real_path,
                workspace_scope,
                &state.skill_rt.host_filesystem,
                cursor,
                max_entries,
            ) {
                Ok(value) => Ok(value.to_string()),
                Err(builtin_list_dir::ListDirError::Io(err)) => Err(io_builtin_error(
                    "list_dir",
                    "read directory",
                    &err,
                    Some(path),
                    Some(&real_path),
                )),
                Err(builtin_list_dir::ListDirError::CursorOutOfRange { cursor, total }) => {
                    Err(builtin_error(
                        "list_dir",
                        "cursor_out_of_range",
                        format!("list_dir cursor {cursor} exceeds total entry count {total}"),
                        Some(path),
                        Some(&real_path),
                        Some(serde_json::json!({ "cursor": cursor, "total_count": total })),
                    ))
                }
            }
        }
        "run_cmd" => {
            ensure_only_keys(
                map,
                &[
                    "action",
                    "command",
                    "cwd",
                    "timeout_seconds",
                    "disable_timeout",
                    "idle_timeout_seconds",
                    "max_output_bytes",
                    "max_bytes",
                    "async_start",
                    "poll_after_seconds",
                    "expires_in_seconds",
                    "session_id",
                    "data",
                    "data_base64",
                    "append_newline",
                    "cursor",
                    "rows",
                    "cols",
                    "signal",
                    "_clawd_async_job_id",
                    "_clawd_async_job_dir",
                    "_clawd_async_poll_after_seconds",
                    "_clawd_async_expires_at",
                    "_clawd_async_runtime_timeout_seconds",
                    "_clawd_async_runtime_deadline_at",
                    "_clawd_async_retention_deadline_at",
                    "_clawd_async_terminate_grace_seconds",
                ],
            )?;
            let action = optional_string(map, "action")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or_default();
            if action == crate::execution_recipe::COMMAND_PERMISSION_PREVIEW {
                let command = required_string(map, "command")?;
                let preview = crate::verifier::preview_command_permission_decision(
                    state,
                    task,
                    command,
                    optional_string(map, "cwd"),
                    crate::skills::task_allows_sudo(state, task),
                );
                return serde_json::to_string(&preview)
                    .map_err(|err| format!("permission_preflight_serialize_failed:{err}"));
            }
            if action == "preview_background_command" {
                let command = required_string(map, "command")?;
                let cwd = optional_string(map, "cwd").unwrap_or(".");
                let poll_after_seconds = map
                    .get("poll_after_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(2)
                    .clamp(1, 3_600);
                let expires_in_seconds = map
                    .get("expires_in_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(state.skill_rt.cmd_async_retention_seconds)
                    .max(poll_after_seconds.saturating_add(1));
                let now_ts = crate::now_ts_u64();
                let task_ref = task
                    .map(|claimed| claimed.task_id.as_str())
                    .unwrap_or("direct");
                let preview_ref = format!("dry_run:{task_ref}");
                let permission = crate::verifier::preview_command_permission_decision(
                    state,
                    task,
                    command,
                    Some(cwd),
                    crate::skills::task_allows_sudo(state, task),
                );
                let preview = serde_json::json!({
                    "schema_version": 1,
                    "action": "preview_background_command",
                    "status": "dry_run",
                    "message_key": "clawd.run_cmd.preview_background_command.dry_run",
                    "dry_run": true,
                    "synthetic": true,
                    "preview_only": true,
                    "would_execute_command": false,
                    "would_start_process": false,
                    "would_mutate": false,
                    "command": command,
                    "cwd": cwd,
                    "checkpoint_id": format!("{preview_ref}:checkpoint"),
                    "poll_ref": format!("{preview_ref}:poll"),
                    "cancel_ref": format!("{preview_ref}:cancel"),
                    "next_check_after": now_ts.saturating_add(poll_after_seconds),
                    "poll_after_seconds": poll_after_seconds,
                    "expires_at": now_ts.saturating_add(expires_in_seconds),
                    "resume_entrypoint": "poll_async_job",
                    "checkpoint_state": "background",
                    "adapter_kind": "local_process_poll",
                    "permission": permission,
                });
                return serde_json::to_string(&preview)
                    .map_err(|err| format!("background_preview_serialize_failed:{err}"));
            }
            if builtin_pty_session::is_existing_session_action(action) {
                return builtin_pty_session::execute_existing_session_action(
                    state.skill_rt.files_root(),
                    task,
                    action,
                    map,
                )
                .await
                .map_err(|error| {
                    super::structured_skill_error_from_parts(
                        "run_cmd",
                        error.kind,
                        error.code,
                        Some(std::env::consts::OS),
                        Some(error.extra),
                    )
                });
            }
            let host_private_directories = state.skill_rt.host_filesystem.process_directories().map_err(|_| {
                builtin_error(
                    skill_name, "permission_denied", "host_private_directory_changed", None, None,
                    Some(serde_json::json!({"side_effect_applied":false,"failure_phase":"pre_dispatch","retryable":false})),
                )
            })?;
            let cwd = optional_string(map, "cwd").unwrap_or(".");
            let cwd_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                cwd,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            let command = optional_string(map, "command")
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .ok_or_else(|| {
                    pre_dispatch_replan_error(builtin_error(
                        skill_name,
                        "invalid_input",
                        "run_cmd.command_required",
                        None,
                        None,
                        None,
                    ))
                })?;
            if command.len() > state.skill_rt.max_cmd_length {
                return Err(pre_dispatch_replan_error(builtin_error(
                    skill_name,
                    "invalid_input",
                    "run_cmd.command_too_long",
                    None,
                    None,
                    Some(serde_json::json!({"details": {
                        "actual_bytes": command.len(),
                        "max_bytes": state.skill_rt.max_cmd_length,
                    }})),
                )));
            }
            if action == "exec" && map.get("timeout_seconds").is_some() {
                return Err(builtin_error(
                    "run_cmd",
                    "invalid_input",
                    "run_cmd_deadline_capability_required",
                    None,
                    None,
                    Some(serde_json::json!({
                        "error_code": "run_cmd_deadline_capability_required",
                        "message_key": "clawd.run_cmd.deadline_capability_required",
                        "required_capability": "system.run_command_with_deadline",
                        "retryable": true,
                    })),
                ));
            }
            if action == "exec_with_deadline" && map.get("timeout_seconds").is_none() {
                return Err(builtin_error(
                    "run_cmd",
                    "invalid_input",
                    "run_cmd_timeout_required",
                    None,
                    None,
                    Some(serde_json::json!({
                        "error_code": "run_cmd_timeout_required",
                        "message_key": "clawd.run_cmd.timeout_required",
                        "required_arg": "timeout_seconds",
                        "retryable": true,
                    })),
                ));
            }
            let timeout_seconds = if action == "exec" {
                state.skill_rt.cmd_timeout_seconds
            } else {
                map.get("timeout_seconds")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(state.skill_rt.cmd_timeout_seconds)
            };
            let idle_timeout_seconds = map
                .get("idle_timeout_seconds")
                .and_then(|v| v.as_u64())
                .unwrap_or(state.skill_rt.cmd_idle_timeout_seconds);
            let max_output_bytes = map
                .get("max_output_bytes")
                .and_then(|v| v.as_u64())
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(state.skill_rt.cmd_max_output_bytes);
            let async_start = map
                .get("async_start")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            let disable_timeout = action == "exec_without_deadline"
                || map
                    .get("disable_timeout")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            if disable_timeout && map.get("timeout_seconds").is_some() {
                return Err(builtin_error(
                    "run_cmd",
                    "invalid_input",
                    "run_cmd_timeout_conflict",
                    None,
                    None,
                    Some(serde_json::json!({
                        "error_code": "run_cmd_timeout_conflict",
                        "message_key": "clawd.run_cmd.timeout_conflict",
                        "conflicting_args": ["disable_timeout", "timeout_seconds"],
                        "retryable": false,
                    })),
                ));
            }
            if disable_timeout && !async_start {
                return Err(builtin_error(
                    "run_cmd",
                    "invalid_input",
                    "run_cmd_disable_timeout_requires_async_start",
                    None,
                    None,
                    Some(serde_json::json!({
                        "error_code": "run_cmd_disable_timeout_requires_async_start",
                        "message_key": "clawd.run_cmd.disable_timeout_requires_async_start",
                        "required_arg": "async_start",
                        "retryable": false,
                    })),
                ));
            }
            if disable_timeout && !task.is_some_and(|task| super::task_is_admin(state, task)) {
                return Err(builtin_error(
                    "run_cmd",
                    "permission_denied",
                    "run_cmd_disable_timeout_requires_admin",
                    None,
                    None,
                    Some(serde_json::json!({
                        "error_code": "run_cmd_disable_timeout_requires_admin",
                        "message_key": "clawd.run_cmd.disable_timeout_requires_admin",
                        "retryable": false,
                    })),
                ));
            }
            if action == "terminal_start" {
                if async_start {
                    return Err(builtin_error(
                        "run_cmd",
                        "invalid_input",
                        "terminal_start_async_flag_conflict",
                        None,
                        None,
                        Some(serde_json::json!({
                            "error_code": "terminal_start_async_flag_conflict",
                            "conflicting_arg": "async_start",
                        })),
                    ));
                }
                let prepared = prepare_durable_pty_command(
                    &cwd_path,
                    &command,
                    execution_policy.sandbox_mode,
                    state.skill_rt.tools_policy.sandbox_backend,
                    state.skill_rt.files_root(),
                    &host_private_directories,
                    state.skill_rt.principal_workspace.is_some(),
                )
                .map_err(|err| match err {
                    RunSafeCommandError::Policy(text) => text,
                    RunSafeCommandError::Command(failure) => {
                        let extra = failure.extra(&command, &cwd_path);
                        super::structured_skill_error_from_parts(
                            "run_cmd",
                            failure.kind,
                            &failure.message,
                            Some(std::env::consts::OS),
                            Some(extra),
                        )
                    }
                })?;
                let rows = map
                    .get("rows")
                    .and_then(Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .unwrap_or(24);
                let cols = map
                    .get("cols")
                    .and_then(Value::as_u64)
                    .and_then(|value| u16::try_from(value).ok())
                    .unwrap_or(80);
                let expires_in_seconds = map.get("expires_in_seconds").and_then(Value::as_u64);
                let session_idle_timeout_seconds =
                    map.get("idle_timeout_seconds").and_then(Value::as_u64);
                let session_max_output_bytes = map
                    .get("max_output_bytes")
                    .and_then(Value::as_u64)
                    .unwrap_or(64 * 1024 * 1024);
                return builtin_pty_session::start_session(
                    state.skill_rt.files_root(),
                    task,
                    &prepared,
                    rows,
                    cols,
                    expires_in_seconds,
                    session_idle_timeout_seconds,
                    session_max_output_bytes,
                )
                .await
                .map_err(|error| {
                    super::structured_skill_error_from_parts(
                        "run_cmd",
                        error.kind,
                        error.code,
                        Some(std::env::consts::OS),
                        Some(error.extra),
                    )
                });
            }
            let unmanaged_detached_background = looks_detached_background_command(&command);
            let faked_runtime_checkpoint =
                run_cmd_claims_runtime_checkpoint_without_async_start(&command);
            if !async_start && (unmanaged_detached_background || faked_runtime_checkpoint) {
                return Err(builtin_error(
                    "run_cmd",
                    "async_start_required",
                    "run_cmd_async_start_required",
                    None,
                    None,
                    Some(serde_json::json!({
                        "message_key": "clawd.run_cmd.async_start_required",
                        "required_args": [
                            "async_start",
                            "poll_after_seconds",
                            "expires_in_seconds"
                        ],
                        "detected_machine_fields": run_cmd_checkpoint_claim_markers(&command),
                        "has_background_operator": command_has_shell_background_operator(&command),
                        "unmanaged_detached_background": unmanaged_detached_background,
                        "faked_runtime_checkpoint": faked_runtime_checkpoint
                    })),
                ));
            }
            if async_start {
                let job_id = required_string(map, "_clawd_async_job_id")?;
                let job_dir = required_string(map, "_clawd_async_job_dir")?;
                let async_runtime_timeout_seconds = map
                    .get("_clawd_async_runtime_timeout_seconds")
                    .and_then(Value::as_u64);
                let terminate_grace_seconds = map
                    .get("_clawd_async_terminate_grace_seconds")
                    .and_then(Value::as_u64)
                    .unwrap_or(state.skill_rt.cmd_terminate_grace_seconds)
                    .max(1);
                let retention_seconds = map
                    .get("_clawd_async_retention_deadline_at")
                    .and_then(Value::as_i64)
                    .unwrap_or_else(|| {
                        (crate::now_ts_u64() as i64).saturating_add(
                            state
                                .skill_rt
                                .cmd_async_retention_seconds
                                .min(i64::MAX as u64) as i64,
                        )
                    })
                    .saturating_sub(crate::now_ts_u64() as i64)
                    .max(1) as u64;
                if let Some(task) = task {
                    crate::async_job_contract::persist_prepared_direct_start(
                        state, task,
                        super::builtin_success_extra(state.skill_rt.files_root(), skill_name, args),
                    ).await.map_err(|_| super::structured_skill_error_from_parts(
                        skill_name, "async_start_checkpoint_unavailable", "async_start_checkpoint_unavailable",
                        Some(std::env::consts::OS),
                        Some(serde_json::json!({"side_effect_applied":false,"failure_phase":"pre_dispatch","retryable":true})),
                    ))?;
                }
                return start_async_command(
                    &cwd_path,
                    &command,
                    state.skill_rt.max_cmd_length,
                    async_runtime_timeout_seconds,
                    retention_seconds,
                    terminate_grace_seconds,
                    crate::skills::task_allows_sudo(state, task),
                    &job_id,
                    Path::new(&job_dir),
                    execution_policy.sandbox_mode,
                    state.skill_rt.tools_policy.sandbox_backend,
                    state.skill_rt.files_root(),
                    &host_private_directories,
                    state.skill_rt.principal_workspace.is_some(),
                )
                .await
                .map_err(|err| match err {
                    RunSafeCommandError::Policy(text) => text,
                    RunSafeCommandError::Command(failure) => {
                        let extra = failure.extra(&command, &cwd_path);
                        super::structured_skill_error_from_parts(
                            "run_cmd",
                            failure.kind,
                            &failure.message,
                            Some(std::env::consts::OS),
                            Some(extra),
                        )
                    }
                });
            }
            let success = run_safe_command_detailed(
                &cwd_path,
                &command,
                state.skill_rt.max_cmd_length,
                timeout_seconds,
                idle_timeout_seconds,
                max_output_bytes,
                crate::skills::task_allows_sudo(state, task),
                execution_policy.sandbox_mode,
                state.skill_rt.tools_policy.sandbox_backend,
                state.skill_rt.files_root(),
                &host_private_directories,
                state.skill_rt.principal_workspace.is_some(),
                builtin_task_id(task),
            )
            .await
            .map_err(|err| match err {
                RunSafeCommandError::Policy(text) => text,
                RunSafeCommandError::Command(failure) => {
                    let extra = failure.extra(&command, &cwd_path);
                    super::structured_skill_error_from_parts(
                        "run_cmd",
                        failure.kind,
                        &failure.message,
                        Some(std::env::consts::OS),
                        Some(extra),
                    )
                }
            })?;
            Ok(success.machine_projection(&command, &cwd_path).to_string())
        }
        "make_dir" => {
            ensure_only_keys(map, &["path", "parents", "recursive"])?;
            let path = required_string(map, "path")?;
            let real_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                path,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            let create_parents = optional_bool(map, "parents")
                .or_else(|| optional_bool(map, "recursive"))
                .unwrap_or(true);
            // An idempotent mkdir does not change an existing directory or its
            // children, so it needs no recursive mutation checkpoint.
            let scope =
                builtin_path_is_workspace_scoped(state.skill_rt.files_root(), &real_path)
                    .then_some(state.skill_rt.files_root().as_path());
            let metadata = match state.skill_rt.host_filesystem.metadata(scope, &real_path) {
                Ok(value) => Some(value),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(io_builtin_error(
                        skill_name,
                        "inspect_directory",
                        &error,
                        Some(path),
                        Some(&real_path),
                    ))
                }
            };
            if create_parents
                && metadata
                    .as_ref()
                    .is_some_and(|metadata| metadata.file_type == rustix::fs::FileType::Directory)
            {
                let snapshot = serde_json::json!([{"path": path, "kind": "directory",
                    "sha256": null, "size_bytes": null}]);
                return Ok(serde_json::json!({
                    "schema_version": 1,
                    "source": "workspace_mutation",
                    "status": "ok",
                    "action": "make_dir",
                    "state": "no_op",
                    "message_key": "workspace.mutation.applied",
                    "target_path": path,
                    "snapshot_scope": "target_metadata",
                    "before": snapshot,
                    "after": snapshot,
                    "changed_files": [],
                    "reversible": false,
                    "artifact_refs": [],
                })
                .to_string());
            }
            run_authorized_mutation_with_policy(
                state.skill_rt.files_root(),
                builtin_task_id(task),
                "make_dir",
                &real_path,
                MutationAfterShape::Directory,
                builtin_allows_path_outside_workspace(state, task),
                &state.skill_rt.host_filesystem,
                || {
                    let create_result = state.skill_rt.host_filesystem.create_directory(
                        scope,
                        &real_path,
                        create_parents,
                    );
                    create_result.map_err(|err| {
                        io_builtin_error(
                            skill_name,
                            "create_dir",
                            &err,
                            Some(path),
                            Some(&real_path),
                        )
                    })
                },
            )
        }
        "remove_file" => {
            ensure_only_keys(map, &["path", "target_kind", "recursive"])?;
            let path = required_string(map, "path")?;
            let target_kind = optional_string(map, "target_kind")
                .unwrap_or_default()
                .trim();
            let recursive = optional_bool(map, "recursive").unwrap_or(false);
            let real_path = resolve_workspace_path(
                state.skill_rt.files_root(),
                path,
                builtin_allows_path_outside_workspace(state, task),
            )?;
            let scope =
                builtin_path_is_workspace_scoped(state.skill_rt.files_root(), &real_path)
                    .then_some(state.skill_rt.files_root().as_path());
            let metadata = state
                .skill_rt
                .host_filesystem
                .metadata(scope, &real_path)
                .map_err(|error| {
                    io_builtin_error(
                        skill_name,
                        "inspect_path",
                        &error,
                        Some(path),
                        Some(&real_path),
                    )
                })?;
            if metadata.file_type == rustix::fs::FileType::Directory
                && !(target_kind.eq_ignore_ascii_case("directory") && recursive)
            {
                return Err(pre_dispatch_replan_error(builtin_error(
                    "remove_file",
                    "is_directory",
                    format!(
                        "remove_file only supports files, but target is a directory: {}",
                        real_path.display()
                    ),
                    Some(path),
                    Some(&real_path),
                    None,
                )));
            }
            run_authorized_mutation_with_policy(
                state.skill_rt.files_root(),
                builtin_task_id(task),
                "remove_path",
                &real_path,
                MutationAfterShape::Missing,
                builtin_allows_path_outside_workspace(state, task),
                &state.skill_rt.host_filesystem,
                || {
                    if metadata.file_type == rustix::fs::FileType::Directory {
                        state
                            .skill_rt
                            .host_filesystem
                            .remove_path(scope, &real_path, true)
                            .map_err(|err| {
                                io_builtin_error(
                                    skill_name,
                                    "remove_dir_all",
                                    &err,
                                    Some(path),
                                    Some(&real_path),
                                )
                            })
                    } else {
                        state
                            .skill_rt
                            .host_filesystem
                            .remove_path(scope, &real_path, false)
                            .map_err(|err| {
                                io_builtin_error(
                                    skill_name,
                                    skill_name,
                                    &err,
                                    Some(path),
                                    Some(&real_path),
                                )
                            })
                    }
                },
            )
        }
        "workspace_patch" => {
            if matches!(
                map.get("action").and_then(Value::as_str),
                Some("review_child_patch" | "apply_child_patch" | "reject_child_patch")
            ) {
                execute_child_task_patch(state, task, map)
            } else {
                execute_workspace_patch(state, task, map)
            }
        }
        crate::repo::task_plan::TASK_PLAN_SOURCE => {
            let task = task.ok_or_else(|| {
                builtin_error(
                    crate::repo::task_plan::TASK_PLAN_SOURCE,
                    "task_plan_context_required",
                    "task_plan_context_required",
                    None,
                    None,
                    None,
                )
            })?;
            builtin_task_plan::execute_task_plan(state, task, map)
        }
        _ => Err(format!("unknown skill: {skill_name}")),
    }
}

fn ensure_args_object(args: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    args.as_object()
        .ok_or_else(|| "skill args must be a JSON object".to_string())
}

fn ensure_only_keys(map: &serde_json::Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for k in map.keys() {
        if !allowed.iter().any(|x| x == k) {
            return Err(format!("unexpected arg key: {k}"));
        }
    }
    Ok(())
}

fn required_string<'a>(
    map: &'a serde_json::Map<String, Value>,
    key: &str,
) -> Result<&'a str, String> {
    map.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("{key} must be string"))
}

fn optional_string<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(|v| v.as_str())
}

fn optional_usize(map: &serde_json::Map<String, Value>, key: &str) -> Option<usize> {
    match map.get(key)? {
        Value::Number(number) => number
            .as_u64()
            .and_then(|value| usize::try_from(value).ok()),
        Value::String(value) => value.trim().parse::<usize>().ok(),
        _ => None,
    }
}

fn optional_bool(map: &serde_json::Map<String, Value>, key: &str) -> Option<bool> {
    match map.get(key)? {
        Value::Bool(value) => Some(*value),
        Value::String(value) => match value.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Some(true),
            "false" | "0" | "no" | "off" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn write_file_append_flag(map: &serde_json::Map<String, Value>) -> Result<bool, String> {
    let append = optional_bool(map, "append");
    let Some(mode) = optional_string(map, "mode")
        .map(str::trim)
        .filter(|mode| !mode.is_empty())
    else {
        return Ok(append.unwrap_or(false));
    };
    let mode_append = match mode.to_ascii_lowercase().as_str() {
        "overwrite" | "replace" | "write" => false,
        "append" => true,
        _ => {
            return Err(builtin_error(
                "write_file",
                "invalid_args",
                "unsupported_write_mode",
                None,
                None,
                Some(serde_json::json!({
                    "field": "mode",
                    "value": mode,
                    "supported_modes": ["overwrite", "replace", "write", "append"],
                })),
            ));
        }
    };
    if let Some(append) = append {
        if append != mode_append {
            return Err(builtin_error(
                "write_file",
                "invalid_args",
                "conflicting_write_mode",
                None,
                None,
                Some(serde_json::json!({
                    "field": "mode",
                    "append": append,
                    "mode": mode,
                })),
            ));
        }
    }
    Ok(mode_append)
}

fn write_file_create_parents_flag(map: &serde_json::Map<String, Value>) -> Result<bool, String> {
    let create_parents = optional_bool(map, "create_parents");
    let parents = optional_bool(map, "parents");
    if let (Some(create_parents), Some(parents)) = (create_parents, parents) {
        if create_parents != parents {
            return Err(builtin_error(
                "write_file",
                "invalid_args",
                "conflicting_parent_create_flags",
                None,
                None,
                Some(serde_json::json!({
                    "create_parents": create_parents,
                    "parents": parents,
                })),
            ));
        }
    }
    Ok(create_parents.or(parents).unwrap_or(true))
}

fn append_needs_line_separator(existing: &[u8], content: &str) -> bool {
    if content.is_empty() || content.starts_with('\n') || !content.ends_with('\n') {
        return false;
    }
    existing
        .last()
        .is_some_and(|last| !matches!(*last, b'\n' | b'\r'))
}

fn atomic_write_builtin_file(
    workspace_root: &Path,
    target: &Path,
    bytes: &[u8],
    create_missing_parents: bool,
    workspace_scoped: bool,
    filesystem: &crate::runtime::host_filesystem::HostFilesystemPolicy,
) -> std::io::Result<()> {
    filesystem.atomic_write_file_with_options(
        workspace_scoped.then_some(workspace_root),
        target,
        bytes,
        create_missing_parents,
    )
}

fn builtin_path_is_workspace_scoped(workspace_root: &Path, target: &Path) -> bool {
    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    target.starts_with(&canonical_root) || target.starts_with(workspace_root)
}

fn resolve_workspace_path(
    workspace_root: &Path,
    input: &str,
    allow_path_outside_workspace: bool,
) -> Result<PathBuf, String> {
    let normalized_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let base = if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else {
        normalized_root.join(input)
    };

    if allow_path_outside_workspace {
        return Ok(base);
    }

    if base.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(crate::skills::policy_block_error(
            "path_parent_traversal",
            vec![format!("requested_path: {input}")],
            vec![
                "path_parent_traversal_allowed=false".to_string(),
                "required_path_scope=workspace".to_string(),
                "required_path_form=concrete".to_string(),
            ],
        ));
    }

    let normalized_base = base.canonicalize().unwrap_or_else(|_| base.clone());
    if !normalized_base.starts_with(&normalized_root) {
        return Err(crate::skills::policy_block_error(
            "path_outside_workspace",
            vec![
                format!("denied_path: {}", normalized_base.display()),
                format!("workspace_root: {}", normalized_root.display()),
            ],
            vec![
                "workspace_escape_allowed=false".to_string(),
                "required_auth=admin_authorized_task".to_string(),
                "safe_next_step_required=true".to_string(),
            ],
        ));
    }

    Ok(base)
}

fn builtin_allows_path_outside_workspace(state: &AppState, task: Option<&ClaimedTask>) -> bool {
    crate::skills::task_allows_path_outside_workspace(state, task)
}

fn builtin_task_id(task: Option<&ClaimedTask>) -> &str {
    task.map(|task| task.task_id.as_str())
        .unwrap_or("test-task")
}

#[cfg(test)]
#[path = "builtin_schedule_tests.rs"]
mod schedule_tests;
#[cfg(test)]
#[path = "builtin_tests.rs"]
mod tests;
