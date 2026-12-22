import type { TaskApprovalDecision, TaskEventEnvelope, TaskQueryResponse } from "../types/api";
import { productCopy } from "./product-identity";
import type { TaskLifecycleLang } from "./task-lifecycle";
import { taskStatusSource } from "./task-status-facts";

export interface TaskOutcomeView {
  title: string;
  tone: "ok" | "running" | "attention" | "failed";
  nextStep: string;
  finalShape?: string;
  missingEvidence: string[];
  failureLabel?: string;
  doneConditions: string[];
  constraints: string[];
  verification: string[];
  currentProgress: string[];
  remainingWork: string[];
}

export interface TaskGoalView {
  title: string;
  tone: "ok" | "running" | "attention" | "failed";
  status: string;
  statusSource?: string;
  objective?: string;
  meta: string[];
  doneConditions: string[];
  constraints: string[];
  verificationCommands: string[];
  currentProgress: string[];
  remainingWork: string[];
}

export interface TaskPermissionView {
  tone: "ok" | "attention" | "failed";
  title: string;
  meta: string[];
  steps: TaskPermissionStepView[];
}

export interface TaskPermissionStepView {
  title: string;
  meta: string[];
  sandbox: string[];
  workspace: string[];
  registryPolicy: string[];
}

export interface TaskArtifactRefView {
  key: string;
  summary: string;
  raw: unknown;
}

export interface TaskReplaySummaryView {
  meta: string[];
  coverage: string[];
}

export interface TaskApprovalRequestView {
  requestId: string;
  status: string;
  targets: string[];
  actionCount: number;
  expiresAt: number;
  reversible: boolean;
  effect: string;
  reasonCode: string;
  allowedDecisions: TaskApprovalDecision[];
  previews: Array<{
    actionRef: string;
    fields: Array<{ name: string; value: string | number | boolean | null; digest?: string }>;
  }>;
  scopeGrant: {
    available: boolean;
    scopeKind?: string;
    maxTtlSeconds?: number;
    entries: Array<{
      capability: string;
      action: string;
      resourceKind: string;
      resources: string[];
    }>;
  };
}

export interface TaskTraceEventView {
  eventType: string;
  title: string;
  detail: string;
  tone: "ok" | "running" | "attention" | "failed";
  meta: string[];
}

export type TaskPlanStepStatus = "pending" | "in_progress" | "completed" | "cancelled";

export interface TaskPlanStepView {
  stepId: string;
  title: string;
  status: TaskPlanStepStatus;
}

export interface TaskPlanView {
  planRevision: number;
  updatedAtMs?: number;
  checkpointRef?: string;
  steps: TaskPlanStepView[];
  completedCount: number;
  raw: Record<string, unknown>;
}

export interface SubagentNodeView {
  childTaskId: string;
  role: string;
  required: boolean;
  threadState: string;
  executionState: string;
  readiness: string;
  queueReason?: string;
  waitingReason?: string;
  permissionProfile?: string;
  closedAt?: string;
  retryEligible?: boolean;
  resultStatus?: string;
  usage?: { turns: number; calls: number; tokens: number; evidence: number };
  raw: Record<string, unknown>;
}

export interface SubagentPanelView {
  parentTaskId: string;
  status: string;
  sessionOpenCapacity?: number;
  sessionOpenCount?: number;
  mainAgentCounted: boolean;
  active: SubagentNodeView[];
  done: SubagentNodeView[];
  raw: Record<string, unknown>;
}

export function extractTaskText(result: TaskQueryResponse): string {
  if (result.result_json && typeof result.result_json === "object") {
    const maybeText = (result.result_json as { text?: unknown }).text;
    if (typeof maybeText === "string" && maybeText.trim()) {
      return maybeText;
    }
  }
  if (result.error_text) {
    return result.error_text;
  }
  return JSON.stringify(result.result_json ?? null, null, 2);
}

function asRecord(value: unknown): Record<string, unknown> | null {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function getPathValue(root: unknown, path: string[]): unknown {
  let current: unknown = root;
  for (const key of path) {
    const record = asRecord(current);
    if (!record) return undefined;
    current = record[key];
  }
  return current;
}

function stringAt(root: unknown, path: string[]): string | undefined {
  const value = getPathValue(root, path);
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function stringArrayAt(root: unknown, path: string[]): string[] {
  const value = getPathValue(root, path);
  if (!Array.isArray(value)) return [];
  return value.filter((item): item is string => typeof item === "string" && item.trim().length > 0);
}

function boolAt(root: unknown, path: string[]): boolean | undefined {
  const value = getPathValue(root, path);
  return typeof value === "boolean" ? value : undefined;
}

export function buildTaskApprovalRequest(result: TaskQueryResponse): TaskApprovalRequestView | null {
  const request = asRecord(getPathValue(result.result_json, ["resume_context", "approval_request"]));
  if (!request || request.schema_version !== 1 || request.task_id !== result.task_id) return null;
  const requestId = primitiveKeyValue(request.request_id);
  const status = primitiveKeyValue(request.status);
  const expiresAt = typeof request.expires_at === "number" ? request.expires_at : 0;
  if (!requestId || !status || expiresAt <= 0) return null;
  const targets = Array.isArray(request.targets)
    ? request.targets.filter((value): value is string => typeof value === "string" && value.trim().length > 0)
    : [];
  const allowedDecisions: TaskApprovalDecision[] = Array.isArray(request.allowed_decisions)
    ? request.allowed_decisions.filter(
        (value): value is TaskApprovalDecision =>
          value === "approve_once" || value === "always_for_scope" || value === "deny",
      )
    : ["approve_once", "deny"];
  const rawScope = asRecord(request.scope_grant);
  const previews = Array.isArray(request.previews)
    ? request.previews.flatMap((value) => {
        const preview = asRecord(value);
        const actionRef = primitiveKeyValue(preview?.action_ref);
        const rawFields = asRecord(preview?.fields);
        const digests = asRecord(preview?.value_digests);
        if (!actionRef || !rawFields) return [];
        const fields = Object.entries(rawFields).flatMap(([name, fieldValue]) => {
          if (!isApprovalPreviewValue(fieldValue)) return [];
          const digest = primitiveKeyValue(digests?.[name]);
          return [{ name, value: fieldValue, ...(digest ? { digest } : {}) }];
        });
        return fields.length > 0 ? [{ actionRef, fields }] : [];
      })
    : [];
  const entries = Array.isArray(rawScope?.entries)
    ? rawScope.entries.flatMap((value) => {
        const entry = asRecord(value);
        const capability = primitiveKeyValue(entry?.capability);
        const action = primitiveKeyValue(entry?.action);
        const resourceKind = primitiveKeyValue(entry?.resource_kind);
        const resources = Array.isArray(entry?.resources)
          ? entry.resources.filter(
              (resource): resource is string =>
                typeof resource === "string" && resource.trim().length > 0,
            )
          : [];
        return capability && action && resourceKind
          ? [{ capability, action, resourceKind, resources }]
          : [];
      })
    : [];
  return {
    requestId,
    status,
    targets,
    actionCount: typeof request.action_count === "number" ? request.action_count : targets.length,
    expiresAt,
    reversible: request.reversible === true,
    effect: primitiveKeyValue(request.effect) ?? "unknown",
    reasonCode: primitiveKeyValue(request.reason_code) ?? "unknown",
    allowedDecisions,
    previews,
    scopeGrant: {
      available:
        rawScope?.available === true &&
        allowedDecisions.includes("always_for_scope") &&
        entries.length > 0,
      scopeKind: primitiveKeyValue(rawScope?.scope_kind) ?? undefined,
      maxTtlSeconds:
        typeof rawScope?.max_ttl_seconds === "number"
          ? rawScope.max_ttl_seconds
          : undefined,
      entries,
    },
  };
}

function isApprovalPreviewValue(value: unknown): value is string | number | boolean | null {
  return value === null || typeof value === "string" || typeof value === "number" || typeof value === "boolean";
}

function primitiveKeyValue(value: unknown): string | null {
  if ((typeof value === "string" && value.trim()) || typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  return null;
}

function objectMeta(root: unknown, keys: string[]): string[] {
  const record = asRecord(root);
  if (!record) return [];
  return keys.flatMap((key) => {
    const value = primitiveKeyValue(record[key]);
    return value ? [`${key}=${value}`] : [];
  });
}

function valueMetaList(value: unknown): string[] {
  if (Array.isArray(value)) {
    return value.flatMap((item) => valueMetaList(item));
  }
  const primitive = primitiveKeyValue(value);
  if (primitive) return [primitive];
  const record = asRecord(value);
  if (!record) return [];
  return Object.keys(record)
    .sort()
    .flatMap((key) => {
      const value = primitiveKeyValue(record[key]);
      return value ? [`${key}=${value}`] : [];
    });
}

function findFirstValueByKey(root: unknown, key: string, depth = 0): unknown {
  if (depth > 8) return undefined;
  const record = asRecord(root);
  if (record) {
    if (Object.prototype.hasOwnProperty.call(record, key)) return record[key];
    for (const value of Object.values(record)) {
      const found = findFirstValueByKey(value, key, depth + 1);
      if (found !== undefined) return found;
    }
    return undefined;
  }
  if (Array.isArray(root)) {
    for (const value of root) {
      const found = findFirstValueByKey(value, key, depth + 1);
      if (found !== undefined) return found;
    }
  }
  return undefined;
}

function taskTraceRoot(result: TaskQueryResponse): unknown {
  return getPathValue(result.result_json, ["task_journal", "trace"]);
}

function taskSummaryRoot(result: TaskQueryResponse): unknown {
  return getPathValue(result.result_json, ["task_journal", "summary"]);
}

export function buildTaskGoalView(
  result: TaskQueryResponse,
  lang: TaskLifecycleLang,
): TaskGoalView | null {
  const goal = asRecord(result.goal);
  if (!goal) return null;
  const tLocal = (zh: string, en: string) => productCopy(lang === "zh" ? zh : en);
  const status = stringAt(goal, ["goal_status"]) ?? stringAt(goal, ["state"]) ?? "unknown";
  const objective = stringAt(goal, ["objective"]);
  const statusSource = stringAt(goal, ["goal_status_source"]);
  const tone: TaskGoalView["tone"] =
    status === "completed" || status === "verified"
      ? "ok"
      : status === "blocked" || status === "failed" || status === "cancelled" || status === "canceled"
        ? "failed"
        : status === "waiting_user" || status === "needs_user"
          ? "attention"
          : "running";
  const meta = objectMeta(goal, ["goal_id", "task_id", "schema_version"]);
  if (statusSource) meta.push(`goal_status_source=${statusSource}`);
  return {
    title: tLocal("目标进度", "Goal progress"),
    tone,
    status,
    statusSource,
    objective,
    meta,
    doneConditions: valueMetaList(goal.done_conditions),
    constraints: valueMetaList(goal.constraints),
    verificationCommands: valueMetaList(goal.verification_commands),
    currentProgress: valueMetaList(goal.current_progress),
    remainingWork: valueMetaList(goal.remaining_work),
  };
}

export function taskTraceIsPartial(result: TaskQueryResponse): boolean {
  return boolAt(taskTraceRoot(result), ["trace_storage", "truncated"]) === true;
}

export function taskTraceEvents(result: TaskQueryResponse): Record<string, unknown>[] {
  const value = getPathValue(taskTraceRoot(result), ["event_stream"]);
  const events = Array.isArray(value) ? value.filter(
    (item): item is Record<string, unknown> => Boolean(item) && typeof item === "object" && !Array.isArray(item),
  ) : [];
  const projected = asRecord(result.skill_progress);
  const projectedPayload = asRecord(projected?.payload);
  if (
    projected
    && projected.event_type === "skill_progress"
    && projectedPayload?.schema_version === 1
    && projectedPayload.source === "skill_progress"
    && projectedPayload.data_only === true
    && asRecord(projectedPayload.frame)?.record_type === "skill_progress"
  ) {
    const projectedSeq =
      typeof projected.seq === "number" && Number.isSafeInteger(projected.seq)
        ? projected.seq
        : null;
    const exists = events.some(
      (event) =>
        projectedSeq !== null
        && typeof event.seq === "number"
        && event.seq === projectedSeq,
    );
    if (!exists) events.push(projected);
  }
  return events.sort((left, right) => {
    const leftSeq = typeof left.seq === "number" ? left.seq : Number.MAX_SAFE_INTEGER;
    const rightSeq = typeof right.seq === "number" ? right.seq : Number.MAX_SAFE_INTEGER;
    return leftSeq - rightSeq;
  });
}

export function buildSubagentPanelView(result: TaskQueryResponse): SubagentPanelView | null {
  const candidates: Record<string, unknown>[] = [];
  collectSubagentGraphCandidates(result.result_json, candidates, 0);
  for (const event of taskTraceEvents(result)) {
    collectSubagentGraphCandidates(event.payload, candidates, 0);
  }
  const graph = candidates.at(-1);
  if (!graph) return null;
  const parentTaskId = primitiveKeyValue(graph.parent_task_id) ?? result.task_id;
  const nodes = Array.isArray(graph.nodes)
    ? graph.nodes.flatMap((value): SubagentNodeView[] => {
        const node = asRecord(value);
        if (!node) return [];
        const childTaskId = primitiveKeyValue(node.child_task_id);
        if (!childTaskId) return [];
        const runtime = asRecord(node.runtime);
        const receipt = asRecord(runtime?.child_task_result);
        const cost = asRecord(receipt?.budget_consumed);
        const resultStatus = primitiveKeyValue(receipt?.status) ?? primitiveKeyValue(node.execution_state);
        return [{
          resultStatus,
          retryEligible: parentTaskId === result.task_id && ["queued", "running"].includes(result.status)
            && ["failed","timeout","timed_out","canceled","cancelled"].includes(resultStatus ?? "")
            && node.thread_state !== "closed" && runtime?.can_retry !== false,
          usage: cost ? {
            turns: finiteNumber(cost.model_turns) ?? 0, calls: finiteNumber(cost.tool_calls) ?? 0,
            tokens: finiteNumber(cost.tokens) ?? 0, evidence: Array.isArray(receipt?.evidence_refs) ? receipt.evidence_refs.length : 0,
          } : undefined,
          childTaskId,
          role: primitiveKeyValue(node.role) ?? "worker",
          required: node.required === true,
          threadState: primitiveKeyValue(node.thread_state) ?? "open",
          executionState: primitiveKeyValue(node.execution_state) ?? "queued",
          readiness: primitiveKeyValue(node.readiness) ?? "queued",
          queueReason: primitiveKeyValue(node.queue_reason),
          waitingReason:
            primitiveKeyValue(node.waiting_reason)
            ?? primitiveKeyValue(runtime?.waiting_reason)
            ?? primitiveKeyValue(runtime?.waiting_reason_code),
          permissionProfile: primitiveKeyValue(node.permission_profile),
          closedAt: primitiveKeyValue(node.closed_at),
          raw: node,
        }];
      })
    : [];
  if (nodes.length === 0) return null;
  const terminal = (node: SubagentNodeView) => ["done","closed"].includes(node.threadState)
    || ["succeeded","failed","timeout","timed_out","canceled","cancelled"].includes(node.resultStatus ?? "");
  return {
    parentTaskId,
    status: primitiveKeyValue(graph.status) ?? "active",
    sessionOpenCapacity: finiteNumber(graph.session_open_capacity),
    sessionOpenCount: finiteNumber(graph.session_open_count),
    mainAgentCounted: graph.main_agent_counted === true,
    active: nodes.filter((node) => !terminal(node)),
    done: nodes.filter((node) => terminal(node)),
    raw: graph,
  };
}

function collectSubagentGraphCandidates(
  value: unknown,
  candidates: Record<string, unknown>[],
  depth: number,
): void {
  if (depth > 12 || value == null) return;
  if (Array.isArray(value)) {
    for (const item of value) collectSubagentGraphCandidates(item, candidates, depth + 1);
    return;
  }
  const record = asRecord(value);
  if (!record) return;
  if (
    Array.isArray(record.nodes)
    && record.nodes.some((node) => Boolean(asRecord(node)?.child_task_id))
    && (record.parent_task_id != null || record.main_agent_counted === false)
  ) {
    candidates.push(record);
  }
  for (const child of Object.values(record)) {
    collectSubagentGraphCandidates(child, candidates, depth + 1);
  }
}

function finiteNumber(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}

function parseTaskPlanSnapshot(value: unknown): TaskPlanView | null {
  const snapshot = asRecord(value);
  if (
    !snapshot
    || snapshot.schema_version !== 1
    || snapshot.source !== "task_plan"
    || snapshot.data_only !== true
  ) {
    return null;
  }
  const planRevision = snapshot.plan_revision;
  if (
    typeof planRevision !== "number"
    || !Number.isSafeInteger(planRevision)
    || planRevision < 1
    || !Array.isArray(snapshot.steps)
    || snapshot.steps.length === 0
  ) {
    return null;
  }
  const allowedStatuses = new Set<TaskPlanStepStatus>([
    "pending",
    "in_progress",
    "completed",
    "cancelled",
  ]);
  const stepIds = new Set<string>();
  const steps: TaskPlanStepView[] = [];
  for (const value of snapshot.steps) {
    const step = asRecord(value);
    const stepId = typeof step?.step_id === "string" ? step.step_id.trim() : "";
    const title = typeof step?.title === "string" ? step.title.trim() : "";
    const status = typeof step?.status === "string" ? step.status : "";
    if (
      !stepId
      || !title
      || stepIds.has(stepId)
      || !allowedStatuses.has(status as TaskPlanStepStatus)
    ) {
      return null;
    }
    stepIds.add(stepId);
    steps.push({ stepId, title, status: status as TaskPlanStepStatus });
  }
  const checkpoint = asRecord(snapshot.checkpoint);
  const checkpointRef =
    typeof checkpoint?.ref === "string" && checkpoint.ref.trim()
      ? checkpoint.ref.trim()
      : undefined;
  const updatedAtMs =
    typeof snapshot.updated_at_ms === "number" && Number.isSafeInteger(snapshot.updated_at_ms)
      ? snapshot.updated_at_ms
      : undefined;
  return {
    planRevision,
    updatedAtMs,
    checkpointRef,
    steps,
    completedCount: steps.filter((step) => step.status === "completed").length,
    raw: snapshot,
  };
}

export function buildTaskPlanView(result: TaskQueryResponse): TaskPlanView | null {
  const candidates: TaskPlanView[] = [];
  const projected = parseTaskPlanSnapshot(result.task_plan);
  if (projected) candidates.push(projected);
  for (const event of taskTraceEvents(result)) {
    const eventType =
      typeof event.event_type === "string" && event.event_type.trim()
        ? event.event_type.trim()
        : typeof event.event_kind === "string"
          ? event.event_kind.trim()
          : "";
    if (eventType !== "task_plan_updated") continue;
    const live = parseTaskPlanSnapshot(traceEventPayload(event));
    if (live) candidates.push(live);
  }
  return candidates.reduce<TaskPlanView | null>(
    (latest, candidate) =>
      !latest || candidate.planRevision >= latest.planRevision ? candidate : latest,
    null,
  );
}

export function appendLiveTaskEvent(
  current: TaskQueryResponse | null,
  taskId: string,
  event: TaskEventEnvelope,
): TaskQueryResponse {
  const result: TaskQueryResponse =
    current?.task_id === taskId
      ? current
      : {
          task_id: taskId,
          status: "running",
          result_json: null,
          error_text: null,
        };
  const resultJson = asRecord(result.result_json) ?? {};
  const taskJournal = asRecord(resultJson.task_journal) ?? {};
  const trace = asRecord(taskJournal.trace) ?? {};
  const existing = Array.isArray(trace.event_stream)
    ? trace.event_stream.filter(
        (item): item is Record<string, unknown> =>
          Boolean(item) && typeof item === "object" && !Array.isArray(item),
      )
    : [];
  const normalized: Record<string, unknown> = {
    ...event,
    event_type:
      typeof event.event_type === "string" && event.event_type.trim()
        ? event.event_type
        : event.event_kind,
  };
  const duplicate =
    typeof event.seq === "number" && existing.some((item) => item.seq === event.seq);
  const eventStream = duplicate ? existing : [...existing, normalized].slice(-1024);
  return {
    ...result,
    result_json: {
      ...resultJson,
      task_journal: {
        ...taskJournal,
        trace: {
          ...trace,
          event_stream: eventStream,
        },
      },
    },
  };
}

function traceEventPayload(event: Record<string, unknown>): Record<string, unknown> | null {
  const payload = event.payload;
  return payload && typeof payload === "object" && !Array.isArray(payload)
    ? (payload as Record<string, unknown>)
    : null;
}

export function traceEventMeta(event: Record<string, unknown>): string[] {
  const payload = traceEventPayload(event);
  const meta: string[] = [];
  const seq = typeof event.seq === "number" || typeof event.seq === "string" ? String(event.seq) : "";
  if (seq) meta.push(`seq=${seq}`);
  const eventType = typeof event.event_type === "string" ? event.event_type.trim() : "";
  if (eventType) meta.push(`type=${eventType}`);
  if (!payload) return meta;
  for (const key of [
    "requested_cursor",
    "oldest_available_seq",
    "newest_available_seq",
    "replay_mode",
    "replay_source",
    "status",
    "state",
    "goal_status",
    "goal_status_source",
    "validation_status",
    "task_id",
    "projection_revision",
    "projection_step_count",
    "projection_observation_count",
    "latest_verification_step_ref",
    "transition_index",
    "transition_ref",
    "evidence_ref",
    "state_from",
    "state_to",
    "error_kind",
    "failure_attribution",
    "owner_layer",
    "stage",
    "phase",
    "decision",
    "reason_code",
    "status_code",
    "error_code",
    "handler_id",
    "handler_kind",
    "blocking",
    "failure_policy",
    "trust_status",
    "content_sha256",
    "duration_ms",
    "attempts",
    "output_truncated",
    "role",
    "team_id",
    "parent_task_id",
    "child_task_id",
    "execution_mode",
    "write_enabled",
    "write_permission",
    "steering_version",
    "resume_trigger",
    "has_user_message",
    "has_new_constraints",
    "external_publish_enabled",
    "failure_isolated",
    "child_run_id",
    "required",
    "max_parallel",
    "conflict_policy",
    "recommended_next_action",
    "objective_present",
    "objective_char_count",
    "context_ref_count",
    "allowed_capability_count",
    "skill",
    "tool_or_skill",
    "step_id",
    "step_ref",
    "action_kind",
    "action_ref",
    "requested_capability",
    "requested_action_ref",
    "resolved_tool_or_skill",
    "resolved_capability",
    "resolution_source",
    "output_evidence_count",
    "artifact_ref_count",
    "prompt_label",
    "llm_call_count",
    "budget_tier",
    "included_ref_count",
    "excluded_ref_count",
    "char_estimate",
    "token_estimate",
    "truncation_reason",
    "safety_reason",
    "compaction_source",
    "record_count",
    "summary_kind",
    "compaction_id",
    "elapsed_ms",
    "provider_attempt_count",
    "provider_retry_count",
    "provider_retryable_error_count",
    "provider_final_error_count",
    "prompt_truncation_count",
    "prompt_bytes_before_max",
    "prompt_bytes_budget_min",
    "prompt_bytes_after_max",
    "prompt_truncated_bytes_total",
    "profile",
    "soft_slice_ms",
    "continuation_index",
    "cumulative_model_turns",
    "cumulative_tool_calls",
    "cumulative_input_tokens",
    "cumulative_output_tokens",
    "cumulative_cost_usd_nanos",
    "cumulative_elapsed_ms",
    "stagnation_tolerance",
    "provider_timeout_class",
    "tool_timeout_class",
    "observed_progress",
    "soft_slice_exhausted",
    "resumable",
    "at_ms",
    "started_at",
    "finished_at",
    "round_no",
    "contract_ref",
    "checkpoint_id",
    "checkpoint_kind",
    "checkpoint_ref",
    "patch_id",
    "mutation_id",
    "compensates_checkpoint_id",
    "compensates_patch_id",
    "compensates_mutation_id",
    "target_path",
    "isolation_root",
    "reversible",
    "reversibility_status",
    "reversibility_reason_code",
    "additions",
    "deletions",
    "changed_hunks",
    "completed_side_effect_count",
    "requires_idempotency_guard",
    "poll_ref",
    "cancel_ref",
    "message_key",
    "async_job_id",
    "pending_async_job_id",
    "job_id",
    "provider_job_id",
    "files_read_count",
    "files_changed_count",
    "commands_run_count",
    "tests_run_count",
    "changed_file_count",
    "command_count",
    "command_index",
    "verification_command_count",
    "verification_command",
    "test_count",
    "diff_summary_count",
    "failure_count",
    "verification_status",
    "verification_failure_kind_count",
    "retry_count",
    "unverified_risk",
    "final_status",
    "final_stop_signal",
    "model_event_index",
    "provider",
    "type",
    "tool_index",
    "tool_call_id",
    "tool_name",
    "arguments_delta_bytes",
    "text_delta_bytes",
    "finish_reason",
  ]) {
    const value = payload[key];
    if ((typeof value === "string" && value.trim()) || typeof value === "number" || typeof value === "boolean") {
      meta.push(`${key}=${String(value)}`);
    }
  }
  const childTraceMergeStatus = stringAt(payload, ["child_run_summary", "trace_merge_status"]);
  if (childTraceMergeStatus) meta.push(`child_trace_merge_status=${childTraceMergeStatus}`);
  const childResultStatus = stringAt(payload, ["child_run_summary", "result_status"]);
  if (childResultStatus) meta.push(`child_result_status=${childResultStatus}`);
  const childRequestState = stringAt(payload, ["child_request", "state"]);
  if (childRequestState) meta.push(`child_request_state=${childRequestState}`);
  const schedulerStatus = stringAt(payload, ["scheduler", "status"]);
  if (schedulerStatus) meta.push(`scheduler_status=${schedulerStatus}`);
  const schedulerReasonCode = stringAt(payload, ["scheduler", "reason_code"]);
  if (schedulerReasonCode) meta.push(`scheduler_reason_code=${schedulerReasonCode}`);
  const limitReasonCode = stringAt(payload, ["limit_hit", "reason_code"]);
  if (limitReasonCode) meta.push(`limit_reason_code=${limitReasonCode}`);
  const limitOwner = stringAt(payload, ["limit_hit", "owner"]);
  if (limitOwner) meta.push(`limit_owner=${limitOwner}`);
  const mergeStrategy = stringAt(payload, ["merge_contract", "strategy"]);
  if (mergeStrategy) meta.push(`merge_strategy=${mergeStrategy}`);
  const mergeStatus = stringAt(payload, ["merge_contract", "child_trace_merge_status"]);
  if (mergeStatus) meta.push(`merge_status=${mergeStatus}`);
  const policyPaths = [
    ["resolved_model_policy"],
    ["child_boundary", "resolved_model_policy"],
    ["observation", "resolved_model_policy"],
  ];
  for (const path of policyPaths) {
    const policy = path.reduce<unknown>((value, key) => {
      if (!value || typeof value !== "object" || Array.isArray(value)) return null;
      return (value as Record<string, unknown>)[key];
    }, payload);
    if (!policy || typeof policy !== "object" || Array.isArray(policy)) continue;
    const record = policy as Record<string, unknown>;
    for (const key of ["model_class", "provider", "model", "reasoning_effort", "reasoning_effort_status", "model_policy_fallback"]) {
      const value = record[key];
      if ((typeof value === "string" && value.trim()) || typeof value === "boolean") {
        meta.push(`${key}=${String(value)}`);
      }
    }
    break;
  }
  return meta;
}

export function buildTaskTraceEventView(event: Record<string, unknown>, lang: TaskLifecycleLang): TaskTraceEventView {
  const payload = traceEventPayload(event);
  const eventType = typeof event.event_type === "string" && event.event_type.trim()
    ? event.event_type.trim()
    : "task_event";
  const tLocal = (zh: string, en: string) => productCopy(lang === "zh" ? zh : en);
  const field = (key: string) => {
    const value = payload?.[key];
    if ((typeof value === "string" && value.trim()) || typeof value === "number" || typeof value === "boolean") {
      return String(value);
    }
    return "";
  };
  const meta = traceEventMeta(event).slice(0, eventType === "agent_hook" ? 18 : 8);
  const status = field("status");
  const failureCount = Number(field("failure_count") || "0");
  const unverifiedRisk = field("unverified_risk");
  const tone: TaskTraceEventView["tone"] =
    field("error_kind") || status === "error" || failureCount > 0
      ? "failed"
      : unverifiedRisk
        ? "attention"
        : eventType === "tool_finished" || eventType === "coding_evidence" || eventType === "coding_checkpoint" || eventType === "coding_task_contract"
          ? "ok"
          : "running";

  if (eventType === "model_turn") {
    const phase = field("type");
    const tool = field("tool_name");
    const detail =
      phase === "started"
        ? tLocal("模型已开始处理本轮请求。", "The model started this turn.")
        : phase === "text_delta"
          ? tLocal("收到新的回复片段。", "A response fragment arrived.")
          : phase === "tool_call_delta"
            ? tool
              ? tLocal(`正在构造 ${tool} 调用。`, `Building the ${tool} call.`)
              : tLocal("正在构造工具调用。", "Building a tool call.")
            : phase === "tool_call"
              ? tool
                ? tLocal(`模型选择了 ${tool}。`, `The model selected ${tool}.`)
                : tLocal("模型选择了一个工具。", "The model selected a tool.")
              : phase === "usage"
                ? tLocal("本轮用量已更新。", "Turn usage was updated.")
                : phase === "finished"
                  ? field("finish_reason") || tLocal("本轮模型处理完成。", "The model turn finished.")
                  : field("code") || tLocal("本轮模型处理被中断。", "The model turn was interrupted.");
    return {
      eventType,
      title: tLocal("模型回合", "Model turn"),
      detail,
      tone: phase === "interrupted" ? "failed" : phase === "finished" ? "ok" : "running",
      meta,
    };
  }

  if (eventType === "task_transition") {
    const from = field("state_from");
    const to = field("state_to");
    return {
      eventType,
      title: tLocal("状态已更新", "State updated"),
      detail: from && to
        ? tLocal(`从 ${from} 进入 ${to}`, `Moved from ${from} to ${to}`)
        : field("reason_code") || tLocal("任务状态发生变化。", "The task state changed."),
      tone,
      meta,
    };
  }

  if (eventType === "checkpoint_created") {
    const checkpointId = field("checkpoint_id");
    return {
      eventType,
      title: tLocal("已保存续跑点", "Checkpoint saved"),
      detail: checkpointId
        ? tLocal(`可以从 ${checkpointId} 继续。`, `Can resume from ${checkpointId}.`)
        : tLocal("任务已经保存可恢复进度。", "The task saved resumable progress."),
      tone: "attention",
      meta,
    };
  }

  if (eventType === "task_goal") {
    const goalStatus = field("goal_status");
    return {
      eventType,
      title: tLocal("目标状态", "Goal state"),
      detail: goalStatus || field("goal_status_source") || eventType,
      tone: goalStatus === "blocked" || goalStatus === "cancelled"
        ? "failed"
        : goalStatus === "completed" || goalStatus === "verified"
          ? "ok"
          : tone,
      meta,
    };
  }

  if (eventType === "context_budget") {
    const tier = field("budget_tier");
    const included = field("included_ref_count") || "0";
    const excluded = field("excluded_ref_count") || "0";
    return {
      eventType,
      title: tLocal("上下文预算", "Context budget"),
      detail: tLocal(
        `预算 ${tier || "--"}，纳入 ${included} 项，排除 ${excluded} 项。`,
        `Budget ${tier || "--"}, ${included} included, ${excluded} excluded.`,
      ),
      tone,
      meta,
    };
  }

  if (eventType === "context_compaction") {
    const count = field("record_count") || "0";
    return {
      eventType,
      title: tLocal("上下文压缩", "Context compaction"),
      detail: tLocal(`压缩记录 ${count} 条。`, `${count} compaction record(s).`),
      tone: "attention",
      meta,
    };
  }

  if (eventType === "budget_decision") {
    const decision = field("decision");
    const limitReason = stringAt(payload, ["limit_hit", "reason_code"]);
    const budgetTone: TaskTraceEventView["tone"] =
      decision === "terminal"
        ? "failed"
        : decision === "checkpoint_requeue" || decision === "waiting" || decision === "needs_user"
          ? "attention"
          : decision === "finish"
            ? "ok"
            : "running";
    return {
      eventType,
      title: tLocal("任务进度", "Task progress"),
      detail:
        decision === "finish"
          ? tLocal("任务已完成。", "The task is complete.")
          : decision === "checkpoint_requeue"
            ? tLocal("已保存进度，系统会安全继续。", "Progress is saved and {product_name} will continue safely.")
            : decision === "waiting"
              ? tLocal("已保存进度，正在等待外部服务。", "Progress is saved while {product_name} waits for an external service.")
              : decision === "needs_user"
                ? tLocal("需要你的确认或补充后才能继续。", "{product_name} needs your confirmation or more information to continue.")
                : decision === "terminal" && limitReason
                  ? tLocal(
                      "已达到管理员设置的安全边界，任务已安全停止。",
                      "The task reached an administrator safety boundary and stopped safely.",
                    )
                  : decision === "terminal"
                    ? tLocal("任务已安全停止，请查看原因。", "The task stopped safely. Check the reason for details.")
                    : tLocal("仍在处理，当前进度正常。", "{product_name} is still working and making normal progress."),
      tone: budgetTone,
      meta,
    };
  }

  if (eventType === "agent_hook") {
    const handler = field("handler_id");
    const stage = field("stage");
    const decision = field("decision");
    const hookTone: TaskTraceEventView["tone"] =
      field("error_code") || decision === "deny"
        ? "failed"
        : decision === "require_confirmation" || decision === "background_wait"
          ? "attention"
          : field("status") === "ok" || decision === "allow"
            ? "ok"
            : tone;
    return {
      eventType,
      title: tLocal("Agent 生命周期 Hook", "Agent lifecycle hook"),
      detail: [handler, stage, decision].filter(Boolean).join(" · ") || eventType,
      tone: hookTone,
      meta,
    };
  }

  if (eventType === "tool_active" || eventType === "tool_started") {
    const tool = field("skill") || field("tool_or_skill") || field("resolved_tool_or_skill") || field("action_ref");
    return {
      eventType,
      title: eventType === "tool_active"
        ? tLocal("工具正在执行", "Tool active")
        : tLocal("工具开始执行", "Tool started"),
      detail: tool
        ? tLocal(`${tool} 正在执行。`, `${tool} is running.`)
        : tLocal("任务正在调用工具。", "The task is calling a tool."),
      tone: "running",
      meta,
    };
  }

  if (eventType === "tool_finished") {
    const tool = field("skill") || field("tool_or_skill") || field("resolved_tool_or_skill");
    return {
      eventType,
      title: tLocal("工具执行结束", "Tool finished"),
      detail: tool
        ? tLocal(`${tool} 已返回结果。`, `${tool} returned a result.`)
        : tLocal("工具已经返回结果。", "The tool returned a result."),
      tone,
      meta,
    };
  }

  if (eventType === "browser_session") {
    const action = field("action");
    const currentUrl = field("current_url");
    const postcondition = field("postcondition_status");
    return {
      eventType,
      title: tLocal("浏览器页面已更新", "Browser page updated"),
      detail: [action, currentUrl].filter(Boolean).join(" · ")
        || tLocal("浏览器已返回新的页面状态。", "The browser returned a new page state."),
      tone: postcondition === "not_observed" ? "attention" : tone,
      meta: [
        ...meta,
        ...(postcondition ? [`postcondition=${postcondition}`] : []),
      ].slice(0, 8),
    };
  }

  if (eventType === "skill_progress") {
    const frame =
      payload?.frame && typeof payload.frame === "object" && !Array.isArray(payload.frame)
        ? payload.frame as Record<string, unknown>
        : null;
    const skill = field("skill_name");
    const detailKey =
      frame && typeof frame.detail_key === "string" ? frame.detail_key.trim() : "";
    const current =
      frame && typeof frame.current === "number" && Number.isSafeInteger(frame.current)
        ? frame.current
        : null;
    const total =
      frame && typeof frame.total === "number" && Number.isSafeInteger(frame.total)
        ? frame.total
        : null;
    const progressParams =
      frame?.params && typeof frame.params === "object" && !Array.isArray(frame.params)
        ? frame.params as Record<string, unknown>
        : null;
    const progressCount = (name: string): number => {
      const value = progressParams?.[name];
      return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : 0;
    };
    const knownDetail =
      detailKey === "media_discovery.background.status"
        ? tLocal(
            `后台采集已运行 ${progressCount("elapsed_minutes")} 分钟，本轮处理 ${progressCount("items")} 项：视频 ${progressCount("videos")} 条、图片 ${progressCount("images")} 张、重复 ${progressCount("duplicates")} 项、失败 ${progressCount("failures")} 项。`,
            `Background collection has run for ${progressCount("elapsed_minutes")} minutes. This batch processed ${progressCount("items")} item(s): ${progressCount("videos")} video(s), ${progressCount("images")} image(s), ${progressCount("duplicates")} duplicate(s), and ${progressCount("failures")} failure(s).`,
          )
        : detailKey === "media_download.precheck.starting"
        ? tLocal("正在检查媒体任务所需条件。", "Checking the media task requirements.")
        : detailKey === "media_download.download.starting"
          ? tLocal("正在下载媒体文件。", "Downloading the media file.")
          : detailKey === "media_download.download.completed"
            ? tLocal("媒体下载完成，正在准备后续处理。", "The media download is complete; preparing the next step.")
            : ["media_download.login.awaiting_user", "media_discovery.login.awaiting_user"].includes(detailKey)
              ? tLocal("登录窗口已打开，请在浏览器中完成登录。", "A login window is open; finish signing in there.")
              : ["media_download.login.completed", "media_discovery.login.completed"].includes(detailKey)
                ? tLocal("登录已完成，任务正在继续。", "Login is complete; the task is continuing.")
                : ["media_download.login.cancelled", "media_discovery.login.cancelled"].includes(detailKey)
                  ? tLocal("登录窗口已关闭。", "The login window was closed.")
                  : ["media_download.login.timeout", "media_discovery.login.timeout"].includes(detailKey)
                    ? tLocal("等待登录已超时。", "Login waiting timed out.")
            : detailKey === "local_asr.extracting_audio"
              ? tLocal("视频已下载，正在提取音频。", "The video is downloaded; extracting its audio.")
              : detailKey === "local_asr.recognizing_speech"
                ? tLocal("音频提取完成，正在转写文字。", "Audio extraction is complete; transcribing speech.")
                : detailKey === "local_asr.completed"
                  ? tLocal("文字转写完成，正在整理结果。", "Transcription is complete; preparing the result.")
        : detailKey === "browser_web.pages.starting"
          ? tLocal("正在打开并读取网页。", "Opening and reading web pages.")
          : detailKey === "browser_web.pages.completed"
            ? tLocal("网页读取已完成。", "Web page reading is complete.")
        : detailKey === "skill_dispatch.queue.waiting"
          ? tLocal("当前任务已进入队列，将按顺序处理。", "This task is queued and will run in order.")
          : detailKey === "skill_dispatch.queue.started"
            ? tLocal("前一个任务已结束，正在开始处理。", "The previous task finished; processing is starting.")
        : detailKey === "kb.operation.starting"
          ? tLocal("正在准备知识库操作。", "Preparing the knowledge-base operation.")
          : detailKey === "package_manager.operation.starting"
            ? tLocal("正在准备软件包操作。", "Preparing the package operation.")
            : tLocal("技能仍在正常处理。", "The skill is still working.");
    const measured =
      current !== null && total !== null
        ? tLocal(
            `进度 ${current}/${total}${total > 0 ? `（${Math.min(100, Math.round((current / total) * 100))}%）` : ""}。`,
            `Progress ${current}/${total}${total > 0 ? ` (${Math.min(100, Math.round((current / total) * 100))}%)` : ""}.`,
          )
        : "";
    return {
      eventType,
      title: skill
        ? tLocal(`${skill} 正在处理`, `${skill} is working`)
        : tLocal("技能正在处理", "Skill in progress"),
      detail: [knownDetail, measured].filter(Boolean).join(" "),
      tone: "running",
      meta: [
        ...meta,
        ...(detailKey ? [`detail_key=${detailKey}`] : []),
      ].slice(0, 8),
    };
  }

  if (eventType === "coding_evidence") {
    const changed = field("changed_file_count") || "0";
    const verificationCommands = field("verification_command_count") || "0";
    const tests = field("test_count") || "0";
    return {
      eventType,
      title: tLocal("代码执行证据", "Coding evidence"),
      detail: tLocal(
        `变更文件 ${changed} 个，验证命令 ${verificationCommands} 条，测试记录 ${tests} 条。`,
        `${changed} changed file(s), ${verificationCommands} verification command(s), ${tests} test record(s).`,
      ),
      tone,
      meta,
    };
  }

  if (eventType === "coding_task_contract") {
    const read = field("files_read_count") || "0";
    const changed = field("files_changed_count") || field("changed_file_count") || "0";
    const commands = field("commands_run_count") || field("command_count") || "0";
    const tests = field("tests_run_count") || field("test_count") || "0";
    return {
      eventType,
      title: tLocal("代码任务契约", "Coding task contract"),
      detail: tLocal(
        `读取文件 ${read} 个，变更文件 ${changed} 个，命令 ${commands} 条，测试 ${tests} 条。`,
        `${read} file(s) read, ${changed} changed file(s), ${commands} command(s), ${tests} test record(s).`,
      ),
      tone,
      meta,
    };
  }

  if (eventType === "coding_checkpoint") {
    const kind = field("checkpoint_kind");
    const command = field("verification_command");
    const changed = field("changed_file_count");
    return {
      eventType,
      title: kind === "verification_command"
        ? tLocal("验证检查点", "Verification checkpoint")
        : tLocal("代码检查点", "Coding checkpoint"),
      detail: command
        ? tLocal(`验证命令：${command}`, `Verification command: ${command}`)
        : changed
          ? tLocal(`记录了 ${changed} 个变更文件。`, `Recorded ${changed} changed file(s).`)
          : tLocal("代码任务进度已记录。", "Coding task progress was recorded."),
      tone,
      meta,
    };
  }

  if (eventType === "auto_review") {
    const findingCount = Array.isArray(payload?.review_findings)
      ? payload.review_findings.length
      : 0;
    const confirmationRequired = payload?.confirmation_required === true;
    return {
      eventType,
      title: tLocal("只读代码审查", "Read-only code review"),
      detail: confirmationRequired
        ? tLocal(`发现 ${findingCount} 项问题，交付前需要确认。`, `${findingCount} finding(s); confirmation is required before delivery.`)
        : tLocal(`审查完成，共 ${findingCount} 项发现。`, `Review completed with ${findingCount} finding(s).`),
      tone: confirmationRequired ? "attention" : "ok",
      meta,
    };
  }

  if (
    eventType === "agent_team_started" ||
    eventType === "agent_team_aggregated" ||
    eventType === "agent_team_conflict_detected"
  ) {
    const teamId = field("team_id");
    const action = field("recommended_next_action") || field("reason_code");
    const title =
      eventType === "agent_team_started"
        ? tLocal("团队任务已启动", "Agent team started")
        : eventType === "agent_team_conflict_detected"
          ? tLocal("团队发现冲突", "Agent team conflict")
          : tLocal("团队结果已聚合", "Agent team aggregated");
    return {
      eventType,
      title,
      detail: action || teamId || eventType,
      tone: eventType === "agent_team_conflict_detected" ? "attention" : tone,
      meta,
    };
  }

  if (eventType === "subagent_started" || eventType === "subagent_finished" || eventType === "subagent_failed") {
    const childRunId = field("child_run_id");
    const role = field("role");
    const title =
      eventType === "subagent_started"
        ? tLocal("子智能体开始", "Subagent started")
        : eventType === "subagent_failed"
          ? tLocal("子智能体失败", "Subagent failed")
          : tLocal("子智能体完成", "Subagent finished");
    return {
      eventType,
      title,
      detail: childRunId || role || eventType,
      tone: eventType === "subagent_failed" ? "failed" : tone,
      meta,
    };
  }

  if (eventType === "subagent_graph") {
    const nodes = Array.isArray(payload?.nodes) ? payload.nodes : [];
    const nodeCount = nodes.length;
    const edgeCount = Array.isArray(payload?.edges) ? payload.edges.length : 0;
    const graphStatus = field("status");
    const activeCount = nodes.filter((node) => {
      if (!node || typeof node !== "object") return false;
      const state = String((node as Record<string, unknown>).thread_state || "");
      return ["submitted", "queued_capacity", "open"].includes(state);
    }).length;
    const doneCount = nodes.filter((node) => {
      if (!node || typeof node !== "object") return false;
      const state = String((node as Record<string, unknown>).thread_state || "");
      return ["done", "closed"].includes(state);
    }).length;
    return {
      eventType,
      title: tLocal("子任务进度", "Subagent progress"),
      detail: tLocal(
        `共 ${nodeCount} 项，进行中 ${activeCount} 项，已完成 ${doneCount} 项；${edgeCount} 条依赖。`,
        `${nodeCount} total, ${activeCount} active, ${doneCount} done; ${edgeCount} dependency edge(s).`,
      ),
      tone: graphStatus.startsWith("parent_") || graphStatus === "canceled" ? "failed" : tone,
      meta,
    };
  }

  if (eventType === "subagent_node") {
    const childTaskId = field("child_task_id");
    const graph = payload?.graph;
    const nodes =
      graph && typeof graph === "object" && Array.isArray((graph as Record<string, unknown>).nodes)
        ? ((graph as Record<string, unknown>).nodes as unknown[])
        : [];
    const matchingNode = nodes.find(
      (node) =>
        node &&
        typeof node === "object" &&
        (node as Record<string, unknown>).child_task_id === childTaskId,
    );
    const readiness =
      matchingNode && typeof matchingNode === "object"
        ? String((matchingNode as Record<string, unknown>).readiness || "")
        : "";
    const threadState =
      matchingNode && typeof matchingNode === "object"
        ? String((matchingNode as Record<string, unknown>).thread_state || "")
        : "";
    const executionState =
      matchingNode && typeof matchingNode === "object"
        ? String((matchingNode as Record<string, unknown>).execution_state || "")
        : "";
    return {
      eventType,
      title: tLocal("子任务节点", "Subagent task node"),
      detail: [childTaskId, threadState, executionState, readiness].filter(Boolean).join(" · ") || eventType,
      tone: ["failed", "canceled", "timeout"].includes(readiness) ? "failed" : tone,
      meta,
    };
  }

  if (eventType === "subagent_steering") {
    const childTaskId = field("child_task_id");
    const version = field("steering_version");
    const trigger = field("resume_trigger");
    return {
      eventType,
      title: tLocal("子任务指令已更新", "Subagent steering updated"),
      detail: [childTaskId, version ? `v${version}` : "", trigger].filter(Boolean).join(" · ") || eventType,
      tone: "attention",
      meta,
    };
  }

  if (eventType === "archive_replay") {
    const oldest = field("oldest_available_seq");
    const newest = field("newest_available_seq");
    return {
      eventType,
      title: tLocal("已恢复历史事件", "Archived events restored"),
      detail:
        oldest && newest
          ? tLocal(`可回放范围 ${oldest} 至 ${newest}。`, `Replay range ${oldest} to ${newest}.`)
          : tLocal(
              "任务历史已从持久归档恢复。",
              "Task history was restored from the durable archive.",
            ),
      tone: "ok",
      meta,
    };
  }

  if (eventType === "cursor_expired") {
    const oldest = field("oldest_available_seq");
    return {
      eventType,
      title: tLocal("事件历史存在缺口", "Event history gap"),
      detail: oldest
        ? tLocal(`当前最早可用事件为 ${oldest}。`, `The oldest available event is ${oldest}.`)
        : tLocal("较早的事件已不可用。", "Earlier events are unavailable."),
      tone: "attention",
      meta,
    };
  }

  return {
    eventType,
    title: tLocal("任务事件", "Task event"),
    detail: field("reason_code") || field("message_key") || eventType,
    tone,
    meta,
  };
}

export function taskArtifactRefs(result: TaskQueryResponse): TaskArtifactRefView[] {
  const refs: TaskArtifactRefView[] = [];
  const seen = new Set<string>();
  collectTaskArtifactRefs(result.result_json, refs, seen, 0);
  return refs;
}

function collectTaskArtifactRefs(
  value: unknown,
  refs: TaskArtifactRefView[],
  seen: Set<string>,
  depth: number,
) {
  if (depth > 8 || refs.length >= 128) return;
  if (Array.isArray(value)) {
    for (const item of value) collectTaskArtifactRefs(item, refs, seen, depth + 1);
    return;
  }
  const record = asRecord(value);
  if (!record) return;
  for (const key of ["artifact_refs", "artifacts"]) {
    const items = record[key];
    if (Array.isArray(items)) {
      for (const item of items) {
        addTaskArtifactRef(item, refs, seen);
        if (refs.length >= 128) return;
      }
    }
  }
  for (const child of Object.values(record)) {
    collectTaskArtifactRefs(child, refs, seen, depth + 1);
  }
}

function addTaskArtifactRef(
  raw: unknown,
  refs: TaskArtifactRefView[],
  seen: Set<string>,
) {
  const key = stableArtifactKey(raw);
  if (!key || seen.has(key)) return;
  seen.add(key);
  refs.push({
    key,
    summary: artifactSummary(raw),
    raw,
  });
}

function stableArtifactKey(raw: unknown): string {
  if (typeof raw === "string") return raw.trim();
  const record = asRecord(raw);
  if (record) {
    for (const key of ["ref", "artifact_ref", "path", "artifact_path", "output_path"]) {
      const value = primitiveKeyValue(record[key]);
      if (value) return `${key}:${value}`;
    }
  }
  try {
    return JSON.stringify(raw);
  } catch {
    return "";
  }
}

function artifactSummary(raw: unknown): string {
  if (typeof raw === "string") return raw.trim();
  const record = asRecord(raw);
  if (!record) return String(raw);
  const meta: string[] = [];
  for (const key of [
    "ref",
    "artifact_ref",
    "path",
    "artifact_path",
    "output_path",
    "kind",
    "role",
    "cleanup_required",
    "isolation_profile",
    "status",
  ]) {
    const value = primitiveKeyValue(record[key]);
    if (value) meta.push(`${key}=${value}`);
  }
  if (meta.length > 0) return meta.join(" · ");
  const fallback = JSON.stringify(raw);
  return fallback.length > 180 ? `${fallback.slice(0, 177)}...` : fallback;
}

export function buildReplaySummary(result: TaskQueryResponse): TaskReplaySummaryView | null {
  const root = result.result_json;
  const replayMode = primitiveKeyValue(findFirstValueByKey(root, "replay_mode"));
  const resultSource = primitiveKeyValue(findFirstValueByKey(root, "result_source"));
  const executionReplay = asRecord(findFirstValueByKey(root, "execution_replay"));
  const coverage = asRecord(findFirstValueByKey(root, "coverage"));
  if (!replayMode && !resultSource && !executionReplay && !coverage) return null;

  const meta: string[] = [];
  if (replayMode) meta.push(`replay_mode=${replayMode}`);
  if (resultSource) meta.push(`result_source=${resultSource}`);
  if (executionReplay) {
    for (const key of [
      "strategy",
      "deterministic",
      "live_provider",
      "live_tool_invocations",
      "provider_call_count",
      "tool_invocation_count",
      "step_count",
    ]) {
      const value = primitiveKeyValue(executionReplay[key]);
      if (value) meta.push(`${key}=${value}`);
    }
  }

  const coverageMeta: string[] = [];
  if (coverage) {
    for (const [key, value] of Object.entries(coverage)) {
      if (Array.isArray(value)) {
        coverageMeta.push(`${key}=${value.map(String).join(",")}`);
      } else {
        const primitive = primitiveKeyValue(value);
        if (primitive) coverageMeta.push(`${key}=${primitive}`);
      }
    }
  }
  return { meta, coverage: coverageMeta };
}

function taskPermissionRoot(result: TaskQueryResponse): unknown {
  return (
    getPathValue(taskSummaryRoot(result), ["verify_result", "permission_decision"]) ??
    getPathValue(taskTraceRoot(result), ["verify_result", "permission_decision"]) ??
    getPathValue(result.result_json, ["permission_decision"])
  );
}

function humanFailureLabel(kind: string | undefined, lang: TaskLifecycleLang): string | undefined {
  if (!kind) return undefined;
  const zh: Record<string, string> = {
    budget_exhausted: "任务用完了本轮尝试次数",
    contract_gap: "任务规则拦截了不合适的动作",
    delivery_error: "结果发送或文件交付没有完成",
    permission_denied: "需要权限或确认后才能继续",
    provider_error: "模型服务暂时不可用",
    schema_error: "模型返回格式不符合要求",
    tool_gap: "当前没有合适的工具完成这一步",
  };
  const en: Record<string, string> = {
    budget_exhausted: "The task used its retry budget",
    contract_gap: "The task rules blocked an unsuitable action",
    delivery_error: "Result delivery did not finish",
    permission_denied: "Permission or confirmation is required",
    provider_error: "The model provider is unavailable",
    schema_error: "The model response did not match the expected format",
    tool_gap: "No suitable tool is available for this step",
  };
  return (lang === "zh" ? zh : en)[kind] ?? kind;
}

export function buildTaskOutcome(result: TaskQueryResponse, lang: TaskLifecycleLang): TaskOutcomeView {
  const summary = taskSummaryRoot(result);
  const trace = taskTraceRoot(result);
  const outcome = getPathValue(summary, ["task_outcome"]);
  const codingSummary = latestCodingSummary(result);
  const outcomeState = stringAt(outcome, ["state"]);
  const outcomeMessage =
    stringAt(outcome, [lang === "zh" ? "message_zh" : "message_en"]) ??
    stringAt(outcome, ["message_zh"]) ??
    stringAt(outcome, ["message_en"]);
  const outcomeNextStep =
    stringAt(outcome, [lang === "zh" ? "next_step_zh" : "next_step_en"]) ??
    stringAt(outcome, ["next_step_zh"]) ??
    stringAt(outcome, ["next_step_en"]);
  const finalStatus = stringAt(summary, ["final_status"]) ?? result.status;
  const failureKind =
    stringAt(summary, ["final_failure_attribution"]) ?? stringAt(trace, ["final_failure_attribution"]);
  const missingEvidence = stringArrayAt(trace, ["evidence_coverage", "missing_evidence"]);
  const finalShape =
    stringAt(trace, ["contract_matrix", "final_answer_shape"]) ??
    stringAt(summary, ["finalizer_summary", "final_answer_shape"]);
  const tLocal = (zh: string, en: string) => productCopy(lang === "zh" ? zh : en);
  const doneConditions = [
    ...valueMetaList(getPathValue(outcome, ["done_conditions"])),
    ...valueMetaList(getPathValue(outcome, ["acceptance"])),
  ];
  const constraints = valueMetaList(getPathValue(outcome, ["constraints"]));
  const verification = [
    ...valueMetaList(getPathValue(outcome, ["verification"])),
    ...codingOutcomeMeta(codingSummary, [
      "verification_status",
      "verification_command_count",
      "verification_failure_kind_count",
      "unverified_risk",
    ]),
  ];
  const currentProgress = [
    ...valueMetaList(getPathValue(outcome, ["current_progress"])),
    ...valueMetaList(getPathValue(outcome, ["progress"])),
    ...codingOutcomeMeta(codingSummary, [
      "current_phase_hint",
      "changed_file_count",
      "command_count",
      "test_count",
      "checkpoint_ref_count",
      "completed_side_effect_count",
    ]),
  ];
  const remainingWork = [
    ...valueMetaList(getPathValue(outcome, ["remaining_work"])),
    ...codingOutcomeMeta(codingSummary, ["next_step"]),
    ...missingEvidence.map((item) => `missing_evidence=${item}`),
  ];

  const facts = taskStatusSource(result);
  const answerVerification = asRecord(facts.answer_verification);
  if (result.status === "running" && facts.execution_status === "succeeded" && answerVerification?.status === "unavailable") {
    const automatic = answerVerification.retryable === true && result.lifecycle?.state !== "needs_user";
    return {
      title: tLocal("执行已完成，等待答案验证", "Execution completed; verification pending"),
      tone: automatic ? "running" : "attention",
      nextStep: automatic
        ? tLocal("已保存进度，将继续验证；不会因此重新执行已完成操作。", "Progress is saved. Verification will continue without replaying completed operations.")
        : tLocal("已保存执行结果，请检查模型配置后继续验证。", "Execution results are saved. Check model configuration before continuing verification."),
      finalShape, missingEvidence, doneConditions, constraints, verification, currentProgress, remainingWork,
    };
  }

  if (result.status === "queued" || result.status === "running") {
    return {
      title: tLocal("正在处理", "In progress"),
      tone: "running",
      nextStep: tLocal(
        "稍后会自动刷新；如果等待较久，可以重新查询这个任务 ID。",
        "This will refresh automatically; query the task ID again if it takes a while.",
      ),
      finalShape,
      missingEvidence,
      doneConditions,
      constraints,
      verification,
      currentProgress,
      remainingWork,
    };
  }

  if (result.status === "succeeded" || finalStatus === "success") {
    return {
      title: outcomeMessage ?? tLocal("已完成", "Completed"),
      tone: outcomeState === "needs_attention" || missingEvidence.length > 0 ? "attention" : "ok",
      nextStep:
        outcomeNextStep ??
        (missingEvidence.length > 0
          ? tLocal(
              "任务已返回结果，但还有证据项没有完全匹配；请查看详情确认。",
              "The task returned a result, but some evidence fields did not fully match; check details.",
            )
          : tLocal("任务已经完成，可以直接查看结果。", "The task completed. You can review the result.")),
      finalShape,
      missingEvidence,
      doneConditions,
      constraints,
      verification,
      currentProgress,
      remainingWork,
    };
  }

  return {
    title: outcomeMessage ?? tLocal("没有完成", "Not completed"),
    tone: "failed",
    nextStep:
      outcomeNextStep ??
      (missingEvidence.length > 0
        ? tLocal(
            `还缺少证据：${missingEvidence.join(", ")}。请补充目标或稍后重试。`,
            `Missing evidence: ${missingEvidence.join(", ")}. Add the target or retry later.`,
          )
        : tLocal(
            "请根据错误提示处理后重试；技术详情已放在下方。",
            "Use the error message to decide the next step, then retry. Technical details are below.",
          )),
    finalShape,
    missingEvidence,
    failureLabel: humanFailureLabel(failureKind, lang),
    doneConditions,
    constraints,
    verification,
    currentProgress,
    remainingWork,
  };
}

function latestCodingSummary(result: TaskQueryResponse): Record<string, unknown> | null {
  const events = taskTraceEvents(result);
  const summary = asRecord(getPathValue(taskSummaryRoot(result), ["coding_workflow"]));
  let latest: Record<string, unknown> | null = summary;
  const summaryRevision = Number(summary?.projection_revision);
  let latestRevision = Number.isFinite(summaryRevision) ? summaryRevision : summary ? 0 : -1;
  let latestSequence = -1;
  for (let index = 0; index < events.length; index += 1) {
    const event = events[index];
    const eventType = typeof event.event_type === "string" ? event.event_type : "";
    if (eventType !== "coding_evidence" && eventType !== "coding_task_contract") continue;
    const payload = traceEventPayload(event);
    if (!payload) continue;
    const revision = Number(payload.projection_revision);
    const sequence = Number(event.seq);
    const comparableRevision = Number.isFinite(revision) ? revision : 0;
    const comparableSequence = Number.isFinite(sequence) ? sequence : index;
    if (
      comparableRevision > latestRevision ||
      (comparableRevision === latestRevision && comparableSequence >= latestSequence)
    ) {
      latest = payload;
      latestRevision = comparableRevision;
      latestSequence = comparableSequence;
    }
  }
  return latest;
}

function codingOutcomeMeta(
  payload: Record<string, unknown> | null,
  keys: string[],
): string[] {
  if (!payload) return [];
  return keys.flatMap((key) => {
    const value = primitiveKeyValue(payload[key]);
    return value ? [`${key}=${value}`] : [];
  });
}

export function buildTaskPermissionView(
  result: TaskQueryResponse,
  lang: TaskLifecycleLang,
): TaskPermissionView | null {
  const permission = taskPermissionRoot(result);
  const permissionRecord = asRecord(permission);
  if (!permissionRecord) return null;
  const tLocal = (zh: string, en: string) => productCopy(lang === "zh" ? zh : en);
  const allowed = boolAt(permission, ["allowed"]);
  const needsConfirmation = boolAt(permission, ["needs_confirmation"]);
  const deniedByPolicy = boolAt(permission, ["denied_by_policy"]);
  const dryRunRequired = boolAt(permission, ["dry_run_required"]);
  const externalProviderBlocked = boolAt(permission, ["external_provider_blocked"]);
  const riskLevel = stringAt(permission, ["risk_level"]);
  const actionEffect = stringAt(permission, ["action_effect"]);
  const ownerLayer = stringAt(permission, ["owner_layer"]);
  const statusCode = stringAt(permission, ["status_code"]);
  const messageKey = stringAt(permission, ["message_key"]);
  const meta = [
    `allowed=${allowed ?? "--"}`,
    `needs_confirmation=${needsConfirmation ?? "--"}`,
    `denied_by_policy=${deniedByPolicy ?? "--"}`,
  ];
  if (dryRunRequired !== undefined) meta.push(`dry_run_required=${dryRunRequired}`);
  if (externalProviderBlocked !== undefined) meta.push(`external_provider_blocked=${externalProviderBlocked}`);
  if (riskLevel) meta.push(`risk=${riskLevel}`);
  if (actionEffect) meta.push(`effect=${actionEffect}`);
  if (ownerLayer) meta.push(`owner=${ownerLayer}`);
  if (statusCode) meta.push(`status=${statusCode}`);
  if (messageKey) meta.push(`message_key=${messageKey}`);
  const tone = deniedByPolicy || externalProviderBlocked ? "failed" : needsConfirmation || dryRunRequired ? "attention" : "ok";
  return {
    tone,
    title: tLocal("权限决策", "Permission decision"),
    meta,
    steps: buildTaskPermissionSteps(permissionRecord, lang),
  };
}

function buildTaskPermissionSteps(
  permission: Record<string, unknown>,
  lang: TaskLifecycleLang,
): TaskPermissionStepView[] {
  const rawSteps = Array.isArray(permission.steps) ? permission.steps : [];
  const stepRecords = rawSteps.filter(
    (item): item is Record<string, unknown> => Boolean(item) && typeof item === "object" && !Array.isArray(item),
  );
  const records = stepRecords.length > 0 ? stepRecords : [permission].filter(hasPermissionDetailFields);
  return records.map((step, index) => buildTaskPermissionStepView(step, index, lang));
}

function hasPermissionDetailFields(value: Record<string, unknown>): boolean {
  return Boolean(asRecord(value.sandbox) || asRecord(value.workspace_scope) || asRecord(value.registry_policy));
}

function buildTaskPermissionStepView(
  step: Record<string, unknown>,
  index: number,
  lang: TaskLifecycleLang,
): TaskPermissionStepView {
  const tLocal = (zh: string, en: string) => productCopy(lang === "zh" ? zh : en);
  const stepId = primitiveKeyValue(step.step_id);
  const skill = primitiveKeyValue(step.skill);
  const action = primitiveKeyValue(step.action);
  const title = stepId
    ? tLocal(`步骤 ${index + 1}: ${stepId}`, `Step ${index + 1}: ${stepId}`)
    : tLocal(`步骤 ${index + 1}`, `Step ${index + 1}`);
  const meta = objectMeta(step, [
    "action_type",
    "executable",
    "decision",
    "risk_level",
    "requires_confirmation",
    "sandbox_profile",
  ]);
  if (skill) meta.push(`skill=${skill}`);
  if (action) meta.push(`action=${action}`);

  const actionEffect = asRecord(step.action_effect);
  if (actionEffect) {
    meta.push(...objectMeta(actionEffect, ["observes", "mutates", "validates"]).map((item) => `effect.${item}`));
  }

  return {
    title,
    meta,
    sandbox: objectMeta(step.sandbox, [
      "profile",
      "source",
      "filesystem_write",
      "network_access",
      "external_publish",
      "credential_access",
    ]),
    workspace: objectMeta(step.workspace_scope, [
      "scope",
      "path_arg_count",
      "cwd_present",
      "untrusted_path_present",
      "external_workspace",
    ]),
    registryPolicy: objectMeta(step.registry_policy, [
      "capability",
      "effect",
      "risk_level",
      "isolation_profile",
      "network_access",
      "filesystem_write",
      "external_publish",
      "credential_access",
      "once_per_task",
      "dedup_scope",
      "idempotent",
    ]),
  };
}
