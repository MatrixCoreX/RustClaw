//! clawcli — terminal CLI for interacting with clawd.

mod assistant_presentation;
mod auth;
mod chat;
mod chat_attachments;
mod chat_background;
mod chat_command;
mod chat_editor;
mod chat_session;
mod client;
mod commands;
mod events;
mod interrupt;
mod output;
mod replay;
mod resources;
mod task;
mod terminal_capabilities;

use anyhow::Result;
use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};
use clap_complete::{generate, Shell};
use std::path::PathBuf;

const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8787";

#[derive(Parser)]
#[command(name = "clawcli")]
#[command(about = "Terminal CLI to interact with clawd")]
#[command(subcommand_required = false)]
struct Cli {
    #[arg(long, default_value = DEFAULT_BASE_URL)]
    base_url: String,

    /// Admin key. Defaults to APP_ADMIN_KEY or the first enabled admin key in auth_keys.
    #[arg(short, long)]
    key: Option<String>,

    /// High risk: request admin-only approval bypass and danger-full execution.
    #[arg(long, global = true)]
    yolo: bool,

    #[command(subcommand)]
    cmd: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Interactive chat mode.
    Chat {
        /// Start a new persisted thread instead of continuing the latest one.
        #[arg(long = "new", conflicts_with = "conversation_id")]
        new_conversation: bool,
        /// Continue a specific persisted conversation.
        #[arg(long)]
        conversation_id: Option<String>,
        /// Print raw task events as JSONL.
        #[arg(long)]
        jsonl: bool,
        /// Add a file attachment before the first turn.
        #[arg(long = "file")]
        files: Vec<PathBuf>,
        /// Add an image attachment before the first turn.
        #[arg(long = "image")]
        images: Vec<PathBuf>,
    },

    /// GET /v1/health
    Health,

    /// POST /v1/tasks with kind=ask and payload {"text": "..."}.
    Submit {
        #[arg(short, long)]
        text: String,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        detach: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
    },

    /// Submit or resume an ask task and wait by default, suitable for scripts.
    Exec {
        #[arg(required = true, num_args = 1.., trailing_var_arg = true)]
        prompt: Vec<String>,
        #[arg(long)]
        profile: Option<String>,
        #[arg(long)]
        resume_task_id: Option<String>,
        #[arg(long)]
        detach: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        jsonl: bool,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long, default_value_t = 1000)]
        poll_interval_ms: u64,
        #[arg(long)]
        continue_on_background: bool,
        #[arg(long)]
        fail_on_background: bool,
        #[arg(long)]
        artifact_dir: Option<PathBuf>,
        #[arg(long)]
        print_effective_config: bool,
    },

    /// Coding-agent commands.
    Code {
        #[command(subcommand)]
        command: CodeCommand,
    },

    /// Submit and inspect tasks with structured goal metadata.
    Goal {
        #[command(subcommand)]
        command: GoalCommand,
    },

    /// Navigate and resume task sessions.
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },

    /// POST /v1/tasks with kind=run_skill.
    RunSkill {
        skill_name: String,
        #[arg(long = "args-json")]
        args_json: Option<String>,
        #[arg(long = "args-file")]
        args_file: Option<PathBuf>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
    },

    /// Continue an existing task through a user_followup payload.
    Resume {
        /// Existing task id to continue.
        task_id: String,
        /// Follow-up text for this continuation.
        #[arg(short, long)]
        text: String,
    },

    /// GET /v1/tasks/:task_id
    Get {
        task_id: String,
        #[arg(long)]
        events: bool,
        #[command(flatten)]
        event_filters: EventFilterArgs,
        #[arg(long)]
        events_output: Option<PathBuf>,
    },

    /// Poll GET /v1/tasks/:task_id until interrupted or terminal.
    Watch {
        task_id: String,
        #[arg(long)]
        events: bool,
        #[command(flatten)]
        event_filters: EventFilterArgs,
        #[arg(long)]
        until_terminal: bool,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        jsonl: bool,
    },

    /// Print task event stream from GET /v1/tasks/:task_id.
    Events {
        task_id: String,
        #[command(flatten)]
        event_filters: EventFilterArgs,
        #[arg(long)]
        jsonl: bool,
        /// Follow the resumable live event stream until a terminal event.
        #[arg(long)]
        follow: bool,
        /// Resume after this event sequence id.
        #[arg(long, default_value_t = 0)]
        cursor: u64,
    },

    /// Print task event stream through the task API, without reading raw clawd logs.
    Logs {
        task_id: String,
        #[command(flatten)]
        event_filters: EventFilterArgs,
        #[arg(long)]
        jsonl: bool,
    },

    /// Print a stable task report summary.
    Report {
        task_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        events: bool,
    },

    /// Print coding-oriented task evidence summary.
    Review {
        task_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        events: bool,
    },

    /// Print subagent child-run summaries for a task.
    Subagents {
        task_id: String,
        #[command(subcommand)]
        command: Option<SubagentCommand>,
        #[arg(long)]
        json: bool,
    },

    /// Print numbered LLM request/response trace for a task.
    LlmTrace {
        task_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        raw: bool,
        #[arg(long)]
        limit: Option<usize>,
    },

    /// Terminal task console.
    Tui {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        task_id: Option<String>,
        #[arg(long)]
        events: bool,
        #[arg(long)]
        once: bool,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        interactive: bool,
        #[arg(long)]
        export_path: Option<PathBuf>,
    },

    /// Inspect structured permission and policy machine fields.
    Permission {
        #[command(subcommand)]
        command: PermissionCommand,
    },

    /// Inspect provider/model capability metadata.
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },

    /// Inspect configured MCP servers and discovered tools.
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },

    /// POST /v1/tasks/active
    Active {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        exclude_task_id: Option<String>,
        #[arg(long)]
        json: bool,
    },

    /// Run an owned scheduled job now. Reuse request-id on network retries.
    AutomationRunNow {
        #[arg(long)]
        job_id: String,
        #[arg(long)]
        request_id: uuid::Uuid,
    },

    /// POST /v1/tasks/automation-runs
    AutomationRuns {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        job_id: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        json: bool,
    },

    /// POST /v1/tasks/cancel
    Cancel {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        exclude_task_id: Option<String>,
    },

    /// POST /v1/tasks/cancel-by-task-id
    CancelTask { task_id: String },

    /// POST /v1/tasks/resume-by-task-id
    ResumeTask {
        task_id: String,
        #[arg(long = "checkpoint-id")]
        checkpoint_id: Option<String>,
        #[arg(long = "resume-reason")]
        resume_reason: Option<String>,
        #[arg(long = "message")]
        user_message: Option<String>,
        #[arg(long = "constraints-json")]
        constraints_json: Option<String>,
        #[arg(
            long = "approval-decision",
            value_enum,
            requires = "approval_request_id"
        )]
        approval_decision: Option<task::ApprovalDecisionArg>,
        #[arg(long = "approval-request-id", requires = "approval_decision")]
        approval_request_id: Option<String>,
    },

    /// Continue a task by task id, optionally with a user message.
    Continue {
        task_id: String,
        #[arg(num_args = 0.., trailing_var_arg = true)]
        message: Vec<String>,
        #[arg(long)]
        json: bool,
    },

    /// Wait until a task reaches a selected machine lifecycle state.
    Wait {
        task_id: String,
        #[arg(long, value_enum, default_value = "terminal")]
        until: WaitUntil,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        jsonl: bool,
    },

    /// POST /v1/tasks/pause-by-task-id
    PauseTask {
        task_id: String,
        #[arg(long)]
        pause_seconds: Option<u64>,
    },

    /// POST /v1/tasks/cancel-one by active task index.
    CancelIndex {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        index: usize,
        #[arg(long)]
        exclude_task_id: Option<String>,
    },

    /// GET /v1/skills or /v1/skills/config.
    Skills {
        #[arg(long)]
        config: bool,
        #[arg(long)]
        json: bool,
    },

    /// Show registry capability metadata from /v1/skills/config.
    Capabilities {
        #[arg(long)]
        json: bool,
    },

    /// POST /v1/admin/reload-skills
    ReloadSkills,

    /// Export or inspect recorded task replay bundles.
    Replay {
        #[command(subcommand)]
        command: ReplayCommand,
    },

    /// Generate shell completion script.
    Completions {
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Subcommand)]
enum SubagentCommand {
    /// Open one child task and show its durable report.
    Open {
        child_task_id: String,
        #[arg(long)]
        events: bool,
    },
    /// Add guidance to one child and resume it from its latest checkpoint.
    Steer {
        child_task_id: String,
        #[arg(short, long)]
        message: Option<String>,
        #[arg(long)]
        constraints_json: Option<String>,
    },
    /// Pause one child task without affecting its siblings.
    Pause {
        child_task_id: String,
        #[arg(long)]
        pause_seconds: Option<u64>,
    },
    /// Resume one paused or waiting child task.
    Resume { child_task_id: String },
    /// Stop one active child task.
    Stop { child_task_id: String },
    /// Stop only the active children belonging to this parent task.
    StopAll,
    /// Close one terminal child thread without deleting its audit history.
    Close { child_task_id: String },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum WaitUntil {
    Completed,
    Terminal,
    Background,
    NeedsUser,
}

#[derive(Subcommand)]
enum PermissionCommand {
    /// Summarize permission decisions recorded on a task.
    Inspect {
        task_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Same machine summary as inspect, intended for scripts that want JSON evidence.
    Explain {
        task_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Summarize capability availability and policy metadata.
    Capability {
        #[arg(long)]
        skill: Option<String>,
        #[arg(long)]
        capability: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List durable scoped approval grants owned by the authenticated actor.
    Grants {
        #[arg(long)]
        json: bool,
    },
    /// Revoke one durable scoped approval grant.
    Revoke {
        grant_id: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ModelsCommand {
    /// GET /v1/models/catalog
    Catalog {
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print selected provider/model readiness from /v1/models/catalog.
    Readiness {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// List configured MCP servers.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show MCP server lifecycle state.
    Status {
        server: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List discovered MCP tools.
    Tools {
        server: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Run a protocol ping without invoking a tool.
    Test {
        server: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum GoalCommand {
    /// Submit an ask task with a structured goal contract.
    Start {
        #[arg(required = true, num_args = 1.., trailing_var_arg = true)]
        prompt: Vec<String>,
        #[arg(long)]
        objective: Option<String>,
        #[arg(long = "done")]
        done_conditions: Vec<String>,
        #[arg(long = "verify")]
        verification_commands: Vec<String>,
        #[arg(long = "constraint")]
        constraints: Vec<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        detach: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
    },
    /// Print the structured goal projection for a task.
    Status {
        task_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Pause a goal task through the existing checkpoint pause control.
    Pause {
        task_id: String,
        #[arg(long)]
        pause_seconds: Option<u64>,
    },
    /// Resume a goal task through the existing checkpoint resume control.
    Resume {
        task_id: String,
        #[arg(long = "checkpoint-id")]
        checkpoint_id: Option<String>,
        #[arg(long = "message")]
        user_message: Option<String>,
        #[arg(long = "constraints-json")]
        constraints_json: Option<String>,
    },
    /// Patch structured goal metadata on an existing task.
    Edit {
        task_id: String,
        #[arg(long = "goal-json")]
        goal_json: Option<String>,
        #[arg(long)]
        objective: Option<String>,
        #[arg(long = "done")]
        done_conditions: Vec<String>,
        #[arg(long = "verify")]
        verification_commands: Vec<String>,
        #[arg(long = "constraint")]
        constraints: Vec<String>,
        #[arg(long = "allowed-scope")]
        allowed_scopes: Vec<String>,
        #[arg(long = "forbidden-action")]
        forbidden_actions: Vec<String>,
        #[arg(long = "goal-status")]
        goal_status: Option<String>,
    },
    /// Remove structured goal metadata from an existing task payload.
    Clear { task_id: String },
}

#[derive(Subcommand)]
enum CodeCommand {
    /// Run a coding-agent task with exec --profile coding.
    Run {
        #[arg(required = true, num_args = 1.., trailing_var_arg = true)]
        prompt: Vec<String>,
        #[arg(long)]
        resume_task_id: Option<String>,
        #[arg(long)]
        detach: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        jsonl: bool,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long, default_value_t = 1000)]
        poll_interval_ms: u64,
        #[arg(long)]
        continue_on_background: bool,
        #[arg(long)]
        fail_on_background: bool,
        #[arg(long)]
        artifact_dir: Option<PathBuf>,
        #[arg(long)]
        print_effective_config: bool,
    },
    /// Alias for report focused on coding task status.
    Status {
        task_id: String,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        events: bool,
    },
    /// Alias for the coding-oriented review summary.
    Review {
        task_id: String,
        /// Run a fresh read-only review before printing the report.
        #[arg(long = "run")]
        run: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        events: bool,
    },
    /// Continue a coding task by task id.
    Continue {
        task_id: String,
        #[arg(num_args = 0.., trailing_var_arg = true)]
        message: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect the current workspace or a reversible checkpoint diff.
    Diff {
        #[arg(long = "checkpoint-id")]
        checkpoint_id: Option<String>,
        #[arg(long = "path")]
        paths: Vec<String>,
        #[arg(long)]
        detach: bool,
        #[arg(long, conflicts_with = "jsonl")]
        json: bool,
        #[arg(long)]
        jsonl: bool,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long, default_value_t = 1000)]
        poll_interval_ms: u64,
    },
    /// Rewind a reversible workspace checkpoint after one-shot approval.
    Rewind {
        #[arg(long = "checkpoint-id")]
        checkpoint_id: String,
        #[arg(long)]
        detach: bool,
        #[arg(long, conflicts_with = "jsonl")]
        json: bool,
        #[arg(long)]
        jsonl: bool,
        #[arg(long)]
        timeout_seconds: Option<u64>,
        #[arg(long, default_value_t = 1000)]
        poll_interval_ms: u64,
    },
    /// Compatibility fallback for `clawcli code <prompt...>`.
    #[command(external_subcommand)]
    Prompt(Vec<String>),
}

#[derive(Subcommand)]
enum SessionCommand {
    /// List active task sessions for a user/chat pair.
    List {
        #[arg(long)]
        user_id: i64,
        #[arg(long)]
        chat_id: i64,
        #[arg(long)]
        json: bool,
    },
    /// Show a task session summary by task/session id.
    Show {
        session_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Resume a task session by task/session id.
    Resume {
        session_id: String,
        #[arg(num_args = 0..)]
        message: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Continue the latest locally persisted chat thread with a new turn.
    ContinueLatest {
        #[arg(required = true, num_args = 1..)]
        message: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Mark a locally saved task session archived.
    Archive {
        session_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Delete a locally saved task session.
    Delete {
        session_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Fork local session metadata under a new session id.
    Fork {
        session_id: String,
        new_session_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Fork a session at a journal event without deleting the original history.
    Rewind {
        session_id: String,
        #[arg(long = "to-event")]
        to_event: u64,
        #[arg(long = "new-session-id")]
        new_session_id: Option<String>,
        #[arg(long = "rewind-workspace")]
        rewind_workspace: bool,
        #[arg(long)]
        json: bool,
    },
}

impl WaitUntil {
    fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Terminal => "terminal",
            Self::Background => "background",
            Self::NeedsUser => "needs_user",
        }
    }
}

#[derive(Subcommand)]
enum ReplayCommand {
    /// Export a redacted replay bundle for an existing task.
    Export {
        task_id: String,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Fork a recorded checkpoint into a new offline bundle. Never executes tasks.
    Fork {
        bundle: PathBuf,
        #[arg(long)]
        checkpoint: String,
        /// Suppress one recorded result by its one-based index for a what-if replay.
        #[arg(long)]
        omit_result: Option<usize>,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Inspect a replay bundle without calling providers or tools.
    Run {
        bundle: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        coverage: bool,
        #[arg(long, value_enum, default_value_t = ReplayView::Summary)]
        view: ReplayView,
    },
    /// Compare two replay bundles using stable machine fields.
    Diff {
        left: PathBuf,
        right: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ReplayView {
    Summary,
    Llm,
    Tools,
    Checkpoints,
}

impl ReplayView {
    fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Llm => "llm",
            Self::Tools => "tools",
            Self::Checkpoints => "checkpoints",
        }
    }
}

#[derive(Args, Debug, Clone, Default)]
struct EventFilterArgs {
    #[arg(long = "event-type")]
    event_types: Vec<String>,
    #[arg(long = "checkpoint-id")]
    checkpoint_id: Option<String>,
    #[arg(long = "policy-decision")]
    policy_decision: Option<String>,
    #[arg(long = "subagent-id")]
    subagent_id: Option<String>,
    #[arg(long = "async-job-id")]
    async_job_id: Option<String>,
}

fn main() -> Result<()> {
    let mut command = Cli::command().about(resources::product_text("cli.about"));
    localize_command_help(&mut command);
    let matches = command.get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let base_url = claw_core::product_identity::env_string("BASE_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cli.base_url.clone());
    let base_url = base_url.trim_end_matches('/');
    let key: Option<String> = cli.key.or_else(auth::default_admin_key);
    let submission_options = task::TaskSubmissionOptions {
        yolo: cli.yolo,
        permission_mode: None,
    };
    let cmd = cli.cmd.unwrap_or(Command::Chat {
        new_conversation: false,
        conversation_id: None,
        jsonl: false,
        files: Vec::new(),
        images: Vec::new(),
    });

    match &cmd {
        Command::Chat {
            new_conversation,
            conversation_id,
            jsonl,
            files,
            images,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            chat::run_chat(
                base_url,
                k,
                conversation_id.as_deref(),
                *new_conversation,
                *jsonl,
                submission_options,
                files,
                images,
            )
        }
        Command::Health => commands::run_health(base_url, key.as_deref()),
        Command::Submit {
            text,
            wait,
            detach,
            json,
            interval_ms,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_submit(
                base_url,
                k,
                text,
                *wait,
                *detach,
                *json,
                *interval_ms,
                submission_options,
            )
        }
        Command::Exec {
            prompt,
            profile,
            resume_task_id,
            detach,
            json,
            jsonl,
            timeout_seconds,
            poll_interval_ms,
            continue_on_background,
            fail_on_background,
            artifact_dir,
            print_effective_config,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            let prompt = prompt.join(" ");
            run_exec_command(
                base_url,
                k,
                &prompt,
                profile.as_deref(),
                resume_task_id.as_deref(),
                *detach,
                *json,
                *jsonl,
                *timeout_seconds,
                *poll_interval_ms,
                *continue_on_background,
                *fail_on_background,
                artifact_dir.as_ref(),
                *print_effective_config,
                submission_options,
            )
        }
        Command::Code { command } => match command {
            CodeCommand::Run {
                prompt,
                resume_task_id,
                detach,
                json,
                jsonl,
                timeout_seconds,
                poll_interval_ms,
                continue_on_background,
                fail_on_background,
                artifact_dir,
                print_effective_config,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                let prompt = prompt.join(" ");
                run_exec_command(
                    base_url,
                    k,
                    &prompt,
                    Some("coding"),
                    resume_task_id.as_deref(),
                    *detach,
                    *json,
                    *jsonl,
                    *timeout_seconds,
                    *poll_interval_ms,
                    *continue_on_background,
                    *fail_on_background,
                    artifact_dir.as_ref(),
                    *print_effective_config,
                    submission_options,
                )
            }
            CodeCommand::Status {
                task_id,
                json,
                events,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_report(base_url, k, task_id, *json, *events)
            }
            CodeCommand::Review {
                task_id,
                run,
                json,
                events,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                if *run {
                    commands::run_review_once(
                        base_url,
                        k,
                        task_id,
                        *json,
                        *events,
                        submission_options,
                    )
                } else {
                    commands::run_review(base_url, k, task_id, *json, *events)
                }
            }
            CodeCommand::Continue {
                task_id,
                message,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                let message = (!message.is_empty()).then(|| message.join(" "));
                commands::run_continue_task(base_url, k, task_id, message.as_deref(), *json)
            }
            CodeCommand::Diff {
                checkpoint_id,
                paths,
                detach,
                json,
                jsonl,
                timeout_seconds,
                poll_interval_ms,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                run_code_capability_command(
                    base_url,
                    k,
                    "workspace.diff",
                    commands::workspace_diff_args(checkpoint_id.as_deref(), paths),
                    *detach,
                    *json,
                    *jsonl,
                    *timeout_seconds,
                    *poll_interval_ms,
                    submission_options,
                )
            }
            CodeCommand::Rewind {
                checkpoint_id,
                detach,
                json,
                jsonl,
                timeout_seconds,
                poll_interval_ms,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                run_code_capability_command(
                    base_url,
                    k,
                    "workspace.revert_checkpoint",
                    commands::workspace_rewind_args(checkpoint_id),
                    *detach,
                    *json,
                    *jsonl,
                    *timeout_seconds,
                    *poll_interval_ms,
                    submission_options,
                )
            }
            CodeCommand::Prompt(prompt) => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                let prompt = prompt.join(" ");
                run_exec_command(
                    base_url,
                    k,
                    &prompt,
                    Some("coding"),
                    None,
                    false,
                    false,
                    false,
                    None,
                    1000,
                    false,
                    false,
                    None,
                    false,
                    submission_options,
                )
            }
        },
        Command::Goal { command } => match command {
            GoalCommand::Start {
                prompt,
                objective,
                done_conditions,
                verification_commands,
                constraints,
                wait,
                detach,
                json,
                interval_ms,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                let prompt = prompt.join(" ");
                commands::run_goal_start(
                    base_url,
                    k,
                    &prompt,
                    objective.as_deref(),
                    done_conditions,
                    verification_commands,
                    constraints,
                    *wait,
                    *detach,
                    *json,
                    *interval_ms,
                    submission_options,
                )
            }
            GoalCommand::Status { task_id, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_goal_status(base_url, k, task_id, *json)
            }
            GoalCommand::Pause {
                task_id,
                pause_seconds,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_goal_pause(base_url, k, task_id, *pause_seconds)
            }
            GoalCommand::Resume {
                task_id,
                checkpoint_id,
                user_message,
                constraints_json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_goal_resume(
                    base_url,
                    k,
                    task_id,
                    checkpoint_id.as_deref(),
                    user_message.as_deref(),
                    constraints_json.as_deref(),
                )
            }
            GoalCommand::Edit {
                task_id,
                goal_json,
                objective,
                done_conditions,
                verification_commands,
                constraints,
                allowed_scopes,
                forbidden_actions,
                goal_status,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_goal_edit(
                    base_url,
                    k,
                    task_id,
                    goal_json.as_deref(),
                    objective.as_deref(),
                    done_conditions,
                    verification_commands,
                    constraints,
                    allowed_scopes,
                    forbidden_actions,
                    goal_status.as_deref(),
                )
            }
            GoalCommand::Clear { task_id } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_goal_clear(base_url, k, task_id)
            }
        },
        Command::Session { command } => match command {
            SessionCommand::List {
                user_id,
                chat_id,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_session_list(base_url, k, *user_id, *chat_id, *json)
            }
            SessionCommand::Show { session_id, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_session_show(base_url, k, session_id, *json)
            }
            SessionCommand::Resume {
                session_id,
                message,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                let message = (!message.is_empty()).then(|| message.join(" "));
                commands::run_session_resume(base_url, k, session_id, message.as_deref(), *json)
            }
            SessionCommand::ContinueLatest { message, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_session_continue_latest(
                    base_url,
                    k,
                    &message.join(" "),
                    *json,
                    submission_options,
                )
            }
            SessionCommand::Archive { session_id, json } => {
                commands::run_session_archive(session_id, *json)
            }
            SessionCommand::Delete { session_id, json } => {
                commands::run_session_delete(session_id, *json)
            }
            SessionCommand::Fork {
                session_id,
                new_session_id,
                json,
            } => commands::run_session_fork(session_id, new_session_id, *json),
            SessionCommand::Rewind {
                session_id,
                to_event,
                new_session_id,
                rewind_workspace,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_session_rewind(
                    base_url,
                    k,
                    session_id,
                    *to_event,
                    new_session_id.as_deref(),
                    *rewind_workspace,
                    *json,
                    submission_options,
                )
            }
        },
        Command::RunSkill {
            skill_name,
            args_json,
            args_file,
            wait,
            json,
            interval_ms,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_skill(
                base_url,
                k,
                skill_name,
                args_json.as_deref(),
                args_file.as_ref(),
                *wait,
                *json,
                *interval_ms,
                submission_options,
            )
        }
        Command::Resume { task_id, text } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_resume(base_url, k, task_id, text, submission_options)
        }
        Command::Get {
            task_id,
            events,
            event_filters,
            events_output,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_get(
                base_url,
                k,
                task_id,
                *events,
                &event_filters.event_types,
                event_filters.checkpoint_id.as_deref(),
                event_filters.policy_decision.as_deref(),
                event_filters.subagent_id.as_deref(),
                event_filters.async_job_id.as_deref(),
                events_output.as_ref(),
            )
        }
        Command::Watch {
            task_id,
            events,
            event_filters,
            until_terminal,
            interval_ms,
            json,
            jsonl,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_watch(
                base_url,
                k,
                task_id,
                *events,
                &event_filters.event_types,
                event_filters.checkpoint_id.as_deref(),
                event_filters.policy_decision.as_deref(),
                event_filters.subagent_id.as_deref(),
                event_filters.async_job_id.as_deref(),
                *until_terminal,
                *interval_ms,
                *json,
                *jsonl,
            )
        }
        Command::Events {
            task_id,
            event_filters,
            jsonl,
            follow,
            cursor,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_events(
                base_url,
                k,
                task_id,
                &event_filters.event_types,
                event_filters.checkpoint_id.as_deref(),
                event_filters.policy_decision.as_deref(),
                event_filters.subagent_id.as_deref(),
                event_filters.async_job_id.as_deref(),
                *jsonl,
                *follow,
                *cursor,
            )
        }
        Command::Logs {
            task_id,
            event_filters,
            jsonl,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_logs(
                base_url,
                k,
                task_id,
                &event_filters.event_types,
                event_filters.checkpoint_id.as_deref(),
                event_filters.policy_decision.as_deref(),
                event_filters.subagent_id.as_deref(),
                event_filters.async_job_id.as_deref(),
                *jsonl,
            )
        }
        Command::Report {
            task_id,
            json,
            events,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_report(base_url, k, task_id, *json, *events)
        }
        Command::Review {
            task_id,
            json,
            events,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_review(base_url, k, task_id, *json, *events)
        }
        Command::Subagents {
            task_id,
            command,
            json,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_subagents(base_url, k, task_id, command.as_ref(), *json)
        }
        Command::LlmTrace {
            task_id,
            json,
            raw,
            limit,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_llm_trace(base_url, k, task_id, *json, *raw, *limit)
        }
        Command::Tui {
            user_id,
            chat_id,
            task_id,
            events,
            once,
            interval_ms,
            json,
            interactive,
            export_path,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_tui(
                base_url,
                k,
                *user_id,
                *chat_id,
                task_id.as_deref(),
                *events,
                *once,
                *interval_ms,
                *json,
                *interactive,
                export_path.as_deref(),
            )
        }
        Command::Permission { command } => match command {
            PermissionCommand::Inspect { task_id, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_permission_inspect(base_url, k, task_id, *json)
            }
            PermissionCommand::Explain { task_id, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_permission_explain(base_url, k, task_id, *json)
            }
            PermissionCommand::Capability {
                skill,
                capability,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_permission_capability(
                    base_url,
                    k,
                    skill.as_deref(),
                    capability.as_deref(),
                    *json,
                )
            }
            PermissionCommand::Grants { json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_permission_grants(base_url, k, *json)
            }
            PermissionCommand::Revoke { grant_id, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_permission_revoke(base_url, k, grant_id, *json)
            }
        },
        Command::Models { command } => match command {
            ModelsCommand::Catalog { provider, json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_models_catalog(base_url, k, provider.as_deref(), *json)
            }
            ModelsCommand::Readiness { json } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                commands::run_models_readiness(base_url, k, *json)
            }
        },
        Command::Mcp { command } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_mcp(base_url, k, command)
        }
        Command::Active {
            user_id,
            chat_id,
            exclude_task_id,
            json,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_active(
                base_url,
                k,
                *user_id,
                *chat_id,
                exclude_task_id.clone(),
                *json,
            )
        }
        Command::AutomationRunNow { job_id, request_id } => {
            let key = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_automation_now(base_url, key, job_id, *request_id)
        }
        Command::AutomationRuns {
            user_id,
            chat_id,
            job_id,
            limit,
            json,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_automation_runs(
                base_url,
                k,
                *user_id,
                *chat_id,
                job_id.clone(),
                *limit,
                *json,
            )
        }
        Command::Cancel {
            user_id,
            chat_id,
            exclude_task_id,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_cancel(base_url, k, *user_id, *chat_id, exclude_task_id.clone())
        }
        Command::CancelTask { task_id } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_cancel_task(base_url, k, task_id)
        }
        Command::ResumeTask {
            task_id,
            checkpoint_id,
            resume_reason,
            user_message,
            constraints_json,
            approval_decision,
            approval_request_id,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_resume_task(
                base_url,
                k,
                task_id,
                checkpoint_id.as_deref(),
                resume_reason.as_deref(),
                user_message.as_deref(),
                constraints_json.as_deref(),
                approval_request_id.as_deref(),
                approval_decision.map(|decision| decision.as_str()),
            )
        }
        Command::Continue {
            task_id,
            message,
            json,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            let message = message.join(" ");
            commands::run_continue_task(
                base_url,
                k,
                task_id,
                (!message.trim().is_empty()).then_some(message.as_str()),
                *json,
            )
        }
        Command::Wait {
            task_id,
            until,
            timeout_seconds,
            interval_ms,
            json,
            jsonl,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            let exit_code = commands::run_wait(
                base_url,
                k,
                task_id,
                until.as_str(),
                *timeout_seconds,
                *interval_ms,
                *json,
                *jsonl,
            )?;
            if exit_code == 0 {
                Ok(())
            } else {
                std::process::exit(i32::from(exit_code));
            }
        }
        Command::PauseTask {
            task_id,
            pause_seconds,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_pause_task(base_url, k, task_id, *pause_seconds)
        }
        Command::CancelIndex {
            user_id,
            chat_id,
            index,
            exclude_task_id,
        } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_cancel_index(
                base_url,
                k,
                *user_id,
                *chat_id,
                *index,
                exclude_task_id.clone(),
            )
        }
        Command::Skills { config, json } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_skills(base_url, k, *config, *json)
        }
        Command::Capabilities { json } => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_capabilities(base_url, k, *json)
        }
        Command::ReloadSkills => {
            let k = key.as_deref().ok_or_else(auth::key_required_error)?;
            commands::run_reload_skills(base_url, k)
        }
        Command::Replay { command } => match command {
            ReplayCommand::Export {
                task_id,
                output: output_path,
                json,
            } => {
                let k = key.as_deref().ok_or_else(auth::key_required_error)?;
                replay::run_export(base_url, k, task_id, output_path, *json)
            }
            ReplayCommand::Fork { bundle, checkpoint, omit_result, output } => {
                replay::branch::run(bundle,checkpoint,*omit_result,output)
            }
            ReplayCommand::Run {
                bundle,
                json,
                coverage,
                view,
            } => replay::run_run(bundle, *json, *coverage, view.as_str()),
            ReplayCommand::Diff { left, right, json } => replay::run_diff(left, right, *json),
        },
        Command::Completions { shell } => {
            let mut cmd = Cli::command().about(resources::product_text("cli.about"));
            localize_command_help(&mut cmd);
            let bin_name = cmd.get_name().to_string();
            generate(*shell, &mut cmd, bin_name, &mut std::io::stdout());
            Ok(())
        }
    }
}

fn localize_command_help(command: &mut clap::Command) {
    for subcommand in command.get_subcommands_mut() {
        let key = format!("command.{}", subcommand.get_name());
        if let Some(about) = resources::optional_text(&key) {
            *subcommand = subcommand.clone().about(about);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_exec_command(
    base_url: &str,
    key: &str,
    prompt: &str,
    profile_name: Option<&str>,
    resume_task_id: Option<&str>,
    detach: bool,
    json_output: bool,
    jsonl_output: bool,
    timeout_seconds: Option<u64>,
    interval_ms: u64,
    continue_on_background: bool,
    fail_on_background: bool,
    artifact_dir: Option<&PathBuf>,
    print_effective_config: bool,
    submission_options: task::TaskSubmissionOptions,
) -> Result<()> {
    let exit_code = commands::run_exec(
        base_url,
        key,
        prompt,
        profile_name,
        resume_task_id,
        detach,
        json_output,
        jsonl_output,
        timeout_seconds,
        interval_ms,
        continue_on_background,
        fail_on_background,
        artifact_dir,
        print_effective_config,
        submission_options,
    )?;
    if exit_code == 0 {
        Ok(())
    } else {
        std::process::exit(i32::from(exit_code));
    }
}

#[allow(clippy::too_many_arguments)]
fn run_code_capability_command(
    base_url: &str,
    key: &str,
    capability: &str,
    args: serde_json::Value,
    detach: bool,
    json_output: bool,
    jsonl_output: bool,
    timeout_seconds: Option<u64>,
    interval_ms: u64,
    submission_options: task::TaskSubmissionOptions,
) -> Result<()> {
    let exit_code = commands::run_code_capability(
        base_url,
        key,
        capability,
        args,
        commands::CodeCapabilityOptions {
            detach,
            json_output,
            jsonl_output,
            timeout_seconds: timeout_seconds.or(Some(900)),
            interval_ms,
            submission_options,
        },
    )?;
    if exit_code == 0 {
        Ok(())
    } else {
        std::process::exit(i32::from(exit_code));
    }
}

#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
