import { useEffect, useRef, useState } from "react";
import { newRequestUuid } from "../lib/request-id";

type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
type Translate = (zh: string, en: string) => string;

export function KbSyncPlanPanel({ namespace, paths, apiFetch, t }: {
  namespace: string;
  paths: string[];
  apiFetch: ApiFetch;
  t: Translate;
}) {
  const [minutes, setMinutes] = useState(60);
  const [expanded, setExpanded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [jobId, setJobId] = useState("");
  const [error, setError] = useState(false);
  const active = useRef<AbortController | null>(null);
  const request = useRef<{ input: string; id: string } | null>(null);
  useEffect(() => () => active.current?.abort(), []);

  async function createPlan() {
    if (!namespace || paths.length === 0 || active.current) return;
    const control = new AbortController();
    active.current = control;
    setBusy(true);
    setError(false);
    setJobId("");
    try {
      const payload = {
        every_minutes: minutes,
        skill_name: "kb",
        args: { action: "ingest", namespace, paths, overwrite: false, resume_active: true },
      };
      const input = JSON.stringify(payload);
      const id = request.current?.input === input ? request.current.id : newRequestUuid();
      request.current = { input, id };
      const response = await apiFetch("/v1/tasks/automation-plans", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ ...payload, request_id: id }),
        signal: control.signal,
      });
      const body = await response.json();
      if (!response.ok || !body.ok || typeof body.data?.job_id !== "string") throw new Error("automation_plan_create_failed");
      if (!control.signal.aborted) {
        setJobId(body.data.job_id);
        request.current = null;
        setExpanded(false);
      }
    } catch {
      if (!control.signal.aborted) setError(true);
    } finally {
      if (active.current === control) active.current = null;
      if (!control.signal.aborted) setBusy(false);
    }
  }

  return <div className="mt-3 space-y-3 border-t border-white/10 pt-3 text-sm">
    <button type="button" className="theme-secondary-btn px-3 py-2" aria-expanded={expanded}
      disabled={busy || !namespace || paths.length === 0}
      onClick={() => { setExpanded(!expanded); setError(false); }}>
      {t("设置自动更新", "Schedule automatic updates")}
    </button>
    {expanded && <>
      <p>{t("到时检查上面选定的资料来源，增量导入新增或修改的文件。遇到未完成批次，下次从原进度继续。",
        "At each interval, add new or changed material from the selected sources. The next run continues any unfinished batch.")}</p>
      <label className="flex items-center gap-2">
        {t("检查频率", "Check frequency")}
        <select value={minutes} onChange={(event) => setMinutes(Number(event.target.value))} disabled={busy}>
          {[15, 30, 60, 240, 1440].map((n) => <option key={n} value={n}>
            {n === 1440 ? t("每天", "Every day") : t(`每 ${n} 分钟`, `Every ${n} minutes`)}
          </option>)}
        </select>
      </label>
      <button type="button" className="theme-primary-btn px-3 py-2" disabled={busy || !namespace || paths.length === 0}
        onClick={() => void createPlan()}>{busy ? t("正在保存…", "Saving…") : t("启用自动更新", "Enable automatic updates")}</button>
    </>}
    {jobId && <p role="status">{t("更新计划已创建。可在定时历史查看执行结果。", "Update schedule created. Run results are available in schedule history.")}</p>}
    {error && <p role="alert">{t("未能确认更新计划。请检查资料库和来源，或重试同一次请求。", "The update schedule could not be confirmed. Check the library and source paths, or retry.")}</p>}
  </div>;
}
