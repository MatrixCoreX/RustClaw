import { useCallback, useEffect, useRef, useState } from "react";
import { accountStatusLabel, platformLabel } from "./AippAccountsPanel";
import { invokeAccountControl } from "../lib/aipp-accounts";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import { formatBytes } from "../lib/display-format";
import type { AippAccountSnapshot, ApiResponse } from "../types/api";

interface DeviceSummary {
  id: string;
  observed_at: number;
  runtime_status?: string | null;
  release_tag?: string | null;
  system_available_bytes?: number | null;
  workspace_available_bytes?: number | null;
  backup_status?: string | null;
  backup_at?: number | null;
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
  const [device, setDevice] = useState<DeviceSummary>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const accountRequest = useRef<AbortController | null>(null);
  const [accountBusy, setAccountBusy] = useState(false);
  const [accountError, setAccountError] = useState(false);
  const [platforms, setPlatforms] = useState<Pick<AippAccountSnapshot, "platform" | "status">[]>([]);
  useEffect(() => () => accountRequest.current?.abort(), []);

  async function checkPlatforms() {
    if (!owns() || accountRequest.current) return;
    const controller = new AbortController();
    accountRequest.current = controller;
    setAccountBusy(true);
    setAccountError(false);
    const timeout = setTimeout(() => controller.abort(), 15_000);
    try {
      const result = await invokeAccountControl(fetchRef.current, "media_download", "status", controller.signal);
      if (owns() && !controller.signal.aborted) setPlatforms(result.map(({ platform, status }) => ({ platform, status })));
    } catch {
      if (owns()) { setPlatforms([]); setAccountError(true); }
    } finally {
      clearTimeout(timeout);
      if (accountRequest.current === controller) accountRequest.current = null;
      if (owns()) setAccountBusy(false);
    }
  }
  useEffect(() => { fetchRef.current = apiFetch; }, [apiFetch]);

  const refresh = useCallback(async (signal?: AbortSignal) => {
    if (!owns()) return;
    setBusy(true);
    setError(false);
    try {
      const response = await fetchRef.current("/v1/system/device-overview", { signal });
      const body = await readJsonApiResponse<ApiResponse<{ devices: DeviceSummary[] }>>(response);
      const local = body.data?.devices.find(row => row.id === "local");
      if (!response.ok || !body.ok || !local) throw new Error("device_overview_unavailable");
      if (owns() && !signal?.aborted) setDevice(local);
    } catch {
      if (owns() && !signal?.aborted) { setDevice(undefined); setError(true); }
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
  const status = device?.runtime_status === "active" ? t("服务运行中", "Service running")
    : device?.runtime_status === "inactive" || device?.runtime_status === "failed" ? t("服务已停止", "Service stopped")
      : t("设备可达，服务待确认", "Device reachable, service unverified");
  const backup = device?.backup_status === "verified_remote" ? t("远端已校验", "Verified remotely")
    : device?.backup_status === "verified" ? t("本地已校验", "Verified locally")
      : device?.backup_status === "verified_local_remote_failed" ? t("本地已校验，远端待处理", "Local backup verified, remote needs attention")
        : device?.backup_status === "failed" ? t("最近备份尝试失败", "Latest backup attempt failed") : unknown;
  const media = device?.media_capability_advertised === true ? t("本机已公布媒体下载能力", "Media capability advertised")
    : device?.media_capability_advertised === false ? t("当前未公布媒体下载能力", "Media capability not advertised") : unknown;
  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("设备健康", "Device health")}</h3>
      <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || !requestScope}
        onClick={() => void refresh()}>{busy ? t("读取中…", "Loading…") : t("刷新", "Refresh")}</button>
    </div>
    {error && <p role="alert" className="text-sm">{t("暂时无法读取设备状态，请稍后刷新。", "Device status is unavailable. Try refreshing shortly.")}</p>}
    {device && <div className="space-y-2 py-3 text-sm">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <strong>{t("本机", "This device")}</strong>
        <span className="theme-status-pill rounded px-2 py-1 text-xs">{status}</span>
      </div>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
        <dt>{t("运行版本", "Runtime version")}</dt><dd className="break-all">{device.release_tag || unknown}</dd>
        <dt>{t("系统盘可用", "System space")}</dt><dd>{disk(device.system_available_bytes)}</dd>
        <dt>{t("工作盘可用", "Workspace space")}</dt><dd>{disk(device.workspace_available_bytes)}</dd>
        <dt>{t("备份", "Backup")}</dt><dd>{backup}{device.backup_at != null && ` · ${date(device.backup_at)}`}</dd>
        <dt>{t("最后节点心跳", "Last node heartbeat")}</dt><dd>{device.last_heartbeat_at != null ? date(device.last_heartbeat_at) : unknown}</dd>
        <dt>{t("应用接单", "App work")}</dt><dd>{media} · {t("接单授权由应用服务确认", "Work authorization is verified by the app service")}</dd>
      </dl>
      <div className="space-y-2">
        <button type="button" className="theme-secondary-btn px-3 py-1.5 text-sm" disabled={accountBusy || !requestScope}
          onClick={() => void checkPlatforms()}>{accountBusy ? t("正在核对登录…", "Checking logins…") : t("核对本机媒体登录", "Check local media logins")}</button>
        {accountError && <p role="alert">{t("暂时无法核对登录。请确认媒体下载应用已启用，再重试。", "Could not check logins. Confirm the media download app is enabled and retry.")}</p>}
        {platforms.length > 0 && <ul className="list-disc pl-5">
          {platforms.map(platform => <li key={platform.platform}>{platformLabel(platform.platform, t)} · {accountStatusLabel(platform.status, t)}</li>)}
        </ul>}
      </div>
      <p className="text-xs opacity-65">{t("最后观测", "Last observed")} · {date(device.observed_at)}</p>
    </div>}
  </section>;
}
