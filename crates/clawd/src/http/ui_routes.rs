use axum::extract::{DefaultBodyLimit, Multipart, Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use rusqlite::OptionalExtension;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio as StdProcessStdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

use super::super::{
    active_running_task_count, active_running_task_count_for_user, bind_channel_identity,
    channel_gateway_process_stats, create_auth_key, create_pending_channel_bind_session,
    daemon_process_pids_by_name, delete_auth_key_by_id, exchange_credential_status_for_user_key,
    factory_reset_auth_state, feishud_process_stats, finalize_pending_channel_bind_session,
    finish_pending_channel_resume, get_auth_key_value_by_id,
    get_pending_channel_bind_session_by_id, get_pending_channel_bind_session_by_token,
    has_channel_binding_for_user_key, larkd_process_stats, list_auth_keys,
    mark_pending_channel_bind_session_detected, mark_pending_channel_bind_session_expired,
    mark_pending_channel_bind_session_failed, mask_secret, oldest_running_task_age_seconds,
    oldest_running_task_age_seconds_for_user, pending_channel_resume_candidate, reload_skill_views,
    request_attachment_paths, reset_channel_binding_state_for_user_key,
    resolve_auth_identity_by_key, resolve_channel_binding_identity, store_pending_channel_request,
    task_count_by_status, task_count_by_status_for_user, telegramd_process_stats,
    update_auth_key_by_id, upsert_exchange_credential_for_user_key, upsert_webd_login_account,
    verify_webd_password_login, wa_webd_process_stats, wechatd_process_stats,
    whatsappd_process_stats, ApiResponse, AppState, FactoryResetDbResult, HealthResponse,
    LlmProviderRuntime, LocalInteractionContext, PendingChannelBindSession,
};
use crate::ClaimedTask;
use claw_core::types::{
    AuthIdentity, BindChannelKeyRequest, BindChannelKeyResponse, DetectFeishuBindSessionRequest,
    DetectFeishuBindSessionResponse, ExchangeCredentialStatus, FeishuBindSessionStatusResponse,
    GatewayInstanceRuntimeStatus, PendingChannelRequestStatus, PendingChannelRequestStoreRequest,
    ResolveChannelBindingRequest, ResolveChannelBindingResponse, StartFeishuBindSessionRequest,
    SubmitTaskResponse, TelegramBotRuntimeStatus, UiKeyVerifyRequest,
    UpsertExchangeCredentialRequest,
};
use claw_core::{
    prompt_layers,
    skill_registry::{PlannerCapabilityKind, SkillKind},
};

#[path = "ui_routes/model_log_scan.rs"]
mod model_log_scan;
#[path = "ui_routes/nni_owner_financial.rs"]
mod nni_owner_financial;
#[path = "ui_routes/nni_c2c.rs"]
mod nni_c2c;
use model_log_scan::{
    line_matches_task_ids, summarize_usage_task, UsageLogEntry, UsageTaskAccumulator,
};
mod workspace_update_config_snapshot;
use workspace_update_config_snapshot::*;

const TELEGRAM_BOT_HEARTBEAT_STALE_SECONDS: i64 = 45;
const FEISHU_BIND_SESSION_DEFAULT_TTL_SECONDS: u64 = 600;
const FEISHU_BIND_SESSION_MIN_TTL_SECONDS: u64 = 60;
const FEISHU_BIND_SESSION_MAX_TTL_SECONDS: u64 = 1800;
const FEISHU_OFFICIAL_ACCOUNTS_BASE_URL: &str = "https://accounts.feishu.cn";
const LARK_OFFICIAL_ACCOUNTS_BASE_URL: &str = "https://accounts.larksuite.com";
const WORKSPACE_UPDATE_LOG_MAX_CHARS: usize = 12000;
const WORKSPACE_UPDATE_PATH_BATCH_SIZE: usize = 128;
const WORKSPACE_UPDATE_PATH_LIST_MAX_BYTES: usize = 32 * 1024 * 1024;
const WORKSPACE_UPDATE_PATH_LIST_MAX_ITEMS: usize = 250_000;
const SKILL_UPLOAD_MAX_TOTAL_BYTES: usize = 100 * 1024 * 1024;
const SKILL_UPLOAD_MAX_FILE_BYTES: usize = 100 * 1024 * 1024;
const SKILL_UPLOAD_MAX_FILES: usize = 4096;
const SKILL_UPLOAD_MAX_METADATA_BYTES: usize = 4096;
const SKILL_UPLOAD_MAX_INTERFACE_BYTES: u64 = 1024 * 1024;
const FEISHU_CONFIG_TEMPLATE: &str = include_str!("../../templates/feishu_china_config.toml");
const LARK_CONFIG_TEMPLATE: &str = include_str!("../../templates/lark_international_config.toml");
const LLM_CONNECTIVITY_TEST_PROMPT: &str = "Reply with OK only.";

#[derive(Debug, Clone, Serialize)]
struct WorkspaceUpdateStatus {
    status: String,
    step: String,
    mode: String,
    installation_kind: String,
    source_update_available: bool,
    started_ts: Option<i64>,
    finished_ts: Option<i64>,
    old_commit: Option<String>,
    new_commit: Option<String>,
    remote_commit: Option<String>,
    current_version: String,
    current_release_version: Option<String>,
    latest_release_tag: Option<String>,
    latest_release_check_status: String,
    latest_release_check_error: Option<String>,
    #[serde(skip)]
    latest_release_checked_ts: Option<i64>,
    exit_code: Option<i32>,
    stdout_tail: String,
    stderr_tail: String,
    error: Option<String>,
    next_step: Option<String>,
    next_step_key: Option<String>,
    next_step_args: BTreeMap<String, Value>,
}

impl Default for WorkspaceUpdateStatus {
    fn default() -> Self {
        Self {
            status: "idle".to_string(),
            step: "idle".to_string(),
            mode: "full".to_string(),
            installation_kind: "unknown".to_string(),
            source_update_available: false,
            started_ts: None,
            finished_ts: None,
            old_commit: None,
            new_commit: None,
            remote_commit: None,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            current_release_version: None,
            latest_release_tag: None,
            latest_release_check_status: "unchecked".to_string(),
            latest_release_check_error: None,
            latest_release_checked_ts: None,
            exit_code: None,
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            error: None,
            next_step: None,
            next_step_key: None,
            next_step_args: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
struct WorkspaceUpdateCommandOutput {
    exit_code: Option<i32>,
    stdout_tail: String,
    stderr_tail: String,
}

#[derive(Debug, Default)]
struct WorkspaceUpdateConflictPaths {
    tracked: Vec<String>,
    untracked: Vec<String>,
}

impl WorkspaceUpdateConflictPaths {
    fn is_empty(&self) -> bool {
        self.tracked.is_empty() && self.untracked.is_empty()
    }

    fn len(&self) -> usize {
        self.tracked.len() + self.untracked.len()
    }
}

#[derive(Debug, Default)]
struct WorkspaceUpdateControl {
    cancel_requested: bool,
    active_child_pid: Option<u32>,
}

static WORKSPACE_UPDATE_STATE: OnceLock<Arc<Mutex<WorkspaceUpdateStatus>>> = OnceLock::new();
static WORKSPACE_UPDATE_CONTROL: OnceLock<Arc<Mutex<WorkspaceUpdateControl>>> = OnceLock::new();

pub(crate) fn build_ui_router() -> Router<AppState> {
    Router::new()
        .merge(super::automation_workflows::router())
        .route("/system/remote-access", get(remote_access_status).put(update_remote_access))
        .route("/system/remote-access/key", post(create_remote_access_key))
        .route("/auth/ui-key/verify", post(verify_ui_key))
        .route("/auth/me", get(auth_me))
        .route("/internal/channel/resolve", post(resolve_channel_binding))
        .route("/internal/channel/feishu/web-login", post(resolve_feishu_web_login))
        .route("/internal/channel/feishu/retry-source", post(resolve_feishu_retry_source))
        .route(
            "/internal/channel/feishu/meeting-followup",
            post(submit_feishu_meeting_followup).layer(DefaultBodyLimit::max(
                claw_core::feishu_meeting_followups::MAX_FOLLOWUP_EVENT_BYTES,
            )),
        )
        .route("/internal/channel/bind", post(bind_channel_key))
        .route(
            "/internal/channel/pending-request",
            post(store_pending_channel_request_handler),
        )
        .route(
            "/internal/channel/feishu/detect",
            post(detect_feishu_bind_session_handler),
        )
        .route(
            "/auth/crypto-credentials",
            get(get_crypto_credentials).post(upsert_crypto_credentials),
        )
        .route("/health", get(health))
        .route(
            "/agents/config",
            get(get_agents_config).post(update_agents_config),
        )
        .route(
            "/git/connections",
            get(get_git_connections).post(upsert_git_connection_handler),
        )
        .route(
            "/git/connections/:connection_id",
            delete(delete_git_connection_handler),
        )
        .route(
            "/git/credentials/:credential_name",
            post(set_git_credential_handler).delete(delete_git_credential_handler),
        )
        .route("/system/operations-report",get(operations_panel::report))
        .route("/tasks/delivery-attention", get(delivery_attention).post(review_delivery))
        .route("/system/host-summary", get(host_system_summary))
        .route("/system/device-overview", get(device_overview))
        .route("/system/storage-summary", get(get_storage_inventory))
        .route("/system/checkpoint-status", get(get_checkpoint_status))
        .route("/system/storage-scan", post(record_storage_inventory))
        .route("/system/artifact-retention-preview", get(artifact_retention_preview))
        .route("/system/storage-compact", post(compact_stored_results))
        .route("/system/dependencies", get(host_dependencies))
        .route("/system/diagnostics/export", get(export_system_diagnostics))
        .route(
            "/admin/system-dependencies/install",
            post(start_dependency_install),
        )
        .route(
            "/admin/system-dependencies/operations/:operation_id",
            get(get_dependency_install_operation),
        )
        .route("/skills", get(list_skills))
        .route("/capabilities", get(list_capabilities))
        .route("/channel-capabilities", get(list_channel_capabilities))
        .route(
            "/skills/config",
            get(get_skills_config).post(update_skills_config),
        )
        .route("/skills/store", get(get_skill_store_catalog))
        .route("/aipps", get(get_aipp_catalog))
        .route("/aipps/:skill_name", post(install_aipp).delete(remove_aipp))
        .route(
            "/aipps/:skill_name/assets/*asset_path",
            get(get_aipp_bundle_asset),
        )
        .route("/aipps/:skill_name/items", get(get_aipp_items))
        .route("/aipps/:skill_name/workbench", get(list_aipp_workbench_jobs).post(submit_aipp_workbench_job))
        .route("/aipps/:skill_name/transcripts", get(list_aipp_transcripts).post(submit_aipp_transcript))
        .route("/aipps/:skill_name/transcripts/:task_id", get(read_aipp_transcript))
        .route("/aipps/:skill_name/transcripts/frame", post(issue_aipp_transcript_frame))
        .route("/aipps/:skill_name/transcripts/script/:ticket", get(get_aipp_transcript_script))
        .route(
            "/aipps/:skill_name/account-control",
            post(control_aipp_account),
        )
        .route("/aipps/:skill_name/items/clear", post(clear_aipp_items))
        .route("/aipps/:skill_name/items/remove", post(remove_aipp_items))
        .route(
            "/aipps/:skill_name/items/:sequence/preview",
            get(get_aipp_media_preview),
        )
        .route(
            "/skills/store/:skill_name/dependencies",
            get(get_skill_store_dependency_status),
        )
        .route("/skills/store/install", post(install_skill_store_item))
        .route("/skills/store/update", post(update_skill_store_item))
        .route("/skills/store/repair", post(repair_skill_store_item))
        .route("/skills/store/rollback", post(rollback_skill_store_item))
        .route("/skills/store/remove", post(remove_skill_store_item))
        .route(
            "/skills/store/operations/:operation_id",
            get(get_skill_store_operation),
        )
        .route(
            "/skills/store/operations/:operation_id/cancel",
            post(cancel_skill_store_operation),
        )
        .route(
            "/telegram/config",
            get(get_telegram_config).post(update_telegram_config),
        )
        .route(
            "/wechat/config",
            get(get_wechat_config).post(update_wechat_config),
        )
        .route(
            "/feishu/config",
            get(get_feishu_config).post(update_feishu_config),
        )
        .route("/admin/feishu/reset", post(reset_feishu_config_handler))
        .route(
            "/lark/config",
            get(get_lark_config).post(update_lark_config),
        )
        .route("/admin/lark/reset", post(reset_lark_config_handler))
        .route("/skills/import", post(import_external_skill))
        .route(
            "/skills/import/upload",
            post(import_external_skill_upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/skills/uninstall", post(uninstall_external_skill))
        .route("/skills/policy-reviews", get(list_external_skill_policies))
        .route("/skills/:skill_name/policy", get(get_external_skill_policy).post(update_external_skill_policy))
        .route("/llm/config", get(get_llm_config).post(update_llm_config))
        .route("/llm/test", post(test_llm_config))
        .route("/models/catalog", get(get_model_catalog))
        .route("/nni/device/status", get(nni_device_status))
        .route("/nni/device/action", post(nni_device_action))
        .route("/nni/owner/recover", post(nni_owner_recover))
        .route("/nni/owner/unbind/request", post(nni_owner_unbind_request))
        .route("/nni/owner/unbind/verify", post(nni_owner_unbind_verify))
        .route("/nni/config", get(get_nni_config).post(update_nni_config))
        .route("/nni/join/request", post(nni_join_request))
        .route("/nni/join/verify", post(nni_join_verify))
        .route("/nni/records", get(nni_request_records))
        .route("/nni/records/clear", post(nni_clear_request_records))
        .route("/nni/heartbeat/records", get(nni_request_records))
        .route("/nni/heartbeat/errors", get(nni_heartbeat_errors))
        .route("/nni/network-stats", get(nni_network_stats))
        .route("/nni/rewards", get(nni_rewards))
        .route("/nni/bancor/market", get(nni_bancor_market))
        .route("/nni/bancor/candles", get(nni_bancor_candles))
        .route("/nni/bancor/trades", get(nni_bancor_market_trades))
        .route("/nni/bancor/quote", post(nni_bancor_quote))
        .route("/nni/bancor/account", get(nni_bancor_account))
        .route("/nni/bancor/trade", post(nni_bancor_trade))
        .route("/nni/assets/market", get(nni_assets_market))
        .route("/nni/assets/account", get(nni_assets_account))
        .route("/nni/assets/transfer", post(nni_asset_transfer))
        .route("/nni/assets/transfers", get(nni_asset_transfer_history))
        .route("/nni/assets/c2c", post(nni_c2c::request).layer(DefaultBodyLimit::max(8192)))
        .merge(nni_owner_financial::routes())
        .route(
            "/nni/heartbeat/errors/clear",
            post(nni_clear_heartbeat_errors),
        )
        .route("/logs/files", get(logs_files))
        .route("/logs/latest", get(logs_latest))
        .route("/debug/tasks/:task_id", get(task_debug_detail))
        .route("/debug/recent-robot-tasks", get(recent_robot_tasks))
        .route("/debug/usage-records", get(usage_records))
        .route("/debug/usage-records/:record_id", get(usage_record_detail))
        .route("/observability/slo", get(observability_slo_metrics))
        .route("/wechat/login-status", get(wechat_login_status))
        .route("/wechat/login-qr/start", post(wechat_login_qr_start))
        .route("/wechat/login-qr/wait", post(wechat_login_qr_wait))
        .route("/whatsapp-web/login-status", get(whatsapp_web_login_status))
        .route("/whatsapp-web/logout", post(whatsapp_web_logout))
        .route("/services/:service/:action", post(control_service))
        .route("/system/restart", post(restart_system))
        .route("/pi-app/status", get(pi_app_status))
        .route("/pi-app/restart", post(restart_pi_app))
        .route(
            "/admin/workspace-update",
            get(get_workspace_update).post(start_workspace_update),
        )
        .route(
            "/admin/workspace-update/build-ui",
            post(start_workspace_update_ui_only),
        )
        .route(
            "/admin/workspace-update/preserve-nginx",
            post(start_workspace_update_preserve_nginx),
        )
        .route(
            "/admin/workspace-update/build-clawd",
            post(start_workspace_update_clawd_only),
        )
        .route("/admin/nginx", get(get_nginx_ui_status))
        .route(
            "/admin/local-mdns",
            get(get_local_mdns_status).post(update_local_mdns),
        )
        .route("/system/local-https-ca", get(download_local_https_ca))
        .route(
            "/admin/webd-exposure",
            get(get_webd_exposure_status).post(update_webd_exposure),
        )
        .route(
            "/admin/workspace-update/nginx-enable",
            post(start_workspace_update_nginx_enable),
        )
        .route(
            "/admin/workspace-update/nginx-disable",
            post(start_workspace_update_nginx_disable),
        )
        .route(
            "/admin/workspace-update/local-https-prepare",
            post(start_local_https_prepare),
        )
        .route(
            "/admin/workspace-update/local-https-enable",
            post(start_local_https_enable),
        )
        .route(
            "/admin/workspace-update/local-https-restore",
            post(start_local_https_restore),
        )
        .route(
            "/admin/workspace-update/deploy-release",
            post(start_workspace_update_release_deploy),
        )
        .route(
            "/admin/workspace-update/restore-release",
            post(start_workspace_update_release_restore),
        )
        .route(
            "/admin/workspace-update/enable-source",
            post(start_workspace_update_source_checkout),
        )
        .route(
            "/admin/workspace-update/cancel",
            post(cancel_workspace_update),
        )
        .route("/admin/factory-reset", post(factory_reset_handler))
        .route("/local/interaction-context", get(local_interaction_context))
        .route(
            "/admin/model-config",
            get(get_model_config).post(update_model_config),
        )
        .route(
            "/admin/provider-keys",
            get(get_provider_keys).post(update_provider_keys),
        )
        .route("/admin/restart-clawd", post(restart_clawd))
        .route(
            "/admin/auth-keys",
            get(get_auth_keys).post(create_auth_key_handler),
        )
        .route(
            "/admin/auth-keys/:key_id/full",
            get(get_auth_key_full_handler),
        )
        .route(
            "/admin/channel-binds/feishu/start",
            post(start_feishu_bind_session_handler),
        )
        .route(
            "/admin/channel-binds/feishu/:session_id",
            get(get_feishu_bind_session_handler),
        )
        .route(
            "/admin/channel-binds/lark/start",
            post(start_lark_bind_session_handler),
        )
        .route(
            "/admin/channel-binds/lark/:session_id",
            get(get_lark_bind_session_handler),
        )
        .route(
            "/internal/channel/lark/detect",
            post(detect_lark_bind_session_handler),
        )
        .route(
            "/admin/auth-keys/:key_id",
            put(update_auth_key_handler).delete(delete_auth_key_handler),
        )
        .route(
            "/internal/webd/verify-login",
            post(webd_internal_verify_login),
        )
        .route("/internal/llm/text", post(internal_llm_text))
        .route("/internal/nni/action", post(internal_nni_action))
        .route("/internal/skills/admit", post(internal_skill_admit))
        .route("/admin/webd-accounts", post(admin_upsert_webd_account))
}

#[derive(Debug, Deserialize)]
struct InternalLlmTextRequest {
    #[serde(default)]
    skill_name: String,
    #[serde(default)]
    prompt_source: String,
    #[serde(default)]
    vendor: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    system: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    prompt: String,
    temperature: Option<f64>,
    max_tokens: Option<u64>,
}

#[derive(Debug, Serialize)]
struct InternalLlmTextResponse {
    text: String,
    prompt_source: String,
    model: String,
    provider: String,
}

#[derive(Debug, Deserialize)]
struct InternalSkillAdmissionRequest {
    source: String,
    #[serde(default = "default_true_bool")]
    enabled: bool,
    #[serde(default)]
    allow_network: bool,
}

fn default_true_bool() -> bool {
    true
}

#[derive(Clone, Debug)]
struct NniSignatureHelperOutput {
    ok: bool,
    payload: Value,
    error: Option<String>,
    stderr_tail: String,
    exit_code: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NniDeviceActionRequest {
    action: String,
    #[serde(default)]
    timestamp: Option<i64>,
    #[serde(default)]
    challenge: Option<String>,
}

#[path = "ui_routes/aipp_engagement.rs"]
mod aipp_engagement;
use self::aipp_engagement::aipp_engagement;

include!("ui_routes/config_helpers.rs");
include!("ui_routes/agent_config.rs");
include!("ui_routes/git_remote_config.rs");
include!("ui_routes/runtime_version.rs");
include!("ui_routes/host_system.rs");
include!("ui_routes/storage_governance.rs");
include!("ui_routes/artifact_retention_preview.rs");
include!("ui_routes/device_overview.rs");
include!("ui_routes/delivery_attention.rs");
#[path="ui_routes/operations_panel.rs"]
mod operations_panel;
include!("ui_routes/host_dependencies.rs");
include!("ui_routes/system_diagnostics.rs");
include!("ui_routes/managed_runtime_assets.rs");
include!("ui_routes/nni_internal_llm.rs");

#[cfg(test)]
#[path = "ui_routes/agent_config_tests.rs"]
mod agent_config_unit_tests;
#[cfg(test)]
#[path = "ui_routes/git_remote_config_tests.rs"]
mod git_remote_config_tests;
include!("ui_routes/nni_request_records.rs");
#[cfg(test)]
#[path = "ui_routes/nni_history_tests.rs"]
mod nni_history_tests;
include!("ui_routes/nni_remote_api.rs");
include!("ui_routes/nni_owner_identity.rs");
include!("ui_routes/nni_remote_join.rs");
include!("ui_routes/nni_rewards.rs");
include!("ui_routes/nni_bancor.rs");
include!("ui_routes/nni_bancor_candles.rs");
include!("ui_routes/nni_asset_transfer.rs");
include!("ui_routes/nni_skill_gateway.rs");
#[path = "ui_routes/pending_bound_files.rs"]
mod pending_bound_files;
include!("ui_routes/auth_feishu_bind.rs");
include!("ui_routes/feishu_meeting_followups.rs");
include!("ui_routes/channel_registration_transport.rs");
include!("ui_routes/channel_registration_guard.rs");
include!("ui_routes/channel_configuration_operations.rs");
include!("ui_routes/channel_registration_application.rs");
include!("ui_routes/factory_reset.rs");
include!("ui_routes/channel_config.rs");
include!("ui_routes/teaching_trace_security.rs");
include!("ui_routes/task_debug_trace.rs");
include!("ui_routes/task_debug_read.rs");
include!("ui_routes/logs_usage_debug.rs");
include!("ui_routes/slo_metrics.rs");
include!("ui_routes/service_control.rs");
include!("ui_routes/workspace_update_git.rs");
include!("ui_routes/workspace_update.rs");
include!("ui_routes/workspace_nginx.rs");
include!("ui_routes/remote_access.rs");
include!("ui_routes/workspace_webd.rs");
include!("ui_routes/health_skills_import.rs");
include!("ui_routes/model_provider_config.rs");
include!("ui_routes/model_settings_files.rs");
include!("ui_routes/model_settings_credentials.rs");
include!("ui_routes/model_settings_mutations.rs");
include!("ui_routes/model_settings_api.rs");
include!("ui_routes/model_catalog_read.rs");
include!("ui_routes/skill_import_config.rs");
include!("ui_routes/skill_policy_review.rs");
include!("ui_routes/skill_store_installation.rs");
include!("ui_routes/skill_store.rs");
include!("ui_routes/skill_store_operations.rs");
include!("ui_routes/aipp_activity_query.rs");
include!("ui_routes/aipp_download_storage.rs");
include!("ui_routes/aipp_file_removal.rs");
include!("ui_routes/aipp_editions.rs");
#[cfg(test)]
#[path = "ui_routes/aipp_editions_tests.rs"]
mod edition_tests;
include!("ui_routes/aipp.rs");
include!("ui_routes/aipp_workbench.rs");
include!("ui_routes/aipp_transcripts.rs");
include!("ui_routes/aipp_transcript_history.rs");
include!("ui_routes/aipp_transcript_frame.rs");
include!("ui_routes/aipp_assets.rs");
#[path = "ui_routes/aipp_accounts.rs"]
mod aipp_accounts;
use aipp_accounts::{control_aipp_account, public_account_use, task_account_use};
include!("ui_routes/llm_skill_config.rs");
include!("ui_routes/llm_config_write.rs");
include!("ui_routes/configuration_reads.rs");
include!("ui_routes/skill_switch_update.rs");
include!("ui_routes/messaging_login.rs");

#[cfg(test)]
#[path = "ui_routes_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "ui_routes/model_provider_config_tests.rs"]
mod model_provider_config_tests;

#[cfg(test)]
#[path = "ui_routes/task_debug_trace_tests.rs"]
mod task_debug_trace_tests;

#[cfg(test)]
#[path = "ui_routes/model_catalog_read_tests.rs"]
mod model_catalog_read_tests;

#[cfg(test)]
#[path = "ui_routes/model_settings_integrity_tests.rs"]
mod model_settings_integrity_tests;

#[cfg(test)]
#[path = "ui_routes/configuration_write_tests.rs"]
mod configuration_write_tests;

#[cfg(test)]
#[path = "ui_routes/provider_credential_tests.rs"]
mod provider_credential_tests;

#[cfg(test)]
#[path = "ui_routes/configuration_read_tests.rs"]
mod configuration_read_tests;

#[cfg(test)]
#[path = "ui_routes/llm_credentials_tests.rs"]
mod llm_credentials_tests;

#[cfg(test)]
#[path = "ui_routes/model_control_plane_tests.rs"]
mod model_control_plane_tests;

#[cfg(test)]
#[path = "ui_routes/health_runtime_tests.rs"]
mod health_runtime_tests;

#[cfg(test)]
#[path = "ui_routes/slo_metrics_tests.rs"]
mod slo_metrics_tests;

#[cfg(test)]
#[path = "ui_routes/teaching_trace_security_tests.rs"]
mod teaching_trace_security_tests;

#[cfg(test)]
#[path = "ui_routes/skill_store_tests.rs"]
mod skill_store_tests;

#[cfg(test)]
#[path = "ui_routes/skill_upload_stream_tests.rs"]
mod skill_upload_stream_tests;

#[cfg(test)]
#[path = "ui_routes/aipp_tests.rs"]
mod aipp_tests;

#[cfg(test)]
#[path = "ui_routes/crypto_credentials_tests.rs"]
mod crypto_credentials_tests;

#[cfg(test)]
#[path = "ui_routes/host_system_tests.rs"]
mod host_system_tests;

#[cfg(test)]
#[path = "ui_routes/host_system_runtime_tests.rs"]
mod host_system_runtime_tests;

#[cfg(test)]
#[path = "ui_routes/host_dependencies_tests.rs"]
mod host_dependencies_tests;

#[cfg(test)]
#[path = "ui_routes/nni_device_tests.rs"]
mod nni_device_tests;

#[cfg(test)]
#[path = "ui_routes/nni_skill_gateway_tests.rs"]
mod nni_skill_gateway_tests;

#[cfg(test)]
#[path = "ui_routes/logs_runtime_tests.rs"]
mod logs_runtime_tests;

#[cfg(test)]
#[path = "ui_routes/workspace_nginx_tests.rs"]
mod workspace_nginx_tests;

#[cfg(test)]
#[path = "ui_routes/workspace_webd_tests.rs"]
mod workspace_webd_tests;

#[cfg(test)]
#[path = "ui_routes/auth_contract_tests.rs"]
mod auth_contract_tests;

#[cfg(test)]
#[path = "ui_routes/principal_identity_lifecycle_tests.rs"]
mod principal_identity_lifecycle_tests;

#[cfg(test)]
#[path = "ui_routes/messaging_login_tests.rs"]
mod messaging_login_tests;
