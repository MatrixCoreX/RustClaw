pub(crate) mod approval_scope;
pub(crate) mod audit;
pub(crate) mod automation_workflow;
pub(crate) mod auth;
pub(crate) mod channel_delivery_outbox;
pub(crate) mod channel_delivery_receipt;
pub(crate) mod channel_event_admission;
pub(crate) mod channel_registration;
mod child_approval;
pub(crate) mod child_patch;
pub(crate) mod child_task_control;
pub(crate) mod child_task_graph;
pub(crate) mod child_tasks;
pub(crate) mod conversation_history;
#[allow(dead_code)]
pub(crate) mod conversation_inputs;
pub(crate) mod conversation_reply_items;
pub(crate) mod crypto_storage;
pub(crate) mod distributed_task_cleanup;
pub(crate) mod pending_channel_requests;
pub(crate) mod principal_ownership;
pub(crate) mod submit;
pub(crate) mod task_admission;
pub(crate) mod task_admin;
pub(crate) mod task_admin_mutation_receipts;
pub(crate) mod task_approval;
pub(crate) mod task_checkpoint_action;
pub(crate) mod task_control_mailbox;
mod task_delivery;
pub(crate) mod task_goal;
pub(crate) mod task_mutation_ledger;
pub(crate) mod task_plan;
pub(crate) mod task_resume_execution;
pub(crate) mod task_workspace;
pub(crate) mod tasks;

pub(crate) use approval_scope::{
    list_approval_scope_grants, match_approval_scope_grant, revoke_approval_scope_grant,
};
pub(crate) use audit::{insert_audit_log, insert_audit_log_raw};
pub(crate) use auth::{
    bind_channel_identity, create_auth_key,
    create_pending_channel_bind_session, delete_auth_key_by_id, ensure_bootstrap_admin_key,
    ensure_key_auth_schema, exchange_credential_status_for_user_key, factory_reset_auth_state,
    finalize_pending_channel_bind_session, get_auth_key_value_by_id,
    get_pending_channel_bind_session_by_id, get_pending_channel_bind_session_by_token,
    has_channel_binding_for_user_key, list_auth_keys, mark_pending_channel_bind_session_detected,
    mark_pending_channel_bind_session_expired, mark_pending_channel_bind_session_failed,
    normalize_user_key, reset_channel_binding_state_for_user_key, resolve_auth_identity_by_key,
    resolve_channel_binding_identity, seed_channel_bindings, update_auth_key_by_id,
    upsert_exchange_credential_for_user_key, upsert_webd_login_account, verify_webd_password_login,
    BootstrapAdminResult, FactoryResetDbResult, PendingChannelBindSession,
};
pub(crate) use channel_delivery_outbox::{
    claim_due_channel_terminal_delivery, ensure_channel_delivery_outbox_schema,
    finish_channel_terminal_delivery, TerminalDeliveryLane,
};
pub(crate) use channel_delivery_receipt::{
    claim_channel_delivery_dispatch, complete_channel_delivery_dispatch,
    ensure_channel_delivery_receipt_schema, record_channel_delivery_receipt,
    record_whatsapp_cloud_inbound, record_whatsapp_cloud_provider_status,
    renew_channel_delivery_dispatch, whatsapp_cloud_conversation_window,
    ClaimChannelDeliveryDispatchOutcome, RecordWhatsappProviderStatusOutcome,
};
pub(crate) use channel_event_admission::{
    claim_channel_event, ensure_channel_event_admission_schema, finish_channel_event,
    ChannelEventAdmissionError, ClaimChannelEventOutcome, FinishChannelEventOutcome,
};
pub(crate) use child_approval::fail_noninteractive_child_approval;
pub(crate) use child_task_control::retry_child_task_with_revised_goal;
pub(crate) use conversation_inputs::ensure_conversation_input_schema;
pub(crate) use conversation_reply_items::{
    claim_due_conversation_reply_delivery, ensure_conversation_reply_item_schema,
    finish_conversation_reply_delivery, get_conversation_reply_item,
    has_unsettled_conversation_reply_delivery, persist_nonterminal_reply_item,
};
#[cfg(test)]
pub(crate) use crypto_storage::credential_context_for_user_key as crypto_credential_context_for_user_key;
pub(crate) use pending_channel_requests::{
    finish_pending_channel_resume, pending_channel_resume_candidate, request_attachment_paths,
    store_pending_channel_request,
};
pub(crate) use principal_ownership::ensure_principal_ownership_schema;
pub(crate) use submit::{
    build_channel_ingress_snapshot, build_conversation_chat_id, build_submit_task_payload,
    check_submit_task_access, check_submit_task_limits, find_task_by_idempotency_key,
    hydrate_submit_task_from_ingress, insert_submitted_task, is_user_allowed,
    resolve_submit_task_context, stable_i64_from_key, submit_task_audit_detail,
    task_count_by_status, task_count_by_status_for_user, task_kind_name, SubmitTaskAccessError,
    SubmitTaskContextError, SubmitTaskLimitError,
};
pub(crate) use task_admin::{
    cancel_child_tasks_for_parent, cancel_one_task_for_user_chat, cancel_task_by_id,
    cancel_tasks_for_session, cancel_tasks_for_user_chat, close_child_task_thread,
    get_task_admin_target, pause_task_by_id_with_control, reconcile_cancelled_task_settlements,
    resume_task_with_input, steer_task_by_id, TaskAdminTarget, TaskResumeControlInput,
};
#[cfg(test)]
pub(crate) use task_admin::{pause_task_by_id, pause_task_until_resumed};
pub(crate) use task_approval::{
    consume_task_approval_grant, decide_task_approval_request_for_actor,
    task_has_pending_approval_request, TaskApprovalConsumeOutcome,
};
pub(crate) use task_checkpoint_action::{
    load_task_checkpoint_action, replace_current_task_checkpoint_action,
    upsert_task_checkpoint_action, TaskCheckpointAction,
};
pub(crate) use task_control_mailbox::{
    applied_task_steering_directives, apply_task_control_directive,
    pending_task_control_directives, TaskControlDirective,
};
pub(crate) use task_delivery::{get_task_delivery_record, get_task_delivery_scope, TaskDeliveryRecord};
pub(crate) use task_goal::{update_task_goal_payload, TaskGoalControlOperation};
pub(crate) use task_mutation_ledger::{
    begin_task_mutation, commit_task_mutation, mark_task_mutation_uncertain,
    reconcile_task_mutation, record_task_mutation_receipt, record_task_mutation_verification,
    start_task_mutation_attempt, BeginTaskMutationOutcome, ReconcileTaskMutationOutcome,
    TaskMutationClaimRejected, TaskMutationLease, TaskMutationReconciliation, TaskMutationRecord,
};
pub(crate) use task_plan::{read_task_plan, set_task_plan, update_task_plan_steps};
#[cfg(test)]
pub(crate) use task_resume_execution::deferred_dispatch_checkpoint_result;
pub(crate) use task_resume_execution::record_claimed_paused_checkpoint_resume_dispatch_result_projection_internal;
pub(crate) use task_resume_execution::{
    claim_dispatched_paused_checkpoint_resume_execution_internal,
    claim_handoff_paused_checkpoint_resume_execution_internal,
    claim_recorded_paused_checkpoint_resume_dispatch_result_internal,
    list_dispatched_paused_checkpoint_resume_executions_internal,
    list_handoff_paused_checkpoint_resume_executions_internal,
    list_planned_paused_checkpoint_resume_executions_internal,
    list_recorded_paused_checkpoint_resume_dispatch_results_internal,
    record_claimed_dispatched_paused_checkpoint_resume_execution_result_internal,
    record_claimed_handoff_paused_checkpoint_resume_dispatch_internal,
    record_planned_paused_checkpoint_resume_handoff_internal,
    renew_claimed_dispatched_paused_checkpoint_resume_execution_lease_internal,
    ClaimedDispatchedPausedCheckpointResumeExecution,
    ClaimedHandoffPausedCheckpointResumeExecution, ClaimedPausedCheckpointResumeDispatchResult,
};
pub(crate) use task_workspace::record_task_execution_workspace;
pub(crate) use tasks::{
    check_task_view_access, claim_due_paused_checkpoint_task_internal, claim_next_task,
    claim_ready_paused_checkpoint_resume_executor_internal, get_task_artifact_result_projection,
    get_task_query_record, is_task_claim_active,
    is_task_claim_active_or_pending_ask_success_projection,
    list_active_tasks_for_session_page_internal, list_active_tasks_for_user_page_internal,
    list_active_tasks_page_internal, list_all_active_tasks_page_internal,
    list_all_task_history_internal, list_due_paused_checkpoint_tasks_internal,
    list_ready_paused_checkpoint_resume_executors_internal, list_task_history_for_user_internal,
    list_task_history_internal, record_paused_checkpoint_resume_execution_plan_internal,
    record_paused_checkpoint_resume_executor_state_internal,
    record_paused_checkpoint_resume_work_item_internal, requeue_task_after_resource_wait,
    touch_running_task, update_task_checkpointed_result, update_task_failure,
    update_task_failure_with_result, update_task_progress_result, update_task_runtime_timeout,
    update_task_success, worker_task_lease_expires_at, worker_task_write_rejection,
    ClaimedPausedCheckpointResumeExecutor, DuePausedCheckpointTask, TaskViewerAccessError,
    WorkerTaskWriteRejected, WORKER_LEASE_LOST_STATUS_CODE,
};
