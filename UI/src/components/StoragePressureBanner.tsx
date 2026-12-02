import { TriangleAlert } from "lucide-react";
import { useStorageNoticeDismissal } from "../hooks/useStorageNoticeDismissal";
import type { HealthResponse } from "../types/api";

export function StoragePressureBanner({ apiBase, pressure, t }: {
  apiBase: string;
  pressure: HealthResponse["storage_pressure"];
  t: (zh: string, en: string) => string;
}) {
  const { ignored, ignore } = useStorageNoticeDismissal(apiBase,
    pressure?.write_admission === false ? "writes-paused" : "pressure");
  if (!pressure || pressure.state === "normal" || ignored) return null;

  const temporaryQuotaExceeded = pressure.volumes.some(
    (volume) => volume.role === "temporary" && volume.error_code === "storage_quota_exceeded",
  );

  return (
    <div className="theme-storage-warning">
      <TriangleAlert className="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-4 gap-y-2">
        <p role="status" className="min-w-0 flex-1 basis-64">
          {temporaryQuotaExceeded
            ? t("临时目录已达到用户存储配额，已暂停新的文件写入。请清理临时文件后重试。", "The temporary directory has reached your storage quota. Free temporary space before retrying.")
            : pressure.write_admission
            ? t("磁盘可用空间偏低，请清理旧文件或扩容。", "Disk space is low. Remove old files or expand storage.")
            : t("磁盘空间不足或状态暂时无法确认，已暂停新的文件写入。请释放空间后重试。", "New file writes are paused because storage is full or its status is unavailable. Free space and retry.")}
        </p>
        <button type="button" className="theme-storage-warning-dismiss" onClick={ignore}
          title={t("忽略此提示 12 小时", "Ignore this notice for 12 hours")}>
          {t("忽略", "Ignore")}
        </button>
      </div>
    </div>
  );
}
