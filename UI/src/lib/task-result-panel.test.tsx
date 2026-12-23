import assert from "node:assert/strict";
import test from "node:test";

import { renderToStaticMarkup } from "react-dom/server";

import {
  TaskResultPanel,
  type TaskResultPanelProps,
} from "../components/TaskResultPanel.tsx";

function props(): TaskResultPanelProps {
  return {
    lang: "zh",
    t: (zh) => zh,
    tSlash: (value) => value.split(" / ")[0] ?? value,
    taskId: "task-plan-card",
    taskLoading: false,
    taskError: null,
    taskResult: {
      task_id: "task-plan-card",
      status: "running",
      result_json: null,
      error_text: null,
      task_plan: {
        schema_version: 1,
        source: "task_plan",
        status: "ok",
        data_only: true,
        render_owner: "ui_cli_channel_projection",
        task_id: "task-plan-card",
        plan_revision: 2,
        updated_at_ms: 1234,
        steps: [
          { step_id: "inspect", title: "检查当前状态", status: "completed" },
          { step_id: "implement", title: "实施修复", status: "in_progress" },
          { step_id: "verify", title: "验证结果", status: "pending" },
        ],
        checkpoint: {
          kind: "task_plan",
          ref: "task_plan:task-plan-card:2",
          plan_revision: 2,
        },
      },
    },
    taskLlmDebug: null,
    taskLlmDebugLoading: false,
    taskLlmDebugError: null,
    resumeDrafts: {},
    resumeSubmittingTaskId: null,
    taskControlSubmittingId: null,
    taskControlMessage: null,
    taskControlError: null,
    onTaskIdChange: () => {},
    onQueryTask: () => {},
    onQueryTaskLlmDebug: () => {},
    onResumeDraftChange: () => {},
    onSubmitResume: () => {},
    onDecideTaskApproval: () => {},
    onControlTask: () => {},
    onControlSubagent: () => {},
    onViewTask: () => {},
    onControlTaskGoal: () => {},
  };
}

test("renders task control feedback beside the selected task report", () => {
  const base = props();
  base.taskControlMessage = "任务已取消";
  let markup = renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(markup, /任务已取消/);

  base.taskControlMessage = null;
  base.taskControlError = "task_not_active";
  markup = renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(markup, /任务操作失败/);
  assert.match(markup, /task_not_active/);
});

test("renders the task plan as a clear step card with raw JSON collapsed", () => {
  const markup = renderToStaticMarkup(<TaskResultPanel {...props()} />);

  assert.match(markup, /当前执行计划/);
  assert.match(markup, /已完成 1 \/ 3 步/);
  assert.match(markup, /检查当前状态/);
  assert.match(markup, /实施修复/);
  assert.match(markup, /验证结果/);
  assert.match(markup, /已完成/);
  assert.match(markup, /进行中/);
  assert.match(markup, /待处理/);
  assert.match(markup, /技术详情（原始 JSON）/);
  assert.match(markup, /<details/);
  assert.match(markup, />v2</);
});

test("renders bounded LLM trace pagination without renumbering calls", () => {
  const base = props();
  base.taskLlmDebug = {
    task_id: "task-plan-card",
    call_count: 25,
    pagination: {
      limit: 20,
      offset: 20,
      total: 25,
      has_more: false,
    },
    calls: [
      {
        call_index: 21,
        status: "ok",
        request_payload: { messages: [] },
        response: "done",
      },
    ],
  };

  const markup = renderToStaticMarkup(<TaskResultPanel {...base} />);

  assert.match(markup, /LLM #21/);
  assert.match(markup, /显示第 21-21 次，共 25 次/);
  assert.match(markup, /上一页/);
  assert.match(markup, /下一页/);
});

test("renders a completed goal without requiring an approval request", () => {
  const base = props();
  base.taskResult = {
    task_id: "completed-history-task",
    status: "succeeded",
    result_json: null,
    error_text: null,
    goal: {
      schema_version: 1,
      task_id: "completed-history-task",
      goal_id: "task:completed-history-task",
      goal_status: "completed",
      goal_status_source: "journal_final_status",
      current_progress: ["final_status=success"],
    },
  };

  const markup = renderToStaticMarkup(<TaskResultPanel {...base} />);

  assert.match(markup, /目标进度/);
  assert.match(markup, /completed/);
  assert.doesNotMatch(markup, /确认请求/);
});

test("renders a beginner-facing subagent panel with active and done controls", () => {
  const base = props();
  base.taskResult = {
    task_id: "parent-1",
    status: "running",
    result_json: {
      child_task_graph: {
        schema_version: 2,
        parent_task_id: "parent-1",
        status: "active",
        session_open_capacity: 4,
        session_open_count: 2,
        main_agent_counted: false,
        nodes: [
          {
            child_task_id: "child-active",
            role: "explorer",
            required: true,
            readiness: "running",
            thread_state: "open",
            execution_state: "running",
          },
          {
            child_task_id: "child-done",
            role: "verifier",
            required: false,
            readiness: "succeeded",
            thread_state: "done",
            execution_state: "succeeded",
          },
        ],
      },
    },
  };
  const markup = renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(markup, /并行任务/);
  assert.match(markup, /正在处理 1 项，已完成 1 项/);
  assert.match(markup, /停止全部/);
  assert.match(markup, /补充要求/);
  assert.match(markup, /关闭/);
  assert.match(markup, /主任务不计入并行容量/);
});

test("shows a partial trace notice and offers more events within the task", () => {
  const base = props();
  base.taskResult = {
    task_id: "long-history",
    status: "succeeded",
    result_json: {
      task_journal: {
        trace: {
          trace_storage: { truncated: true },
          event_stream: Array.from({ length: 14 }, (_, i) => ({ event_type: `history_${i}` })),
        },
      },
    },
    error_text: null,
  };
  const html = renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(html, /仅显示部分记录/);
  assert.match(html, /显示更多事件/);
  assert.doesNotMatch(renderToStaticMarkup(<TaskResultPanel {...props()} />), /仅显示部分记录/);
});

test("failed child has separate recovery and measured cost while the parent is active", () => {
  const base = props();
  base.taskResult = {
    task_id: "main", status: "running", result_json: {
      child_task_graph: {parent_task_id: "main", nodes: [{
        child_task_id: "child-a", role: "reviewer", thread_state: "done", execution_state: "failed",
        runtime: {child_task_result: {status:"failed", budget_consumed: {model_turns: 3, tool_calls: 4, tokens: 700}, evidence_refs: ["step:1"]}},
      }]},
    },
  };
  const view = () => renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(view(), /单独重试/);
  assert.match(view(), /700/);
  assert.match(view(), /失败 1 项/);
  base.taskResult.status = "failed";
  assert.doesNotMatch(view(), /单独重试/);
});

test("compacted report discloses step counts and defers authenticated replay", () => {
  const base = props();
  base.scheduleApiFetch = async () => { throw new Error("unexpected request"); };
  base.taskResult = {task_id:"x", status:"succeeded", error_text:null, result_json:{
    task_journal:{summary:{step_count:33},trace:{trace_storage:{truncated:true},step_results:[{},{}]}}
  }};
  const html = renderToStaticMarkup(<TaskResultPanel {...base} />);
  assert.match(html, /摘要统计 33 步，保留了 2 条步骤详情/);
  assert.match(html, /查看归档步骤/);
});

test("replay groups repeated steps, exposes gaps and rejects a different task", async () => {
  const { readTaskSteps } = await import("./task-step-replay.ts");
  const frame = (task_id: string, seq: number, status: string) =>
    "data: "+JSON.stringify({schema_version:1,task_id,seq,event_kind:"tool_step",payload:{step_id:"one",status}})+"\n\n";
  const signal = new AbortController().signal;
  const replay = await readTaskSteps(async (url) => {
    assert.match(url,/cursor=0&follow=false/);
    return new Response(frame("abc",1,"error")+frame("abc",3,"ok"));
  }, "abc", signal);
  assert.equal(replay.steps.length,1);
  assert.equal(replay.steps[0].occurrences,2);
  assert.equal(replay.steps[0].status,"ok");
  assert.equal(replay.partial,true);
  await assert.rejects(readTaskSteps(async () => new Response(frame("other",1,"ok")), "abc", signal));
});
