import { formatWorkflowSteps, parseWorkflowSteps } from "../lib/workflowGraph";
import { useEffect, useState } from "react";
import { Archive, Play, Plus, RefreshCw, Save, Timer } from "lucide-react";

import { newRequestUuid } from "../lib/request-id";
import { buildTaskLifecycleView, type TaskLifecycleProjection } from "../lib/task-lifecycle";

type Translate = (zh: string, en: string) => string;
type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
type Definition = {
  version?: 1 | 2;
  name: string;
  interval_minutes: number | null;
  steps: {
    id: string;
    name: string;
    capability: string;
    args: Record<string, unknown>;
    bindings?: { arg: string; from_step: string; pointer: string }[];
  }[];
};
type SavedWorkflow = { id: string; revision: number; next_run_at: number | null; definition: Definition };
type WorkflowRun = {
  id: string;
  revision: number;
  status: string;
  error_code: string | null;
  can_retry: boolean;
  created_at: number;
  steps: {
    id: string;
    name: string;
    status: string;
    task_id: string | null;
    lifecycle?: TaskLifecycleProjection | null;
  }[];
};

type Props = {
  apiFetch: ApiFetch;
  openTask: (id: string) => unknown;
  t: Translate;
};

function starter(t: Translate, query: string, name: string, interval: string): Definition {
  return {
    name,
    interval_minutes: interval === "" ? null : Number(interval),
    steps: [
      { id: "search", name: t("查找历史视频", "Find previous videos"), capability: "artifact.search", args: { kind: "video", query, limit: 32 } },
      {
        id: "bundle", name: t("打包交付", "Package for download"), capability: "artifact.bundle", args: {},
        bindings: [{ arg: "artifact_refs", from_step: "search", pointer: "/data/output/data/artifact_refs" }],
      },
    ],
  };
}

function workflowNotice(code: string, t: Translate) {
  switch (code) {
    case "workflow_revision_conflict":
      return t("流程已更新，请重新打开后再保存。", "This workflow has changed. Reopen it before saving.");
    case "workflow_already_running":
      return t("这条流程正在运行。", "This workflow is already running.");
    case "workflow_retry_unavailable":
      return t("请先查看失败步骤的任务报告。", "Review the failed step's task report first.");
    case "workflow_capability_unsupported":
    case "workflow_capability_unavailable":
      return t("有步骤使用了当前无法执行的能力，请检查技能是否已安装和启用。", "A step's capability is unavailable. Check that the skill is installed and enabled.");
    case "workflow_definition_invalid":
    case "workflow_step_invalid":
      return t("请检查流程名称、间隔和步骤参数。", "Check the workflow name, interval, and step inputs.");
    case "workflow_step_input_missing":
    case "workflow_step_input_unavailable":
      return t("前一步没有提供所需结果，请打开任务报告查看。", "A previous step did not provide the required result. Open its task report for details.");
    case "workflow_queue_full":
      return t("任务队列已满，稍后可以重试。", "The task queue is full. Try again later.");
    case "workflow_actor_unavailable":
      return t("运行账号的授权已失效，请重新登录后继续。", "The run lost access. Sign in again to continue.");
    case "workflow_step_failed":
      return t("步骤失败，请打开该步骤的任务报告查看原因。", "A step failed. Open its task report for the reason.");
    case "workflow_step_canceled":
      return t("流程中的任务已取消。", "A task in the workflow was canceled.");
    default:
      return t("暂时无法完成操作，请稍后重试。", "This action is unavailable. Please try again.");
  }
}

function statusLabel(status: string, t: Translate) {
  switch (status) {
    case "succeeded": return t("已完成", "Completed");
    case "failed": return t("失败", "Failed");
    case "skipped": return t("已跳过", "Skipped");
    case "canceled": return t("已取消", "Canceled");
    case "queued": return t("排队中", "Queued");
    case "running": return t("运行中", "Running");
    case "waiting": return t("等待处理", "Waiting");
    default: return t("待执行", "Pending");
  }
}

export function AutomationWorkflowsPanel({ apiFetch, openTask, t }: Props) {
  const [items, setItems] = useState<SavedWorkflow[]>([]);
  const [runs, setRuns] = useState<WorkflowRun[]>([]);
  const [active, setActive] = useState<string | null>(null);
  const [name, setName] = useState("");
  const [query, setQuery] = useState("");
  const [interval, setInterval] = useState("");
  const [source, setSource] = useState("");
  const [advanced, setAdvanced] = useState(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const lang = t("zh", "en") === "zh" ? "zh" : "en";
  const current = items.find((item) => item.id === active);
  const hasActiveRun = runs.some((run) => run.status === "running");

  async function request<T>(path: string, init?: RequestInit): Promise<T> {
    const res = await apiFetch(path, init);
    const envelope = await res.json() as { ok: boolean; data: T; error?: string };
    if (!res.ok || !envelope.ok) throw new Error(envelope.error ?? "workflow_store_unavailable");
    return envelope.data;
  }

  useEffect(() => {
    let live = true;
    void request<{ items: SavedWorkflow[] }>("/v1/workflows").then(({ items }) => {
      if (live) setItems(items);
    }).catch((error: Error) => {
      if (live) setNotice(workflowNotice(error.message, t));
    });
    return () => { live = false; };
    // The surrounding task page remounts this panel on identity changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (active === null) return;
    let live = true;
    let timer = 0;
    const refresh = async () => {
      try {
        const response = await request<{ items: WorkflowRun[]; next_run_at: number | null }>(`/v1/workflows/${active}/runs`);
        if (live) {
          setRuns(response.items);
          setItems((items) => items.map((item) => item.id === active
            ? { ...item, next_run_at: response.next_run_at } : item));
        }
      } catch (error) {
        if (live) setNotice(workflowNotice((error as Error).message, t));
      } finally {
        if (live) timer = window.setTimeout(() => { void refresh(); }, hasActiveRun ? 2000 : 10000);
      }
    };
    void refresh();
    return () => { live = false; window.clearTimeout(timer); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, hasActiveRun]);

  function edit(workflow?: SavedWorkflow) {
    setNotice("");
    setActive(workflow?.id ?? null);
    setRuns([]);
    setName(workflow?.definition.name ?? "");
    setInterval(workflow?.definition.interval_minutes?.toString() ?? "");
    if (!workflow) {
      setQuery("");
      setSource("");
      setAdvanced(false);
      return;
    }
    setSource(formatWorkflowSteps(workflow.definition));
    const [search, bundle] = workflow.definition.steps;
    const isStarter = workflow.definition.version !== 2 && workflow.definition.steps.length === 2
      && search.capability === "artifact.search" && bundle.capability === "artifact.bundle"
      && search.id === "search" && bundle.id === "bundle"
      && search.args.kind === "video" && search.args.limit === 32
      && Object.keys(search.args).length === 3
      && !search.bindings?.length && Object.keys(bundle.args).length === 0
      && bundle.bindings?.length === 1
      && bundle.bindings[0].arg === "artifact_refs"
      && bundle.bindings[0].from_step === "search"
      && bundle.bindings[0].pointer === "/data/output/data/artifact_refs";
    setQuery(typeof search?.args.query === "string" ? search.args.query : "");
    setAdvanced(!isStarter);
  }

  async function act(operation: () => Promise<void>) {
    setBusy(true);
    setNotice("");
    try {
      await operation();
    } catch (error) {
      setNotice(workflowNotice((error as Error).message, t));
    } finally {
      setBusy(false);
    }
  }

  function save() {
    void act(async () => {
      const definition = starter(t, query.trim(), name.trim(), interval);
      if (advanced) {
        try {
          const edited = parseWorkflowSteps<Definition["steps"][number]>(source);
          definition.version = edited.version;
          definition.steps = edited.steps;
        } catch {
          throw new Error("workflow_step_invalid");
        }
      }
      const saved = await request<SavedWorkflow>(current ? `/v1/workflows/${current.id}` : "/v1/workflows", {
        method: current ? "PUT" : "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ expected_revision: current?.revision ?? 0, definition }),
      });
      setItems((items) => [saved, ...items.filter((item) => item.id !== saved.id)]);
      edit(saved);
      setNotice(t("流程已保存。", "Workflow saved."));
    });
  }

  function run(url: string) {
    void act(async () => {
      const run = await request<WorkflowRun>(url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ request_id: newRequestUuid() }),
      });
      setRuns((runs) => [run, ...runs.filter((entry) => entry.id !== run.id)]);
    });
  }

  return (
    <div className="grid gap-4 xl:grid-cols-[minmax(12rem,1fr)_minmax(0,2fr)]">
      <aside className="rounded-xl border border-white/10 p-4">
        <button type="button" className="theme-secondary-btn mb-3 px-3 py-2 text-sm" onClick={() => edit()} disabled={busy}>
          <Plus className="h-4 w-4" />{t("新建流程", "New workflow")}
        </button>
        <div className="space-y-2">
          {items.map((item) => <button key={item.id} type="button"
            className={`block w-full rounded-lg px-3 py-2 text-left text-sm ${active === item.id ? "theme-primary-btn" : "hover:bg-white/10"}`}
            disabled={busy} onClick={() => edit(item)}>{item.definition.name}</button>)}
        </div>
      </aside>
      <div className="space-y-4">
        <section className="rounded-xl border border-white/10 p-4 sm:p-5">
          <div className="mb-4 flex items-center gap-2"><Archive className="h-4 w-4" /><h3 className="font-semibold">{t("流程设置", "Workflow settings")}</h3></div>
          <p className="mb-4 text-sm text-white/65">{t("保存一组步骤，随时运行或设定间隔。每一步都有任务报告。", "Save a sequence, run it on demand or on a schedule, and review each step's task report.")}</p>
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="space-y-1 text-sm">
              <span>{t("流程名称", "Workflow name")}</span>
              <input className="theme-input w-full" maxLength={100} value={name} onChange={(event) => setName(event.target.value)} />
            </label>
            <label className="space-y-1 text-sm">
              <span>{t("自动运行间隔（分钟，可留空）", "Run every N minutes (optional)")}</span>
              <input className="theme-input w-full" type="number" min={1} max={1440} value={interval} onChange={(event) => setInterval(event.target.value)} />
            </label>
          </div>
          {!advanced && <label className="mt-3 block space-y-1 text-sm">
            <span>{t("查找并打包近 30 天的视频，可填关键词", "Find and package videos from the last 30 days. Keyword is optional.")}</span>
            <input className="theme-input w-full" maxLength={160} value={query} onChange={(event) => setQuery(event.target.value)} />
          </label>}
          <div className="mt-4">
            {!advanced && <button type="button" className="theme-secondary-btn px-3 py-2 text-sm"
              onClick={() => {
                setSource(JSON.stringify(starter(t, query, name, interval).steps, null, 2));
                setAdvanced(true);
              }}>{t("编辑步骤参数", "Edit step inputs")}</button>}
            {advanced && <label className="mt-3 block space-y-1 text-sm">
              <span>{t("步骤和参数（JSON）", "Steps and inputs (JSON)")}</span>
              <span className="block text-xs text-white/65">{t("步骤列表按顺序执行。需要分支时，使用版本 2 的流程对象，并给每一步填写依赖项 depends_on。", "A list runs in order. For branches, use a version 2 object with depends_on on each step.")}</span>
              <textarea spellCheck={false} className="theme-input w-full font-mono text-xs" rows={12} value={source}
                onChange={(event) => setSource(event.target.value)} />
            </label>}
          </div>
          <div className="mt-4 flex flex-wrap gap-2">
            <button type="button" className="theme-primary-btn px-4 py-2 text-sm" disabled={busy || name.trim() === ""}
              onClick={save}><Save className="h-4 w-4" />{t("保存", "Save")}</button>
            {current && <button type="button" className="theme-secondary-btn px-4 py-2 text-sm" disabled={busy || hasActiveRun}
              onClick={() => run(`/v1/workflows/${current.id}/runs`)}><Play className="h-4 w-4" />{t("运行已保存的流程", "Run saved workflow")}</button>}
          </div>
          {current?.next_run_at && <p className="mt-3 flex items-center gap-2 text-sm text-white/65">
            <Timer className="h-4 w-4" />{t("下次运行", "Next run")} {new Date(current.next_run_at * 1000).toLocaleString()}
          </p>}
          {notice && <p aria-live="polite" className="mt-3 text-sm">{notice}</p>}
        </section>
        {active && <section className="rounded-xl border border-white/10 p-4 sm:p-5">
          <h3 className="font-semibold">{t("运行记录", "Runs")}</h3>
          {runs.length === 0 && <p className="mt-2 text-sm text-white/60">{t("还没有运行记录。", "No runs yet.")}</p>}
          {runs.map((entry) => {
            const activeStep = entry.steps.find((step) => step.lifecycle);
            const activeView = activeStep && buildTaskLifecycleView(activeStep.lifecycle, activeStep.status, lang);
            return <article key={entry.id} className="mt-3 space-y-2 border-t border-white/10 pt-3 text-sm">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span>{new Date(entry.created_at * 1000).toLocaleString()}</span><strong>{activeView?.stateLabel ?? statusLabel(entry.status, t)}</strong>
              </div>
              <ol className="space-y-1">
                {entry.steps.map((step) => <li key={step.id} className="flex flex-wrap items-center justify-between gap-2">
                  <span>{step.name} · {step === activeStep ? activeView?.stateLabel : statusLabel(step.status, t)}</span>
                  {step.task_id && <button type="button" className="theme-secondary-btn px-2 py-1 text-xs"
                    onClick={() => { if (step.task_id) void openTask(step.task_id); }}>
                    {step.lifecycle?.state === "needs_user" ? t("查看待确认事项", "Review requested input") : t("打开任务报告", "Open task report")}
                  </button>}
                </li>)}
              </ol>
              {activeView && activeStep?.lifecycle && !["queued", "running"].includes(activeStep.lifecycle.state ?? "") &&
                <p className="text-white/65">{activeView.detail || activeView.recommendedAction.detail}</p>}
              {entry.error_code && <p className="text-white/65">{workflowNotice(entry.error_code, t)}</p>}
              {entry.can_retry && <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || hasActiveRun}
                onClick={() => run(`/v1/workflow-runs/${entry.id}/retry`)}><RefreshCw className="h-4 w-4" />{t("从失败步骤继续", "Retry failed step")}</button>}
            </article>;
          })}
        </section>}
      </div>
    </div>
  );
}
