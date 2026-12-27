import { resourceWaitDetail, type ResourceWaitDiagnostics } from "./resource-wait";

export type TaskLifecycleLang = "zh" | "en";

export interface TaskLifecycleProjection {
  schema_version?: number;
  state?: string;
  db_status?: string;
  source?: string;
  can_poll?: boolean;
  can_cancel?: boolean;
  can_pause?: boolean;
  last_heartbeat_ts?: number;
  next_check_after?: number;
  resume_due?: boolean;
  resume_wait_seconds?: number;
  resume_reason?: string;
  message_key?: string;
  resume_directive?: string;
  waiting_reason_code?: string;
  resource_wait?: ResourceWaitDiagnostics | null;
  resource_budget?: {
    schema_version?: number;
    sustained_wait?: boolean;
    extended_backoff?: boolean;
    logical_bytes_lower_bound?: number;
    large_history?: boolean;
    next_retry_seconds?: number;
  } | null;
  checkpoint_id?: string;
  pending_job_ref?: string;
  poll_ref?: string;
  cancel_ref?: string;
  next_action_kind?: string;
  next_action_ref?: string | number | boolean;
  next_poll_after?: number;
  lease_owner?: string;
  lease_expires_at?: number;
  claim_attempt?: number;
  claimed_at?: number;
  attempt_id?: number;
  resume_owner?: string;
  resume_entrypoint?: string;
  last_safe_step_id?: string;
  last_successful_evidence_ref?: string;
  evidence_ref_count?: number;
  state_source?: string;
  terminal_reason?: string;
  async_job_runtime_deadline_at?: number;
  async_job_retention_deadline_at?: number;
  process_observation?: {
    process_alive?: boolean | null;
    process_identity_state?: string;
    started_at?: number;
    updated_at?: number;
    runtime_deadline_at?: number | null;
    retention_deadline_at?: number;
    stdout_cursor?: number;
    stdout_total_bytes?: number;
    stderr_cursor?: number;
    stderr_total_bytes?: number;
  };
  parent_task_id?: string;
  child_task_id?: string;
  role?: string;
  required?: boolean;
  permission_profile?: string;
  budget?: Record<string, string | number | boolean | null | undefined>;
  operation_progress?: {
    schema_version?: number;
    phase_key?: string;
    completed_units?: number;
    total_units?: number | null;
    progress_digest?: string;
    heartbeat_at?: number | null;
    next_poll_after?: number | null;
    can_pause?: boolean;
    can_cancel?: boolean;
    progress_kind?: "measured" | "poll_status" | "alive_only" | string;
    detail_ref?: string | null;
  };
}

export interface TaskLifecycleView {
  stateLabel: string;
  detail: string;
  recommendedAction: TaskRecommendedActionView;
  tone: "ok" | "running" | "attention" | "failed";
  meta: string[];
}

export interface TaskRecommendedActionView {
  actionKind: string;
  label: string;
  detail: string;
}

export interface TaskPollingView {
  detail: string;
  meta: string[];
}

export type TaskStatusSummaryKind = "active" | "waiting" | "needs_user" | "failed";

export interface TaskStatusSummaryInput {
  status: string;
  lifecycle?: TaskLifecycleProjection | null;
}

export interface TaskStatusSummaryItem {
  kind: TaskStatusSummaryKind;
  label: string;
  count: number;
  tone: TaskLifecycleView["tone"];
}

const STATE_LABELS: Record<string, { zh: string; en: string; tone: TaskLifecycleView["tone"] }> = {
  queued: { zh: "排队中", en: "Queued", tone: "running" },
  running: { zh: "执行中", en: "Running", tone: "running" },
  waiting: { zh: "等待中", en: "Waiting", tone: "attention" },
  background: { zh: "后台运行", en: "Background", tone: "running" },
  pause_requested: { zh: "正在安全暂停", en: "Pausing safely", tone: "attention" },
  cancel_requested: { zh: "正在停止", en: "Stopping", tone: "attention" },
  needs_user: { zh: "等待确认", en: "Needs input", tone: "attention" },
  succeeded: { zh: "已完成", en: "Completed", tone: "ok" },
  failed: { zh: "失败", en: "Failed", tone: "failed" },
  timeout: { zh: "超时", en: "Timed out", tone: "failed" },
  cancelled: { zh: "已取消", en: "Cancelled", tone: "failed" },
  canceled: { zh: "已取消", en: "Cancelled", tone: "failed" },
};

function t(lang: TaskLifecycleLang, zh: string, en: string): string {
  return lang === "zh" ? zh : en;
}

export function buildTaskKindLabel(kind: string | null | undefined, lang: TaskLifecycleLang): string {
  const token = (kind || "").trim().toLowerCase();
  if (token === "ask") return t(lang, "智能任务", "Assistant task");
  if (token === "run_skill") return t(lang, "指定技能", "Direct skill");
  if (token === "run_tool") return t(lang, "工具任务", "Tool task");
  if (token === "system") return t(lang, "系统任务", "System task");
  return t(lang, "任务", "Task");
}

function stateToken(lifecycle: TaskLifecycleProjection | null | undefined, dbStatus: string): string {
  return (lifecycle?.state || dbStatus || "running").trim().toLowerCase();
}

function boolLabel(lang: TaskLifecycleLang, value: boolean | undefined): string {
  if (value === true) return t(lang, "是", "Yes");
  if (value === false) return t(lang, "否", "No");
  return "--";
}

function timestampLabel(lang: TaskLifecycleLang, ts: number | undefined): string | null {
  if (!Number.isFinite(ts) || !ts || ts <= 0) return null;
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) return null;
  return date.toLocaleString(lang === "zh" ? "zh-CN" : "en-US", {
    hour12: false,
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

function elapsedLabel(lang: TaskLifecycleLang, startedAt: number | undefined, updatedAt: number | undefined): string | null {
  if (!Number.isFinite(startedAt) || !Number.isFinite(updatedAt)) return null;
  const seconds = Math.max(0, Number(updatedAt) - Number(startedAt));
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  const remainingSeconds = Math.floor(seconds % 60);
  if (hours > 0) return t(lang, `${hours}小时${minutes}分`, `${hours}h ${minutes}m`);
  if (minutes > 0) return t(lang, `${minutes}分${remainingSeconds}秒`, `${minutes}m ${remainingSeconds}s`);
  return `${remainingSeconds}s`;
}

export function buildResumeLifecycleMachineTokens(
  lifecycle: TaskLifecycleProjection | null | undefined,
): string[] {
  if (!lifecycle) return [];
  const tokens: string[] = [];
  pushMachineToken(tokens, "checkpoint_id", lifecycle.checkpoint_id);
  pushMachineToken(tokens, "resume_due", lifecycle.resume_due);
  pushMachineToken(tokens, "resume_wait_seconds", lifecycle.resume_wait_seconds);
  pushMachineToken(tokens, "resume_owner", lifecycle.resume_owner);
  pushMachineToken(tokens, "resume_entrypoint", lifecycle.resume_entrypoint);
  pushMachineToken(tokens, "resume_directive", lifecycle.resume_directive);
  pushMachineToken(tokens, "resume_reason", lifecycle.resume_reason);
  pushMachineToken(tokens, "next_action_kind", lifecycle.next_action_kind);
  pushMachineToken(tokens, "last_successful_evidence_ref", lifecycle.last_successful_evidence_ref);
  pushMachineToken(tokens, "evidence_ref_count", lifecycle.evidence_ref_count);
  for (const key of ["round", "step", "llm_calls", "tool_calls", "elapsed_ms", "llm_elapsed_ms", "tool_elapsed_ms"]) {
    pushMachineToken(tokens, `budget.${key}`, lifecycle.budget?.[key]);
  }
  return tokens;
}

function pushMachineToken(tokens: string[], key: string, value: string | number | boolean | null | undefined): void {
  if (value === null || value === undefined) return;
  const token = String(value).trim();
  if (!token) return;
  tokens.push(`${key}=${token}`);
}

export function buildTaskLifecycleView(
  lifecycle: TaskLifecycleProjection | null | undefined,
  dbStatus: string,
  lang: TaskLifecycleLang,
): TaskLifecycleView {
  const state = stateToken(lifecycle, dbStatus);
  const stateCopy = STATE_LABELS[state] ?? {
    zh: state || dbStatus || "--",
    en: state || dbStatus || "--",
    tone: "attention" as const,
  };
  const nextCheck = timestampLabel(lang, lifecycle?.next_check_after);
  const nextPoll = timestampLabel(lang, lifecycle?.next_poll_after);
  const heartbeat = timestampLabel(lang, lifecycle?.last_heartbeat_ts);
  const runtimeDeadline = timestampLabel(lang, lifecycle?.async_job_runtime_deadline_at);
  const retentionDeadline = timestampLabel(lang, lifecycle?.async_job_retention_deadline_at);
  const processObservation = lifecycle?.process_observation;
  const elapsed = elapsedLabel(lang, processObservation?.started_at, processObservation?.updated_at);
  const meta: string[] = [];
  if (Number.isFinite(lifecycle?.resume_wait_seconds)) {
    meta.push(`${t(lang, "恢复等待", "Resume wait")}: ${Math.max(0, Number(lifecycle?.resume_wait_seconds))}s`);
  }
  if (lifecycle?.checkpoint_id) meta.push(`${t(lang, "检查点", "Checkpoint")}: ${lifecycle.checkpoint_id}`);
  if (lifecycle?.pending_job_ref) meta.push(`${t(lang, "后台任务", "Background job")}: ${lifecycle.pending_job_ref}`);
  if (nextPoll) meta.push(`${t(lang, "下次轮询", "Next poll")}: ${nextPoll}`);
  meta.push(
    `${t(lang, "可查询", "Pollable")}: ${boolLabel(lang, lifecycle?.can_poll)}`,
    `${t(lang, "可取消", "Cancelable")}: ${boolLabel(lang, lifecycle?.can_cancel)}`,
  );
  if (heartbeat) meta.push(`${t(lang, "最近心跳", "Last heartbeat")}: ${heartbeat}`);
  if (processObservation?.process_alive === true) {
    meta.push(t(lang, "后台进程: 正在运行", "Background process: Running"));
  } else if (processObservation?.process_alive === false) {
    meta.push(t(lang, "后台进程: 已停止", "Background process: Stopped"));
  }
  if (elapsed) meta.push(`${t(lang, "已运行", "Elapsed")}: ${elapsed}`);
  if (runtimeDeadline) meta.push(`${t(lang, "运行期限", "Runtime deadline")}: ${runtimeDeadline}`);
  if (retentionDeadline) meta.push(`${t(lang, "状态保留至", "Status retained until")}: ${retentionDeadline}`);
  if (Number.isFinite(processObservation?.stdout_total_bytes) || Number.isFinite(processObservation?.stderr_total_bytes)) {
    meta.push(
      `${t(lang, "输出进度", "Output progress")}: stdout ${Number(processObservation?.stdout_total_bytes ?? 0)} B / stderr ${Number(processObservation?.stderr_total_bytes ?? 0)} B`,
    );
  }
  if (lifecycle?.lease_owner) meta.push(`${t(lang, "执行者", "Worker")}: ${lifecycle.lease_owner}`);
  if (Number.isFinite(lifecycle?.claim_attempt)) meta.push(`${t(lang, "尝试次数", "Claim attempts")}: ${Number(lifecycle?.claim_attempt)}`);
  if (nextCheck) meta.push(`${t(lang, "下次检查", "Next check")}: ${nextCheck}`);
  if (lifecycle?.state_source) meta.push(`${t(lang, "状态来源", "State source")}: ${lifecycle.state_source}`);
  if (lifecycle?.poll_ref) meta.push(`${t(lang, "轮询引用", "Poll ref")}: ${lifecycle.poll_ref}`);
  if (lifecycle?.cancel_ref) meta.push(`${t(lang, "取消引用", "Cancel ref")}: ${lifecycle.cancel_ref}`);
  if (lifecycle?.resume_owner) meta.push(`${t(lang, "恢复执行者", "Resume owner")}: ${lifecycle.resume_owner}`);
  if (lifecycle?.resume_entrypoint) meta.push(`${t(lang, "恢复入口", "Resume entrypoint")}: ${lifecycle.resume_entrypoint}`);
  if (lifecycle?.resume_directive) meta.push(`${t(lang, "恢复指令", "Resume directive")}: ${lifecycle.resume_directive}`);
  if (lifecycle?.last_safe_step_id) meta.push(`${t(lang, "安全步骤", "Safe step")}: ${lifecycle.last_safe_step_id}`);
  if (lifecycle?.last_successful_evidence_ref) meta.push(`${t(lang, "最近证据", "Last evidence")}: ${lifecycle.last_successful_evidence_ref}`);
  if (Number.isFinite(lifecycle?.evidence_ref_count)) meta.push(`${t(lang, "证据数量", "Evidence refs")}: ${Number(lifecycle?.evidence_ref_count)}`);
  if (lifecycle?.terminal_reason) meta.push(`${t(lang, "结束原因", "Terminal reason")}: ${lifecycle.terminal_reason}`);

  let detail = t(lang, "任务状态来自当前任务记录。", "Status comes from the current task record.");
  if (state === "waiting" || state === "background") {
    const resourceDetail = resourceWaitDetail(lifecycle?.resource_wait, lang);
    if (resourceDetail) {
      detail = resourceDetail;
    } else if (processObservation?.process_alive === true) {
      detail = t(
        lang,
        "后台任务仍在运行。刷新页面不会中断它，系统会继续检查进度。",
        "The background task is still running. Refreshing will not interrupt it, and progress checks will continue.",
      );
    } else if (lifecycle?.resume_due === true) {
      detail = t(lang, "恢复窗口已到，系统可以继续处理。", "The resume window is due and the system can continue.");
    } else if (
      lifecycle?.message_key === "clawd.task.resource_waiting"
      || lifecycle?.resume_reason === "resource_admission_wait"
    ) {
      detail = t(
        lang,
        "系统正在等待足够的运行资源，资源可用后会从检查点继续。",
        "The system is waiting for enough runtime resources and will continue from its checkpoint when capacity is available.",
      );
    } else if (
      lifecycle?.message_key === "clawd.task.provider_waiting"
      || lifecycle?.resume_reason === "provider_blocker_wait_background"
    ) {
      detail = t(
        lang,
        "模型服务暂时不可用，系统已保存进度并会稍后继续。",
        "The model service is temporarily unavailable. Progress is saved and the system will continue later.",
      );
    } else if (lifecycle?.message_key === "clawd.task.task_budget_slice_exhausted") {
      detail = t(
        lang,
        "本阶段已保存进度，系统会从检查点继续后续步骤。",
        "Progress for this stage is saved, and the system will continue the remaining steps from its checkpoint.",
      );
    } else if (lifecycle?.message_key === "clawd.task.pause_requested") {
      detail = t(lang, "任务已暂停并保存当前进度。", "The task is paused with its current progress saved.");
    } else {
      detail = t(lang, "任务已进入可恢复状态。", "The task is in a resumable state.");
    }
  } else if (state === "queued" || state === "running") {
    detail = t(lang, "可以稍后刷新或取消。", "You can refresh later or cancel it.");
  } else if (state === "succeeded") {
    detail = t(lang, "任务已经完成。", "The task has completed.");
  } else if (state === "failed" || state === "cancelled" || state === "canceled") {
    detail = t(lang, "任务不会继续执行。", "The task will not continue.");
  }

  const budget = lifecycle?.resource_budget;
  if ((state === "waiting" || state === "background") && lifecycle?.resume_reason === "resource_admission_wait"
      && budget?.schema_version === 1 && budget.sustained_wait === true) {
    const interval = budget.next_retry_seconds;
    const bytes = budget.logical_bytes_lower_bound;
    if (budget.large_history === true && typeof bytes === "number" && Number.isSafeInteger(bytes) && bytes > 0) {
      meta.push(t(lang, "历史内容至少 ", "History contains at least ") + Math.floor(bytes / 1048576) + t(lang, " MiB（压缩前）", " MiB before compression"));
    }
    if (typeof interval === "number" && Number.isSafeInteger(interval) && interval > 0 && !lifecycle.resume_due) {
      const duration = interval % 60 === 0
        ? (interval / 60) + t(lang," 分钟"," min") : interval + t(lang," 秒"," s");
      detail += t(lang, " 本次复查间隔为 ", " This check interval is ") + duration
        + t(lang, "，无需重复提交。", ". You do not need to resubmit.");
    }
  }

  return {
    stateLabel: lang === "zh" ? stateCopy.zh : stateCopy.en,
    detail,
    recommendedAction: buildRecommendedAction(lifecycle, state, lang),
    tone: stateCopy.tone,
    meta,
  };
}

function buildRecommendedAction(
  lifecycle: TaskLifecycleProjection | null | undefined,
  state: string,
  lang: TaskLifecycleLang,
): TaskRecommendedActionView {
  const actionKind = lifecycle?.next_action_kind?.trim() || state || "unknown";
  if (state === "needs_user") {
    return {
      actionKind,
      label: t(lang, "需要确认", "Input needed"),
      detail: t(lang, "补充确认内容后，任务才能继续。", "Add the requested input before this task can continue."),
    };
  }
  if (state === "waiting" || state === "background") {
    if (lifecycle?.resume_due === true) {
      return {
        actionKind,
        label: t(lang, "可以继续", "Ready to resume"),
        detail: t(lang, "恢复窗口已到，可以刷新或恢复任务。", "The resume window is due; refresh or resume the task."),
      };
    }
    if (actionKind === "poll_async_job" || actionKind === "poll_later") {
      return {
        actionKind,
        label: t(lang, "等待后台结果", "Waiting for background result"),
        detail: t(lang, "系统会按轮询时间继续检查结果。", "The system can keep checking on the polling schedule."),
      };
    }
    return {
      actionKind,
      label: t(lang, "保持等待", "Keep waiting"),
      detail: t(lang, "任务已保存进度，可以稍后继续。", "Progress is saved and the task can continue later."),
    };
  }
  if (state === "queued" || state === "running") {
    return {
      actionKind,
      label: t(lang, "继续观察", "Keep monitoring"),
      detail: t(lang, "任务正在排队或执行，可以刷新查看进度。", "The task is queued or running; refresh to check progress."),
    };
  }
  if (state === "succeeded") {
    return {
      actionKind,
      label: t(lang, "查看结果", "Review result"),
      detail: t(lang, "任务已完成，可以打开报告查看输出。", "The task is complete; open the report to review output."),
    };
  }
  if (state === "failed" || state === "timeout") {
    return {
      actionKind,
      label: t(lang, "查看原因", "Review reason"),
      detail: t(lang, "查看报告中的结束原因和可恢复信息。", "Review the report for terminal reason and recovery fields."),
    };
  }
  if (state === "cancelled" || state === "canceled") {
    return {
      actionKind,
      label: t(lang, "已停止", "Stopped"),
      detail: t(lang, "任务已取消，不会继续执行。", "The task was cancelled and will not continue."),
    };
  }
  return {
    actionKind,
    label: t(lang, "查看状态", "Review status"),
    detail: t(lang, "刷新或打开报告查看当前任务状态。", "Refresh or open the report to inspect the current task state."),
  };
}

export function buildTaskPollingView(
  lifecycle: TaskLifecycleProjection | null | undefined,
  lang: TaskLifecycleLang,
): TaskPollingView | null {
  if (!lifecycle) return null;
  const nextPoll = timestampLabel(lang, lifecycle.next_poll_after);
  const nextCheck = timestampLabel(lang, lifecycle.next_check_after);
  const runtimeDeadline = timestampLabel(lang, lifecycle.async_job_runtime_deadline_at);
  const retentionDeadline = timestampLabel(lang, lifecycle.async_job_retention_deadline_at);
  const visible = Boolean(
    lifecycle.can_poll ||
      lifecycle.pending_job_ref ||
      lifecycle.poll_ref ||
      lifecycle.cancel_ref ||
      lifecycle.next_poll_after ||
      lifecycle.next_check_after,
  );
  if (!visible) return null;

  const meta: string[] = [];
  if (lifecycle.pending_job_ref) {
    meta.push(`${t(lang, "后台任务", "Background job")}: ${lifecycle.pending_job_ref}`);
  }
  if (lifecycle.poll_ref) {
    meta.push(`${t(lang, "轮询引用", "Poll ref")}: ${lifecycle.poll_ref}`);
  }
  if (nextPoll) {
    meta.push(`${t(lang, "下次轮询", "Next poll")}: ${nextPoll}`);
  }
  if (nextCheck) {
    meta.push(`${t(lang, "下次检查", "Next check")}: ${nextCheck}`);
  }
  if (runtimeDeadline) {
    meta.push(`${t(lang, "运行期限", "Runtime deadline")}: ${runtimeDeadline}`);
  }
  if (retentionDeadline) {
    meta.push(`${t(lang, "状态保留至", "Status retained until")}: ${retentionDeadline}`);
  }
  meta.push(`${t(lang, "可查询", "Pollable")}: ${boolLabel(lang, lifecycle.can_poll)}`);
  meta.push(`${t(lang, "可取消", "Cancelable")}: ${boolLabel(lang, lifecycle.can_cancel)}`);
  if (lifecycle.cancel_ref) {
    meta.push(`${t(lang, "取消引用", "Cancel ref")}: ${lifecycle.cancel_ref}`);
  }

  return {
    detail:
      lifecycle.process_observation?.process_alive === true
        ? t(lang, "后台任务仍在运行，系统会使用同一个任务编号继续检查。", "The background task is still running and will be checked using the same job ID.")
        : lifecycle.resume_due === true
        ? t(lang, "轮询窗口已到，可以继续检查后台结果。", "The polling window is due; the background result can be checked.")
        : t(lang, "这个任务可以在后台等待，并通过机器字段继续轮询。", "This task can wait in the background and continue polling through machine fields."),
    meta,
  };
}

export function buildTaskStatusSummary(
  tasks: TaskStatusSummaryInput[],
  lang: TaskLifecycleLang,
): TaskStatusSummaryItem[] {
  const counts: Record<TaskStatusSummaryKind, number> = {
    active: 0,
    waiting: 0,
    needs_user: 0,
    failed: 0,
  };
  for (const task of tasks) {
    const state = stateToken(task.lifecycle, task.status);
    if (state === "needs_user") {
      counts.needs_user += 1;
    } else if (state === "waiting") {
      counts.waiting += 1;
    } else if (state === "failed" || state === "cancelled" || state === "canceled" || state === "timeout") {
      counts.failed += 1;
    } else if (state === "queued" || state === "running" || state === "background") {
      counts.active += 1;
    }
  }
  return [
    {
      kind: "active",
      label: t(lang, "运行中", "Active"),
      count: counts.active,
      tone: "running",
    },
    {
      kind: "waiting",
      label: t(lang, "可恢复", "Resumable"),
      count: counts.waiting,
      tone: "attention",
    },
    {
      kind: "needs_user",
      label: t(lang, "待确认", "Needs input"),
      count: counts.needs_user,
      tone: "attention",
    },
    {
      kind: "failed",
      label: t(lang, "已停止", "Stopped"),
      count: counts.failed,
      tone: "failed",
    },
  ];
}

export function canCancelTaskControl(
  lifecycle: TaskLifecycleProjection | null | undefined,
  dbStatus: string,
): boolean {
  const state = stateToken(lifecycle, dbStatus);
  if (["succeeded", "failed", "cancelled", "canceled", "timeout"].includes(state)) return false;
  if (lifecycle?.can_cancel === false) return false;
  if (lifecycle?.can_cancel === true) return true;
  return ["queued", "running", "waiting", "background", "needs_user"].includes(state);
}

export function canPauseTaskControl(
  lifecycle: TaskLifecycleProjection | null | undefined,
  dbStatus: string,
): boolean {
  const state = stateToken(lifecycle, dbStatus);
  if (!(state === "waiting" || state === "background")) return false;
  if (lifecycle?.can_cancel === false) return false;
  return Boolean(lifecycle?.checkpoint_id || lifecycle?.resume_directive);
}

export function canResumeTaskControl(
  lifecycle: TaskLifecycleProjection | null | undefined,
  dbStatus: string,
): boolean {
  const state = stateToken(lifecycle, dbStatus);
  if (!(state === "waiting" || state === "background")) return false;
  if (lifecycle?.can_poll === false) return false;
  return lifecycle?.resume_due === true || Boolean(lifecycle?.resume_directive || lifecycle?.checkpoint_id);
}

export function shouldTrackTaskLive(
  dbStatus: string,
  executionState: string | null | undefined,
  lifecycle: TaskLifecycleProjection | null | undefined,
): boolean {
  const status = dbStatus.trim();
  const projectedState = stateToken(lifecycle, status);
  if (status === "canceled" && projectedState === "cancel_requested") return true;
  if (["succeeded", "failed", "cancelled", "canceled", "timeout"].includes(status)) return false;
  if (projectedState === "needs_user") return false;
  if (["needs_confirmation", "blocked"].includes(executionState?.trim() ?? "")) return false;
  return true;
}
