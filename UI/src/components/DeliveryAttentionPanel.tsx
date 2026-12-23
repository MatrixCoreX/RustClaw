import { useCallback, useEffect, useRef, useState } from "react";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import type { ApiResponse } from "../types/api";

type DeliveryItem = {
  task_id: string;
  channel: string;
  updated_at: number;
  action: "review_binding" | "verify_receipt" | "review_result";
};

export function DeliveryAttentionPanel({ t, apiFetch, requestScope, onViewTask, onReviewBinding }: {
  t: (zh: string, en: string) => string;
  apiFetch: (path: string, init?: RequestInit) => Promise<Response>;
  requestScope: string;
  onViewTask: (taskId: string) => void;
  onReviewBinding?: () => void;
}) {
  const owns = useRequestOwner(requestScope);
  const fetchRef = useRef(apiFetch);
  const [items, setItems] = useState<DeliveryItem[]>();
  const [hasMore, setHasMore] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  useEffect(() => { fetchRef.current = apiFetch; }, [apiFetch]);
  const refresh = useCallback(async (signal?: AbortSignal, after?: DeliveryItem) => {
    if (!owns()) return;
    setBusy(true);
    setError(false);
    try {
      const query = after ? new URLSearchParams({
        before_ts: String(after.updated_at),
        before_task_id: after.task_id,
      }) : null;
      const res = await fetchRef.current(`/v1/tasks/delivery-attention${query ? `?${query}` : ""}`, { signal });
      const body = await readJsonApiResponse<ApiResponse<{ items: DeliveryItem[]; has_more?: boolean }>>(res);
      if (!res.ok || !body.ok || !body.data || !Array.isArray(body.data.items)) throw new Error("delivery_attention_unavailable");
      if (!owns() || signal?.aborted) return;
      const incoming = body.data.items;
      setItems(previous => {
        if (!after) return incoming;
        const seen = new Set(previous?.map(item => item.task_id));
        return [...(previous ?? []), ...incoming.filter(item => !seen.has(item.task_id))];
      });
      setHasMore(body.data.has_more === true && incoming.length > 0);
    } catch {
      if (owns() && !signal?.aborted) setError(true);
    } finally {
      if (owns() && !signal?.aborted) setBusy(false);
    }
  }, [owns]);

  useEffect(() => {
    const abort = new AbortController();
    setItems(undefined);
    setHasMore(false);
    void refresh(abort.signal);
    return () => abort.abort();
  }, [refresh]);

  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("待核对的消息投递", "Message delivery to review")}</h3>
      <button type="button" onClick={() => void refresh()} disabled={busy || !requestScope}
        className="theme-secondary-btn px-3 py-2 text-sm">{busy ? t("读取中…", "Loading…") : t("刷新", "Refresh")}</button>
    </div>
    {error && <p role="alert" className="text-sm">{t("暂时无法读取投递记录，请稍后刷新。", "Delivery records are unavailable. Try refreshing shortly.")}</p>}
    {!error && items?.length === 0 && <p className="text-sm opacity-70">{t("当前没有待核对的投递。", "No deliveries need review.")}</p>}
    {items && items.length > 0 && <ul className="divide-y divide-current/10">
      {items.map(item => <li key={item.task_id} className="space-y-2 py-3 text-sm">
        <p className="font-medium">{item.channel === "wechat" ? t("微信", "WeChat") : item.channel} · {new Date(item.updated_at * 1000).toLocaleString()}</p>
        <p className="opacity-75">{item.action === "review_binding"
          ? t("投递遇到渠道绑定问题。请核对收件账户，处理后再查看结果。", "A channel binding blocked delivery. Check the recipient account before reviewing the result.")
          : item.action === "verify_receipt"
            ? t("渠道未确认送达。请先检查原对话，再决定是否补发。", "Delivery is unconfirmed. Check the original conversation before deciding to retry.")
            : t("打开任务详情，查看投递状态及可用的补发操作。", "Open the task to see delivery status and available retry actions.")}</p>
        <div className="flex flex-wrap gap-2">
          <button type="button" className="theme-secondary-btn px-3 py-1.5" onClick={() => onViewTask(item.task_id)}>{t("查看任务", "View task")}</button>
          {item.action === "review_binding" && onReviewBinding && <button type="button" className="theme-secondary-btn px-3 py-1.5" onClick={onReviewBinding}>{t("检查渠道绑定", "Check channel binding")}</button>}
        </div>
      </li>)}
    </ul>}
    {hasMore && items && items.length > 0 && <button type="button"
      className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || !requestScope}
      onClick={() => void refresh(undefined, items[items.length - 1])}>
      {t("查看更早的投递", "Show older deliveries")}
    </button>}
  </section>;
}
