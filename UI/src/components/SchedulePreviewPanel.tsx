import { useEffect, useRef, useState } from "react";
import { newRequestUuid } from "../lib/request-id";

type Translate = (zh: string, en: string) => string;
type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
interface SchedulePlan {
  job_id: string;
  schedule_type: string;
  time_of_day: string | null;
  every_minutes: number | null;
  enabled: boolean;
  summary?: string | null;
}

export function SchedulePreviewPanel({ apiFetch, openTask, t }: {
  apiFetch: ApiFetch;
  openTask: (taskId: string) => unknown;
  t: Translate;
}) {
  const fetchRef = useRef(apiFetch);
  const submitRef = useRef<AbortController | null>(null);
  const requestRef = useRef<{ jobId: string; requestId: string } | null>(null);
  const [plans, setPlans] = useState<SchedulePlan[] | null>(null);
  const [selected, setSelected] = useState("");
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [taskId, setTaskId] = useState<string | null>(null);
  const [error, setError] = useState<"list" | "submit" | "active" | null>(null);
  const [revision, setRevision] = useState(0);
  useEffect(() => { fetchRef.current = apiFetch; }, [apiFetch]);
  useEffect(() => () => submitRef.current?.abort(), []);

  useEffect(() => {
    const control = new AbortController();
    void (async () => {
      const response = await fetchRef.current("/v1/tasks/automation-plans", { signal: control.signal });
      const body = await response.json();
      if (!response.ok || !body.ok || !Array.isArray(body.data?.plans)) throw new Error("automation_plans_unavailable");
      if (!control.signal.aborted) {
        setPlans(body.data.plans);
        setSelected((previous) => body.data.plans.some((plan: SchedulePlan) => plan.job_id === previous) ? previous : "");
      }
    })().catch(() => { if (!control.signal.aborted) setError("list"); });
    return () => control.abort();
  }, [revision]);

  async function preview() {
    if (!selected || !confirmed || submitRef.current) return;
    const control = new AbortController();
    submitRef.current = control;
    setBusy(true);
    setError(null);
    setTaskId(null);
    try {
      const request = requestRef.current?.jobId === selected
        ? requestRef.current : { jobId: selected, requestId: newRequestUuid() };
      requestRef.current = request;
      const response = await fetchRef.current("/v1/tasks/automation-runs/trigger", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ job_id: request.jobId, request_id: request.requestId, preview: true }),
        signal: control.signal,
      });
      const body = await response.json();
      if (control.signal.aborted) return;
      if (response.status === 409 && body.error === "scheduled_job_already_active") {
        setError("active");
        return;
      }
      if (!response.ok || !body.ok || typeof body.data?.task_id !== "string") throw new Error("preview_submit_failed");
      setTaskId(body.data.task_id);
      setConfirmed(false);
      requestRef.current = null;
    } catch {
      if (!control.signal.aborted) setError("submit");
    } finally {
      if (submitRef.current === control) submitRef.current = null;
      if (!control.signal.aborted) setBusy(false);
    }
  }

  return <section className="theme-panel space-y-3 p-4">
    <h3 className="text-base font-semibold">{t("试跑定时任务", "Preview a schedule")}</h3>
    <p className="text-sm">{t("试跑会执行计划中的任务。系统只把执行结果交到任务详情，不会自动发送定时通知。",
      "A preview executes the scheduled task and puts its result in task details. Automatic schedule notifications are suppressed.")}</p>
    {error === "list" ? <div role="alert" className="flex items-center gap-3">
      <span>{t("无法读取定时计划。", "Could not read schedules.")}</span>
      <button type="button" className="theme-secondary-btn px-3 py-1" onClick={() => { setError(null); setRevision((n) => n + 1); }}>{t("重试", "Retry")}</button>
    </div> : plans === null ? <p role="status">{t("正在读取定时计划…", "Loading schedules…")}</p>
    : plans.length === 0 ? <p>{t("暂无可试跑的定时计划。", "No schedules are available to preview.")}</p>
    : <>
      <label className="flex flex-wrap items-center gap-2 text-sm">
        {t("选择计划", "Schedule")}
        <select value={selected} disabled={busy} onChange={(event) => {
          setSelected(event.target.value);
          setConfirmed(false);
          setTaskId(null);
          setError(null);
        }}>
          <option value="">{t("请选择", "Select a schedule")}</option>
          {plans.map((plan) => <option key={plan.job_id} value={plan.job_id}>
            {[plan.summary?.trim() || plan.job_id, plan.time_of_day, plan.every_minutes ? t(`每 ${plan.every_minutes} 分钟`, `Every ${plan.every_minutes} minutes`) : null,
              !plan.enabled ? t("已暂停", "Paused") : null].filter(Boolean).join(" · ")}
          </option>)}
        </select>
      </label>
      <label className="flex items-center gap-2 text-sm">
        <input type="checkbox" checked={confirmed} disabled={!selected || busy} onChange={(event) => setConfirmed(event.target.checked)} />
        {t("确认执行一次试跑", "Run this schedule once")}
      </label>
      <button type="button" className="theme-primary-btn px-3 py-2" disabled={!selected || !confirmed || busy}
        onClick={() => void preview()}>{busy ? t("正在提交…", "Submitting…") : t("开始试跑", "Start preview")}</button>
    </>}
    {error === "active" && <p role="alert">{t("该计划正在执行，完成后可以试跑。", "This schedule is already running. Try again after it finishes.")}</p>}
    {error === "submit" && <p role="alert">{t("无法确认试跑是否已提交。可重试同一次请求。", "Submission could not be confirmed. You can retry the same request.")}</p>}
    {taskId && <div className="flex items-center gap-3">
      <p role="status">{t("试跑已排队", "Preview queued")}</p>
      <button type="button" className="theme-secondary-btn px-3 py-1" onClick={() => openTask(taskId)}>{t("查看任务", "View task")}</button>
    </div>}
  </section>;
}
