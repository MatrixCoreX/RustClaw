import { useEffect, useState } from "react";

import { formatBytes } from "../lib/display-format";
import type { ApiResponse } from "../types/api";

interface DownloadStorage {
  schema_version: 1;
  used_bytes: number;
  file_count: number;
  partial: boolean;
}

interface Props {
  skill: string;
  refresh: number;
  apiFetch: (input: string, init?: RequestInit) => Promise<Response>;
  t: (zh: string, en: string) => string;
}

export function AippDownloadStorage({ skill, refresh, apiFetch, t }: Props) {
  const [usage, setUsage] = useState<DownloadStorage | "loading" | "unavailable">("loading");
  useEffect(() => {
    const controller = new AbortController();
    let pending = false;
    const read = async () => {
      if (pending || document.visibilityState === "hidden") return;
      pending = true;
      try {
        const response = await apiFetch(`/v1/aipps/${encodeURIComponent(skill)}/items?view=storage`, {
          signal: controller.signal,
          cache: "no-store",
        });
        const body = await response.json() as ApiResponse<DownloadStorage>;
        const data = body.data;
        if (!response.ok || !body.ok || data?.schema_version !== 1
          || !Number.isSafeInteger(data.used_bytes) || data.used_bytes < 0
          || !Number.isSafeInteger(data.file_count) || data.file_count < 0) {
          throw new Error("aipp_download_storage_invalid");
        }
        if (!controller.signal.aborted) setUsage(data);
      } catch {
        if (!controller.signal.aborted) setUsage("unavailable");
      } finally {
        pending = false;
      }
    };
    void read();
    const timer = window.setInterval(() => void read(), 30_000);
    return () => {
      controller.abort();
      window.clearInterval(timer);
    };
  }, [apiFetch, refresh, skill]);

  const value = usage === "loading" ? t("正在统计…", "Calculating…")
    : usage === "unavailable" ? t("暂不可用", "Unavailable")
      : `${usage.partial ? t("至少 ", "At least ") : ""}${formatBytes(usage.used_bytes)} · ${t(`${usage.file_count} 个文件`, `${usage.file_count} files`)}`;
  return (
    <p className="mt-2 text-sm text-white/70" title={t(
      "统计当前保留的下载文件，文件从磁盘移除后会更新。",
      "Counts retained download files and updates after files are removed from disk.",
    )}>
      <span className="mr-2 text-white/50">{t("下载文件占用", "Download storage used")}</span>
      <span className="font-medium tabular-nums text-white/85">{value}</span>
    </p>
  );
}
