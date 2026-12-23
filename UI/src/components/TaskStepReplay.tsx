import { useEffect, useRef, useState } from "react";
import { readTaskSteps, type StepReplayFetch } from "../lib/task-step-replay";
import type { TaskQueryResponse } from "../types/api";
import type { TaskLifecycleLang } from "../lib/task-lifecycle";

type Replay = Awaited<ReturnType<typeof readTaskSteps>>;
export function TaskStepReplay({ task, lang, fetcher }: {
  task: TaskQueryResponse; lang: TaskLifecycleLang; fetcher?: StepReplayFetch;
}) {
  const t = (zh: string, en: string) => lang === "zh" ? zh : en;
  const [result, setResult] = useState<Replay | "loading" | "error" | null>(null);
  const request = useRef<AbortController | null>(null);
  useEffect(() => () => request.current?.abort(), []);
  const journal = (task.result_json as { task_journal?: {
    summary?: { step_count?: number }; trace?: { step_results?: unknown[] };
  }} | null)?.task_journal;
  const summary = journal?.summary?.step_count;
  const visible = journal?.trace?.step_results;
  const showCount = Array.isArray(visible) && typeof summary === "number" && summary > visible.length;
  async function load() {
    if (!fetcher || request.current) return;
    const controller = new AbortController();
    request.current = controller;
    setResult("loading");
    const timer = setTimeout(() => controller.abort(), 20000);
    try {
      const replay = await readTaskSteps(fetcher, task.task_id, controller.signal);
      setResult(replay);
    } catch {
      setResult("error");
    } finally {
      clearTimeout(timer);
      request.current = null;
    }
  }
  return <section className="mt-3 text-xs leading-relaxed">
    <p>{t("任务过程较长，这里仅显示部分记录。", "Only part of this task history is shown.")}
      {showCount && t(`摘要统计 ${summary} 步，保留了 ${visible.length} 条步骤详情。`, `The summary counts ${summary} steps and retains ${visible.length} details.`)}</p>
    {fetcher && <button type="button" disabled={result === "loading"} onClick={() => void load()} className="theme-secondary-btn mt-2 px-3 py-2 text-xs">
      {result === "loading" ? t("正在读取…", "Loading…") : t("查看归档步骤", "View archived steps")}
    </button>}
    <div role="status">
      {result === "error" && t("暂时无法读取记录，请稍后重试。", "History unavailable. Try again later.")}
      {result && typeof result === "object" && <>
        <p>{t(`查到 ${result.steps.length} 个不同步骤。同一步以最后一次记录为准。`, `Found ${result.steps.length} distinct steps. Each shows its latest state.`)}</p>
        {result.partial && <p>{t("部分历史事件缺失或超过显示上限。", "Some events are unavailable or exceed the display limit.")}</p>}
      </>}
    </div>
    {result && typeof result === "object" && <ol className="max-h-64 list-decimal overflow-auto pl-5">
      {result.steps.map((step, i) => <li key={i} className="break-words">
        {step.name || t("工具操作", "Tool action")} · {step.status === "ok" ? t("完成", "Done") : step.status === "error" ? t("失败", "Failed") : t("其他状态", "Other state")}
        {step.occurrences > 1 && t(`（${step.occurrences} 条记录）`, ` (${step.occurrences} events)`)}
      </li>)}
    </ol>}
  </section>;
}
