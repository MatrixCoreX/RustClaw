import { useCallback, useEffect, useRef, useState } from "react";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import { formatBytes } from "../lib/display-format";
import type { ApiResponse } from "../types/api";

interface DeviceSummary {
  id: string;
  observed_at: number;
  transport_status: "reachable" | "unavailable" | "stale";
  runtime_status?: string | null;
  release_tag?: string | null;
  system_available_bytes?: number | null;
  workspace_available_bytes?: number | null;
  backup_status?: string | null;
  backup_at?: number | null;
  network_status?: string | null;
  last_heartbeat_at?: number | null;
  media_capability_advertised?: boolean | null;
}

export function DeviceOverviewPanel({ t, apiFetch, requestScope }: {
  t: (zh: string, en: string) => string;
  apiFetch: (path: string, init?: RequestInit) => Promise<Response>;
  requestScope: string;
}) {
  const owns = useRequestOwner(requestScope);
  const fetchRef = useRef(apiFetch);
  const [rows, setRows] = useState<DeviceSummary[]>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  useEffect(() => { fetchRef.current = apiFetch; }, [apiFetch]);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (!owns()) return;
    setBusy(true);
    setError(false);
    try {
      const response = await fetchRef.current("/v1/system/device-overview", { signal });
      const body = await readJsonApiResponse<ApiResponse<{ devices: DeviceSummary[] }>>(response);
      if (!response.ok || !body.ok || !body.data) throw new Error("device_overview_unavailable");
      if (owns() && !signal?.aborted) setRows(body.data.devices);
    } catch {
      if (owns() && !signal?.aborted) { setRows(undefined); setError(true); }
    } finally {
      if (owns() && !signal?.aborted) setBusy(false);
    }
  }, [owns]);

  useEffect(() => {
    const abort = new AbortController();
    void refresh(abort.signal);
    return () => abort.abort();
  }, [refresh]);

  const unknown = t("待确认", "Unverified");
  const disk = (bytes?: number | null) => typeof bytes === "number" ? formatBytes(bytes) : unknown;
  const date = (seconds: number) => new Date(seconds * 1000).toLocaleString();
  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("设备健康", "Device health")}</h3>
      <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || !requestScope}
        onClick={() => void refresh()}>{busy ? t("读取中…", "Loading…") : t("刷新", "Refresh")}</button>
    </div>
    {error && <p role="alert" className="text-sm">{t("暂时无法读取设备状态，请稍后刷新。", "Device status is unavailable. Try refreshing shortly.")}</p>}
    {rows && <ul className="divide-y divide-current/10">
      {rows.map(row => {
        const status = row.transport_status === "stale" ? t("观测已过期", "Observation expired")
          : row.transport_status === "unavailable" ? t("连接不可用", "Connection unavailable")
            : row.runtime_status === "active" ? t("服务运行中", "Service running")
              : row.runtime_status === "inactive" || row.runtime_status === "failed" ? t("服务已停止", "Service stopped")
                : t("设备可达，服务待确认", "Device reachable, service unverified");
        const backup = row.backup_status === "verified_remote" ? t("远端已校验", "Verified remotely")
          : row.backup_status === "verified" ? t("本地已校验", "Verified locally")
            : row.backup_status === "verified_local_remote_failed" ? t("本地已校验，远端待处理", "Local backup verified, remote needs attention")
              : row.backup_status === "failed" ? t("最近备份尝试失败", "Latest backup attempt failed") : unknown;
        const media = row.media_capability_advertised === true ? t("本机已公布媒体下载能力", "Media capability advertised")
          : row.media_capability_advertised === false ? t("当前未公布媒体下载能力", "Media capability not advertised") : unknown;
        return <li key={row.id} className="space-y-2 py-3 text-sm">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <strong>{row.id === "local" ? t("本机", "This device") : row.id === "pi" ? "Pi" : row.id}</strong>
            <span className="theme-status-pill rounded px-2 py-1 text-xs">{status}</span>
          </div>
          <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            <dt>{t("运行版本", "Runtime version")}</dt><dd className="break-all">{row.release_tag || unknown}</dd>
            <dt>{t("系统盘可用", "System space")}</dt><dd>{disk(row.system_available_bytes)}</dd>
            <dt>{t("工作盘可用", "Workspace space")}</dt><dd>{disk(row.workspace_available_bytes)}</dd>
            <dt>{t("备份", "Backup")}</dt><dd>{backup}{row.backup_at != null && ` · ${date(row.backup_at)}`}</dd>
            <dt>{t("最后节点心跳", "Last node heartbeat")}</dt><dd>{row.last_heartbeat_at != null ? date(row.last_heartbeat_at) : unknown}</dd>
            <dt>{t("应用接单", "App work")}</dt><dd>{media} · {t("平台登录与接单授权以应用服务为准", "Platform login and work authorization come from the app service")}</dd>
          </dl>
          <p className="text-xs opacity-65">{t("最后观测", "Last observed")} · {date(row.observed_at)}</p>
        </li>;
      })}
    </ul>}
  </section>;
}
