import { useEffect, useRef } from "react";
import { buildTaskLifecycleView, type TaskLifecycleLang } from "../lib/task-lifecycle";
import type { ActiveTaskItem } from "../types/api";

export function TaskAttentionPanel({ tasks, total, error, scope, onRefresh, lang, t, openTask, openTasks }: {
  tasks: ActiveTaskItem[];
  total: number;
  error: string | null;
  scope: string;
  onRefresh: () => Promise<unknown>;
  lang: TaskLifecycleLang;
  t: (zh: string, en: string) => string;
  openTask: (id: string) => void;
  openTasks: () => void;
}) {
  const refreshRef = useRef(onRefresh);
  useEffect(() => { refreshRef.current = onRefresh; }, [onRefresh]);
  useEffect(() => {
    if (!scope) return;
    let pending = false;
    const refresh = () => {
      if (pending || document.visibilityState !== "visible") return;
      pending = true;
      void refreshRef.current().finally(() => { pending = false; });
    };
    refresh();
    const timer = window.setInterval(refresh, 15_000);
    document.addEventListener("visibilitychange", refresh);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refresh);
    };
  }, [scope]);

  const actionRequired = tasks.filter(task => task.lifecycle?.state === "needs_user");
  const waiting = tasks.filter(task => task.lifecycle?.state === "waiting" && task.lifecycle?.waiting_reason_code);
  const attention = [...actionRequired, ...waiting];
  if (!error && attention.length === 0) return null;

  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("需要留意的任务", "Tasks needing attention")}</h3>
      <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" onClick={openTasks}>
        {t("任务管理", "Task management")}
      </button>
    </div>
    {error ? <p role="alert" className="text-sm">{error}</p> :
      <ul className="divide-y divide-current/10">
        {attention.slice(0, 5).map(task => {
          const status = buildTaskLifecycleView(task.lifecycle, task.status, lang);
          const reviewAt = task.lifecycle?.next_check_after ?? task.lifecycle?.next_poll_after;
          return <li key={task.task_id} className="flex flex-wrap items-start justify-between gap-2 py-3 text-sm">
            <div className="min-w-0">
              <p className="font-medium break-words">{task.summary || status.stateLabel}</p>
              <p className="opacity-75">{status.detail}</p>
              {typeof reviewAt === "number" && Number.isFinite(reviewAt) && reviewAt > Date.now() / 1000 &&
                <p className="opacity-75">{t("下次检查", "Next check")} {new Date(reviewAt * 1000).toLocaleString()}</p>}
            </div>
            <button type="button" className="theme-secondary-btn px-3 py-1.5" onClick={() => openTask(task.task_id)}>
              {task.lifecycle?.state === "needs_user" ? t("查看并处理", "Review task") : t("查看进度", "View progress")}
            </button>
          </li>;
        })}
      </ul>}
    {!error && (attention.length > 5 || total > tasks.length) &&
      <p className="text-sm opacity-75">{t("更多任务可在任务管理查看。", "See more in Task management.")}</p>}
  </section>;
}
