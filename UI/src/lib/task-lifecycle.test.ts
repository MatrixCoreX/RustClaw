import test from "node:test";
import assert from "node:assert/strict";

import {
  buildTaskKindLabel,
  buildResumeLifecycleMachineTokens,
  buildTaskLifecycleView,
  buildTaskPollingView,
  buildTaskStatusSummary,
  canCancelTaskControl,
  canPauseTaskControl,
  canResumeTaskControl,
  shouldTrackTaskLive,
} from "./task-lifecycle.ts";

test("builds a pollable running lifecycle view", () => {
  const view = buildTaskLifecycleView(
    {
      state: "running",
      can_poll: true,
      can_cancel: true,
      last_heartbeat_ts: 1781796641,
      lease_owner: "worker-a",
      claim_attempt: 2,
      resume_directive: "run_next_planner_round",
    },
    "running",
    "en",
  );

  assert.equal(view.stateLabel, "Running");
  assert.equal(view.tone, "running");
  assert.match(view.detail, /refresh/i);
  assert.equal(view.recommendedAction.actionKind, "running");
  assert.equal(view.recommendedAction.label, "Keep monitoring");
  assert.ok(view.meta.some((item) => item === "Pollable: Yes"));
  assert.ok(view.meta.some((item) => item === "Cancelable: Yes"));
  assert.ok(view.meta.some((item) => item.startsWith("Last heartbeat:")));
  assert.ok(view.meta.some((item) => item === "Worker: worker-a"));
  assert.ok(view.meta.some((item) => item === "Claim attempts: 2"));
  assert.ok(view.meta.some((item) => item === "Resume directive: run_next_planner_round"));
});

test("surfaces waiting checkpoint details without raw json", () => {
  const view = buildTaskLifecycleView(
    {
      state: "waiting",
      can_poll: true,
      can_cancel: true,
      resume_reason: "provider_blocker_wait_background",
      message_key: "clawd.task.provider_waiting",
      next_check_after: 1781800300,
      resume_due: false,
      resume_wait_seconds: 120,
      checkpoint_id: "ckpt-1",
      pending_job_ref: "job-1",
      last_successful_evidence_ref: "step_3:evidence:1",
      evidence_ref_count: 2,
    },
    "running",
    "zh",
  );

  assert.equal(view.stateLabel, "等待中");
  assert.equal(view.tone, "attention");
  assert.equal(view.detail, "模型服务暂时不可用，系统已保存进度并会稍后继续。");
  assert.equal(view.recommendedAction.label, "保持等待");
  assert.ok(view.meta.some((item) => item === "恢复等待: 120s"));
  assert.ok(view.meta.some((item) => item === "检查点: ckpt-1"));
  assert.ok(view.meta.some((item) => item === "后台任务: job-1"));
  assert.ok(view.meta.some((item) => item === "最近证据: step_3:evidence:1"));
  assert.ok(view.meta.some((item) => item === "证据数量: 2"));
});

test("surfaces due resume window without exposing checkpoint json", () => {
  const view = buildTaskLifecycleView(
    {
      state: "background",
      can_poll: true,
      can_cancel: true,
      resume_due: true,
      resume_wait_seconds: 0,
      checkpoint_id: "ckpt-ready",
    },
    "running",
    "en",
  );

  assert.equal(view.stateLabel, "Background");
  assert.equal(view.detail, "The resume window is due and the system can continue.");
  assert.equal(view.recommendedAction.label, "Ready to resume");
  assert.ok(view.meta.some((item) => item === "Resume wait: 0s"));
  assert.ok(view.meta.some((item) => item === "Checkpoint: ckpt-ready"));
});

test("uses next action fields without exposing them as primary meta", () => {
  const view = buildTaskLifecycleView(
    {
      state: "background",
      can_poll: true,
      can_cancel: true,
      last_heartbeat_ts: 1781796641,
      next_check_after: 1781800300,
      waiting_reason_code: "provider_backoff",
      next_action_kind: "poll_async_job",
      next_action_ref: "job-9",
      resume_wait_seconds: 45,
      checkpoint_id: "ckpt-9",
    },
    "running",
    "en",
  );

  assert.equal(view.meta[0], "Resume wait: 45s");
  assert.ok(view.meta.every((item) => !item.includes("provider_backoff")));
  assert.ok(view.meta.every((item) => !item.includes("poll_async_job")));
  assert.ok(view.meta.every((item) => !item.includes("Next action ref")));
  assert.ok(view.meta.some((item) => item === "Checkpoint: ckpt-9"));
  assert.ok(view.meta.some((item) => item === "Pollable: Yes"));
  assert.ok(view.meta.some((item) => item === "Cancelable: Yes"));
  assert.equal(view.recommendedAction.actionKind, "poll_async_job");
  assert.equal(view.recommendedAction.label, "Waiting for background result");
});

test("explains resource waiting without exposing machine reason tokens", () => {
  const view = buildTaskLifecycleView(
    {
      state: "waiting",
      can_poll: true,
      can_cancel: true,
      resume_reason: "resource_admission_wait",
      message_key: "clawd.task.resource_waiting",
      checkpoint_id: "ckpt-resource",
    },
    "running",
    "en",
  );

  assert.match(view.detail, /waiting for enough runtime resources/i);
  assert.doesNotMatch(view.detail, /resource_admission_wait/);
  assert.ok(view.meta.every((item) => !item.includes("resource_admission_wait")));
});

test("builds resume lifecycle machine tokens for UI resume surface", () => {
  const tokens = buildResumeLifecycleMachineTokens({
    state: "background",
    checkpoint_id: "ckpt-ready",
    resume_due: true,
    resume_wait_seconds: 0,
    resume_owner: "worker-a",
    resume_entrypoint: "next_planner_round",
    resume_directive: "run_next_planner_round",
    resume_reason: "agent_loop_soft_budget",
    next_action_kind: "resume_checkpoint",
    last_successful_evidence_ref: "step_3:evidence:1",
    evidence_ref_count: 2,
    budget: {
      round: 2,
      llm_calls: 5,
      tool_calls: 7,
    },
  });

  assert.deepEqual(tokens, [
    "checkpoint_id=ckpt-ready",
    "resume_due=true",
    "resume_wait_seconds=0",
    "resume_owner=worker-a",
    "resume_entrypoint=next_planner_round",
    "resume_directive=run_next_planner_round",
    "resume_reason=agent_loop_soft_budget",
    "next_action_kind=resume_checkpoint",
    "last_successful_evidence_ref=step_3:evidence:1",
    "evidence_ref_count=2",
    "budget.round=2",
    "budget.llm_calls=5",
    "budget.tool_calls=7",
  ]);
});

test("falls back to database status when lifecycle is absent", () => {
  const view = buildTaskLifecycleView(null, "canceled", "en");

  assert.equal(view.stateLabel, "Cancelled");
  assert.equal(view.tone, "failed");
  assert.equal(view.detail, "The task will not continue.");
  assert.equal(view.recommendedAction.label, "Stopped");
});

test("renders timeout as a clear stopped state", () => {
  const view = buildTaskLifecycleView({ terminal_reason: "worker_task_timeout" }, "timeout", "en");

  assert.equal(view.stateLabel, "Timed out");
  assert.equal(view.tone, "failed");
  assert.equal(view.recommendedAction.actionKind, "timeout");
  assert.equal(view.recommendedAction.label, "Review reason");
});

test("summarizes task states for dashboard cards", () => {
  const summary = buildTaskStatusSummary(
    [
      { status: "queued" },
      { status: "running", lifecycle: { state: "background" } },
      { status: "running", lifecycle: { state: "waiting" } },
      { status: "running", lifecycle: { state: "needs_user" } },
      { status: "failed" },
      { status: "running", lifecycle: { state: "canceled" } },
    ],
    "en",
  );

  assert.deepEqual(
    summary.map((item) => [item.kind, item.count]),
    [
      ["active", 2],
      ["waiting", 1],
      ["needs_user", 1],
      ["failed", 2],
    ],
  );
});

test("projects task kind machine tokens to user-facing labels", () => {
  assert.equal(buildTaskKindLabel("ask", "zh"), "智能任务");
  assert.equal(buildTaskKindLabel("run_skill", "en"), "Direct skill");
  assert.equal(buildTaskKindLabel("unexpected_kind", "en"), "Task");
});

test("builds async polling hints from machine lifecycle fields", () => {
  const view = buildTaskPollingView(
    {
      state: "background",
      can_poll: true,
      can_cancel: true,
      pending_job_ref: "job-123",
      poll_ref: "poll-123",
      next_poll_after: 1_800_000_000,
      cancel_ref: "cancel-123",
    },
    "en",
  );

  assert.ok(view);
  assert.equal(
    view.detail,
    "This task can wait in the background and continue polling through machine fields.",
  );
  assert.ok(view.meta.includes("Background job: job-123"));
  assert.ok(view.meta.includes("Poll ref: poll-123"));
  assert.ok(view.meta.includes("Pollable: Yes"));
  assert.ok(view.meta.includes("Cancelable: Yes"));
  assert.ok(view.meta.includes("Cancel ref: cancel-123"));
});

test("keeps a quiet background process visibly running across refreshes", () => {
  const lifecycle = {
    state: "background",
    can_poll: true,
    can_cancel: true,
    poll_ref: "local_process:quiet-job",
    next_check_after: 1_800_000_005,
    async_job_runtime_deadline_at: 1_800_000_120,
    async_job_retention_deadline_at: 1_800_086_400,
    process_observation: {
      process_alive: true,
      process_identity_state: "alive_verified",
      started_at: 1_800_000_000,
      updated_at: 1_800_000_035,
      stdout_total_bytes: 0,
      stderr_total_bytes: 0,
    },
  };

  const status = buildTaskLifecycleView(lifecycle, "running", "en");
  const polling = buildTaskPollingView(lifecycle, "en");

  assert.match(status.detail, /still running/i);
  assert.ok(status.meta.includes("Background process: Running"));
  assert.ok(status.meta.includes("Elapsed: 35s"));
  assert.ok(status.meta.includes("Output progress: stdout 0 B / stderr 0 B"));
  assert.ok(polling?.detail.includes("same job ID"));
  assert.ok(polling?.meta.some((item) => item.startsWith("Runtime deadline:")));
  assert.ok(polling?.meta.some((item) => item.startsWith("Status retained until:")));
});

test("task control helpers derive actions from machine lifecycle fields", () => {
  const checkpoint = {
    state: "background",
    can_poll: true,
    can_cancel: true,
    resume_due: true,
    checkpoint_id: "ckpt-ready",
    resume_directive: "run_next_planner_round",
  };

  assert.equal(canPauseTaskControl(checkpoint, "running"), true);
  assert.equal(canResumeTaskControl(checkpoint, "running"), true);
  assert.equal(canCancelTaskControl(checkpoint, "running"), true);

  assert.equal(
    canPauseTaskControl({ state: "running", can_cancel: true }, "running"),
    false,
  );
  assert.equal(
    canResumeTaskControl({ state: "background", can_poll: false, checkpoint_id: "ckpt-held" }, "running"),
    false,
  );
  assert.equal(
    canCancelTaskControl({ state: "background", can_cancel: false }, "running"),
    false,
  );
  assert.equal(
    canCancelTaskControl({ state: "succeeded", can_cancel: true }, "succeeded"),
    false,
  );
});

test("live tracking stops for user input but continues for background work", () => {
  assert.equal(
    shouldTrackTaskLive("running", "needs_confirmation", { state: "needs_user", can_poll: false }),
    false,
  );
  assert.equal(
    shouldTrackTaskLive("running", "background", { state: "background", can_poll: true }),
    true,
  );
  assert.equal(shouldTrackTaskLive("succeeded", "completed", { state: "succeeded" }), false);
  assert.equal(
    shouldTrackTaskLive("canceled", "waiting", { state: "cancel_requested" }),
    true,
  );
});

test("a due retry still explains its current storage blocker", () => {
  const view = buildTaskLifecycleView({ state: "waiting", resume_due: true, resume_reason: "resource_admission_wait", resource_wait: { schema_version: 1, reason_code: "storage_pressure", volumes: [{ role: "system", state: "critical", available_bytes: 1024 ** 3, critical_reserve_bytes: 2 * 1024 ** 3, shortfall_bytes: 1024 ** 3 + 1 }] } }, "running", "en");
  assert.match(view.detail, /System disk/);
  assert.match(view.detail, /more than/);
  assert.doesNotMatch(view.detail, /resume window is due/);
});

test("resource guidance is scoped to an active sustained wait and distinguishes logical bytes", () => {
  const wait = {state:"waiting",resume_reason:"resource_admission_wait",
    resource_budget:{schema_version:1,sustained_wait:true,large_history:true,
      logical_bytes_lower_bound:134217728,next_retry_seconds:600}};
  const active=buildTaskLifecycleView(wait,"running","zh");
  assert.match(active.detail,/10 分钟/);
  assert.match(active.meta.join(" "),/128 MiB（压缩前）/);
  assert.doesNotMatch(buildTaskLifecycleView({...wait,resume_due:true},"running","zh").detail,/复查间隔/);
  assert.doesNotMatch(buildTaskLifecycleView({...wait,state:"succeeded"},"succeeded","zh").detail,/复查间隔/);
  assert.match(buildTaskLifecycleView(wait,"running","en").detail,/10 min/);
});
