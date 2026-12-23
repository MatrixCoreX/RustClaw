import { useEffect, useMemo, useState } from "react";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import { formatBytes } from "../lib/display-format";
import { formatUnixDateTime } from "../lib/date-format";
import type { ApiResponse } from "../types/api";
type BackupCapacity = { status?: string; estimated_snapshot_bytes?: number | null; reserve_bytes?: number | null; required_available_bytes?: number | null; destination_available_bytes?: number | null; destination_shortfall_bytes?: number | null; source_available_bytes?: number | null; source_shortfall_bytes?: number | null; current_source_covered?: boolean | null; projected_destination_available_bytes?: number | null; projected_destination_pressure?: string };
type Report = { capacity?: BackupCapacity; status: string; error_code?: string; created_at_ts?: number; bytes?: number; database_count?: number; backup_run?:{phase?:string;error_code?:string;next_retry_at_ts?:number;notice_key?:string};vault?:{status?:string;encrypted?:boolean;retained_versions?:number;payload_scopes?:string[];reused_bytes?:number} };
export function RuntimeCheckpointPanel({ t, apiFetch, requestScope }: { t: (zh: string, en: string) => string; apiFetch: (path: string, init?: RequestInit) => Promise<Response>; requestScope: string }) {
  const owns = useRequestOwner(requestScope);
  const empty = useMemo(() => ({ owner: owns, report: null as Report | null, busy: false }), [owns]);
  const flight = useMemo(() => ({ busy: false }), [owns]);
  const [stored, setStored] = useState(empty);
  const view = stored.owner === owns ? stored : empty;
  async function refresh() {
    if (!owns() || flight.busy) return;
    flight.busy = true;
    setStored({ ...empty, busy: true });
    try {
      const response = await apiFetch("/v1/system/checkpoint-status");
      const body = await readJsonApiResponse<ApiResponse<Report>>(response);
      if (owns()) setStored({ ...empty, report: response.ok && body.ok ? body.data ?? null : null });
    } catch { if (owns()) setStored(empty); }
    finally { flight.busy = false; }
  }
  useEffect(() => { void refresh();
    const timer=setInterval(()=>{if(typeof document==="undefined"||document.visibilityState!=="hidden")void refresh();},60000);
    return ()=>clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [owns]);
  const ready = ["verified", "verified_remote", "verified_local_remote_failed"].includes(view.report?.status ?? "");
  const pendingRun=["local","remote","deferred","retry_pending","attention"].includes(view.report?.backup_run?.phase??"");
  const run = view.report?.backup_run;
  const currentError = pendingRun ? run?.error_code ?? view.report?.error_code : view.report?.error_code;
  const needsService = currentError === "checkpoint_service_not_running";
  const retryTime = run?.next_retry_at_ts;
  const capacityBytes = (value: number | null | undefined) => typeof value === "number" && Number.isFinite(value) && value >= 0 ? formatBytes(value) : t("未知", "unknown");
  const capacity = view.report?.capacity;
  const nearLimit = capacity?.status === "ready" && typeof capacity.reserve_bytes === "number"
    && typeof capacity.source_available_bytes === "number" && capacity.source_available_bytes < capacity.reserve_bytes + 4 * 1024 ** 3;
  const failure = ["checkpoint_foreground_not_idle", "checkpoint_distributed_work_active"].includes(currentError ?? "")
    ? t("正在执行任务，本次备份已延后。原有备份会保留。", "Work is in progress; this checkpoint was deferred. The previous checkpoint is retained.")
    : ["checkpoint_online_source_changed", "checkpoint_database_busy"].includes(currentError ?? "")
      ? t("备份期间有数据更新，系统稍后会重试。服务继续运行，原备份已保留。", "Data changed during backup. The service stays online and the previous backup is kept until retry.")
    : currentError === "checkpoint_read_fence_timeout"
      ? t("数据压缩超过备份时限，请联系管理员调整时间预算。原有备份会保留。", "Compression exceeded the checkpoint time budget. Ask an administrator to adjust it. The previous checkpoint is retained.")
    : currentError === "checkpoint_snapshot_space_or_quota_unavailable"
      ? t("临时空间或配额不足，请联系管理员调整。原有备份会保留。", "Temporary space or quota is insufficient. Ask an administrator to adjust it. The previous checkpoint is retained.")
      : t("最近一次备份未完成，请检查目标磁盘空间和服务权限。原备份会保留。", "The latest checkpoint failed. Check destination space and service permissions. The previous checkpoint is retained.");
  return <section className="theme-panel-soft p-4 sm:p-5">
    <div className="flex items-center justify-between gap-3"><h3 className="font-semibold">{t("自动备份", "Automatic backups")}</h3><button className="theme-secondary-btn px-3 py-2 text-sm" disabled={view.busy || !requestScope} onClick={() => void refresh()}>{t("刷新状态", "Refresh status")}</button></div>
    <p className="mt-2 text-sm">{ready ? pendingRun?t("已有通过校验的备份；本次自动流程尚未完成。","An existing copy passed verification; the current backup run has not completed."):t("最近一次备份已完成并通过校验。", "The latest checkpoint completed and passed verification.") : view.report?.status === "failed" && !needsService ? failure : t("暂未取得已验证的备份，请检查备份计划。", "No verified checkpoint is available. Check the backup schedule.")}</p>
    {view.report?.status === "verified_remote" && <p className="mt-2 text-xs opacity-65">{t("异机副本也已通过校验。", "The copy on another host also passed verification.")}</p>}
    {view.report?.status === "verified_local_remote_failed" && <p role="alert" className="mt-2 text-sm">{t("本地备份可用，异机复制尚未完成。请检查服务器连接。", "The local checkpoint is available, but the remote copy did not complete. Check the server connection.")}</p>}
    {ready && <p className="mt-2 text-xs opacity-65">{formatUnixDateTime(view.report?.created_at_ts, t("zh-CN", "en-US"))} · {formatBytes(view.report?.bytes ?? 0)}</p>}
    {nearLimit && <p role="status" className="mt-2 text-sm">{t(
      `运行磁盘剩余 ${capacityBytes(capacity?.source_available_bytes)}，接近备份预留空间。请优先检查可清理的构建缓存。`,
      `The runtime disk has ${capacityBytes(capacity?.source_available_bytes)} left and is nearing its backup reserve. Review build caches first.`,
    )}</p>}
    {view.report?.capacity?.status === "insufficient" && <div role="status" className="mt-3 space-y-1 text-sm">
      {(view.report.capacity.destination_shortfall_bytes ?? 0) > 0 && <p>{t(`备份工作区可用 ${capacityBytes(view.report.capacity.destination_available_bytes)}，本次预计需要 ${capacityBytes(view.report.capacity.required_available_bytes)}，还差 ${capacityBytes(view.report.capacity.destination_shortfall_bytes)}。`, `The backup workspace has ${capacityBytes(view.report.capacity.destination_available_bytes)} available; this run needs ${capacityBytes(view.report.capacity.required_available_bytes)}, leaving a shortfall of ${capacityBytes(view.report.capacity.destination_shortfall_bytes)}.`)}</p>}
      {(view.report.capacity.source_shortfall_bytes ?? 0) > 0 && <p>{t(`运行磁盘可用 ${capacityBytes(view.report.capacity.source_available_bytes)}，备份期间需保留 ${capacityBytes(view.report.capacity.reserve_bytes)}。`, `The runtime disk has ${capacityBytes(view.report.capacity.source_available_bytes)} available; backups must retain ${capacityBytes(view.report.capacity.reserve_bytes)}.`)}</p>}
      <p>{t("本次备份等待空间释放，已有副本会保留。", "This run is waiting for space; existing copies are retained.")}</p>
    </div>}
    {view.report?.capacity?.status === "unavailable" && <p role="status" className="mt-2 text-sm">{t("暂时无法读取备份容量，系统会重新检查。", "Backup capacity is unavailable; the system will check again.")}</p>}
    {view.report?.capacity?.status === "ready" && view.report.capacity.projected_destination_pressure === "warning" && <p role="status" className="mt-2 text-sm">{t(`本次备份空间足够，但完成后预计仅剩 ${capacityBytes(view.report.capacity.projected_destination_available_bytes)}。建议为后续备份预留更多空间。`, `There is enough space for this backup, but only ${capacityBytes(view.report.capacity.projected_destination_available_bytes)} is expected to remain afterward. Allow more space for future backups.`)}</p>}
    {needsService && <p role="alert" className="mt-2 text-sm">
      {t("上次备份时未检测到托管服务。请管理员确认程序由系统服务启动，再检查备份状态。已有副本会保留。", "The managed service was inactive during the last backup. Ask an administrator to check that the system service started the app, then refresh the backup status. Existing copies are retained.")}
    </p>}
    {!needsService && view.report?.capacity?.current_source_covered === false && <p role="status" className="mt-2 text-sm">{t("程序已更新，现有备份对应较早版本；系统会在空闲且空间足够时补做。", "The program has been updated since the existing backup. A new copy will be created when idle and space is available.")}</p>}
    {pendingRun && !!retryTime && <p role="status" className="mt-2 text-sm">
      {retryTime * 1000 > Date.now()
        ? t("下次自动重试时间 ", "Next automatic retry at ")
        : t("已到自动重试时间，等待后台检查。计划时间 ", "The automatic retry is due. Waiting for the next background check. Scheduled for ")}
      {formatUnixDateTime(retryTime, t("zh-CN", "en-US"))}
    </p>}
    {!needsService && view.report?.backup_run?.notice_key==="backup.attention_required"&&<p role="alert" className="mt-2 text-sm">{t("自动重试未完成，请管理员检查备份空间、恢复密钥和服务器连接。已有副本会保留。","Automatic retries did not complete. Ask an administrator to check backup space, the recovery key and the server connection. Existing copies are retained.")}</p>}
    {view.report?.vault?.status==="verified_encrypted"&&<p className="mt-2 text-xs opacity-65">{t(`增量加密副本已校验，保留 ${view.report.vault.retained_versions??1} 个版本。`,`Incremental encrypted copy verified; ${view.report.vault.retained_versions??1} versions retained.`)}{view.report.vault.payload_scopes?.includes("packages")&&t(" 包含已安装技能包。"," Installed skill packages included.")}{view.report.vault.payload_scopes?.includes("models")&&t(" 包含本地模型。"," Local models included.")}{view.report.vault.payload_scopes?.includes("attachments")&&t(" 包含任务附件。"," Task attachments included.")}</p>}
    <p className="mt-2 text-xs opacity-60">{t("基础备份保留数据库、配置、运行程序与技能授权。可选的增量加密副本还能保留技能包、模型和任务附件；未选择的内容需独立保留。恢复先写入新目录并验证。", "Base checkpoints retain databases, configuration, programs and skill authorization. Optional incremental encrypted copies can also retain skill packages, models and task attachments; keep unselected content separately. Restore writes to a new directory and verifies it first.")}</p>
  </section>;
}
