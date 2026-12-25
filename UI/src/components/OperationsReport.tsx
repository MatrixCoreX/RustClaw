import { useEffect, useRef, useState } from "react";
import { readJsonApiResponse } from "../lib/api-response";
import type { ApiResponse } from "../types/api";

type Translate = (zh: string, en: string) => string;
type Report = {
  tasks: {
    total: number; limited: boolean; succeeded: number; failed: number; canceled: number;
    median_seconds: number | null; p95_seconds: number | null;
    calls: number; measured: number; input: number; output: number; repairs: number;
    parents: number; tools: number; journals: number;
  };
  retrieval: { passes: number; nonempty: number; knowledge: number };
  storage: { role: string; free: number; bytes_per_hour: number | null;
    warning_seconds: number | null; critical_seconds: number | null }[];
  work_poll: { network: number; exchange: number; recovered: number;
    events: { kind: "network" | "exchange" | "recovered"; ts: number; duration: number | null }[] } | null;
};

export function OperationsReport({ apiFetch, t }: {
  apiFetch: (path: string, init?: RequestInit) => Promise<Response>;
  t: Translate;
}) {
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<Report>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const current = useRef<AbortController | null>(null);
  useEffect(() => () => current.current?.abort(), []);

  async function refresh() {
    current.current?.abort();
    const controller = new AbortController();
    current.current = controller;
    setBusy(true);
    setError(false);
    try {
      const response = await apiFetch("/v1/system/operations-report", { signal: controller.signal });
      const result = await readJsonApiResponse<ApiResponse<Report>>(response);
      if (!response.ok || !result.ok || !result.data) throw new Error("report_unavailable");
      if (!controller.signal.aborted) setReport(result.data);
    } catch {
      if (!controller.signal.aborted) { setReport(undefined); setError(true); }
    } finally {
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("运行分析", "Activity report")}</h3>
      <div className="flex gap-2">
        {open && <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy}
          onClick={() => void refresh()}>{busy ? t("读取中…", "Loading…") : t("刷新", "Refresh")}</button>}
        <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" aria-expanded={open}
          onClick={() => { if (!open) void refresh(); else current.current?.abort(); setOpen(!open); }}>
          {open ? t("收起", "Collapse") : t("查看运行分析", "View activity report")}
        </button>
      </div>
    </div>
    {open && error && <p role="alert">{t("暂时无法读取统计，请稍后刷新。", "Statistics unavailable. Refresh shortly.")}</p>}
    {open && report && <Details report={report} t={t} />}
  </section>;
}

function Details({ report, t }: { report: Report; t: Translate }) {
  const { tasks: d, work_poll: poll, storage, retrieval: r } = report;
  const seconds = (value: number | null) => value === null ? "—" : value + t(" 秒", " s");
  const eta = (s: number) => s === 0 ? t("已达到", "Reached")
    : s > 604800 ? t("超过 7 天", "Over 7 days")
    : s < 3600 ? Math.ceil(s / 60) + t(" 分钟", " min") : Math.ceil(s / 3600) + t(" 小时", " h");
  const volumes: Record<string, string> = {
    system: t("系统", "System"), workspace: t("工作区", "Workspace"), temporary: t("临时目录", "Temporary"),
    database: t("数据库", "Database"), audit_database: t("审计库", "Audit database"),
  };
  const kinds = { network: t("网络错误", "Network error"), exchange: t("请求失败", "Request failed"),
    recovered: t("连接恢复", "Reconnected") };
  const metrics = [
    [t("任务总数", "Tasks"), d.total],
    [t("成功 / 失败 / 取消", "Succeeded / failed / canceled"), [d.succeeded, d.failed, d.canceled].join(" / ")],
    [t("结束用时中位数 / P95", "Time to finish, median / P95"), seconds(d.median_seconds) + " / " + seconds(d.p95_seconds)],
    [t("调用工具 / 有步骤记录", "Used tools / journals available"), d.tools + " / " + d.journals],
    [t("派发过子任务", "Tasks with children"), d.parents],
    [t("模型请求 / 计划修复", "Model calls / plan repairs"), d.calls + " / " + d.repairs],
    [t("输入 / 输出 Token", "Input / output tokens"), d.measured ? d.input.toLocaleString() + " / " + d.output.toLocaleString() : "—"],
    [t("有用量记录的请求", "Calls with usage"), d.measured + " / " + d.calls],
  ];
  return <div className="space-y-4 text-sm" aria-live="polite">
    <p className="opacity-75">{d.limited ? t("本机今日最近 500 个任务", "Latest 500 tasks today on this device")
      : t("本机今日创建的任务", "Tasks created today on this device")}</p>
    <dl className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
      {metrics.map(([label, value]) => <div key={label} className="min-w-0">
        <dt className="text-xs opacity-75">{label}</dt>
        <dd className="break-words font-semibold tabular-nums">{value}</dd>
      </div>)}
    </dl>
    <div>
      <h4 className="font-semibold">{t("本次启动后的记忆检索", "Retrieval since startup")}</h4>
      <p>{t("检索次数", "Passes")} {r.passes} · {t("返回结果", "With results")} {r.nonempty} · {t("含知识库内容", "With knowledge documents")} {r.knowledge}</p>
    </div>
    <div>
      <h4 className="font-semibold">{t("可用空间与趋势", "Free space and trends")}</h4>
      <p className="text-xs opacity-75">{t("根据最近 30 分钟到 24 小时的变化估算。同一磁盘上的目录共享空间。", "Estimates use 30 minutes to 24 hours of samples. Folders on the same drive share space.")}</p>
      {!storage.length && <p>{t("正在等待磁盘读数。", "Waiting for disk readings.")}</p>}
      {storage.map(v => <p key={v.role}>{volumes[v.role] ?? v.role} · {(v.free / 2 ** 30).toFixed(2)} GiB · {" "}
        {v.warning_seconds !== null ? t("预警线 ", "Warning ") + eta(v.warning_seconds)
          : v.bytes_per_hour === null ? t("采样中", "Collecting samples") : t("未见持续下降", "No sustained decline")}
        {v.critical_seconds !== null && " · " + t("写入保护线 ", "Write limit ") + eta(v.critical_seconds)}
      </p>)}
    </div>
    <div>
      <h4 className="font-semibold">{t("NNI 任务领取连接", "NNI work connection")}</h4>
      {poll ? <>
        <p className="text-xs opacity-75">{t("最近 512 KiB 日志", "Latest 512 KiB of logs")} · {kinds.network} {poll.network} · {kinds.exchange} {poll.exchange} · {kinds.recovered} {poll.recovered}</p>
        {poll.events.map((e, index) => <p key={index}>{new Date(e.ts * 1000).toLocaleString()} · {kinds[e.kind]}
          {e.duration !== null && " · " + t("距首次失败 ", "Since first failure ") + seconds(e.duration)}
        </p>)}
      </> : <p>{t("暂无可读取的连接记录。", "No connection history available.")}</p>}
    </div>
  </div>;
}
