import { useState } from "react";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import { formatBytes } from "../lib/display-format";
import type { ApiResponse } from "../types/api";

interface RetentionBucket {
  namespace: "skill-invocations" | "delivery";
  review_after_days: number;
  bytes: number;
  older_bytes: number;
  unlinked_bytes: number;
  unlinked_directories: number;
  partial: boolean;
}

export function ArtifactRetentionPanel({ t, apiFetch, requestScope }: {
  t: (zh: string, en: string) => string;
  apiFetch: (path: string) => Promise<Response>;
  requestScope: string;
}) {
  const owns = useRequestOwner(requestScope);
  const [buckets, setBuckets] = useState<RetentionBucket[]>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  async function scan() {
    setBusy(true);
    setError(false);
    try {
      const response = await apiFetch("/v1/system/artifact-retention-preview");
      const body = await readJsonApiResponse<ApiResponse<{ buckets: RetentionBucket[] }>>(response);
      if (!response.ok || !body.ok || !body.data) throw new Error("artifact_preview_unavailable");
      if (owns()) setBuckets(body.data.buckets);
    } catch {
      if (owns()) { setBuckets(undefined); setError(true); }
    } finally {
      if (owns()) setBusy(false);
    }
  }

  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("任务文件归档预览", "Task file archive preview")}</h3>
      <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || !requestScope}
        onClick={() => void scan()}>{busy ? t("正在盘点…", "Reviewing files…") : t("盘点任务文件", "Review task files")}</button>
    </div>
    <p className="text-sm opacity-75">{t("盘点只读取文件大小和时间。请先核对需要归档的文件，交付结果和聊天历史由用户管理。", "The preview reads file sizes and dates. Review files before archiving. Users manage delivered results and conversations.")}</p>
    {error && <p role="alert" className="text-sm">{t("暂时无法盘点任务文件，请刷新后重试。", "Could not review task files. Refresh and try again.")}</p>}
    {buckets && <ul className="divide-y divide-current/10">
      {buckets.map(bucket => <li className="space-y-1 py-2 text-sm" key={bucket.namespace}>
        <div className="flex flex-wrap justify-between gap-2"><span>{bucket.namespace === "delivery"
          ? t("用户交付文件", "Delivered files") : t("技能执行产物", "Skill work files")}</span>
          <span>{bucket.partial && t("至少 ", "At least ")}{formatBytes(bucket.bytes)}</span></div>
        <p className="opacity-70">{t(`超过 ${bucket.review_after_days} 天的文件`, `Files older than ${bucket.review_after_days} days`)} · {formatBytes(bucket.older_bytes)}</p>
        {bucket.unlinked_directories > 0 && <p>{t(
          `${bucket.unlinked_directories} 个目录需核对任务归属，合计 ${formatBytes(bucket.unlinked_bytes)}。`,
          `${bucket.unlinked_directories} directories need an ownership check, totaling ${formatBytes(bucket.unlinked_bytes)}.`,
        )}</p>}
      </li>)}
    </ul>}
  </section>;
}
