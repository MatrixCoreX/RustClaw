import { useCallback, useEffect, useRef, useState } from "react";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { readJsonApiResponse } from "../lib/api-response";
import type { ApiResponse } from "../types/api";

import { recoveryHint, readReviews, reviewKey, reviewVersion, updateReviews, type DeliveryItem } from "../lib/delivery-review";

export function DeliveryAttentionPanel({ t, apiFetch, requestScope, reviewScope, onViewTask, onReviewBinding }: {
  t: (zh: string, en: string) => string;
  apiFetch: (path: string, init?: RequestInit) => Promise<Response>;
  requestScope: string;
  reviewScope: string;
  onViewTask: (taskId: string) => void;
  onReviewBinding?: () => void;
}) {
  const owns = useRequestOwner(requestScope);
  const fetchRef = useRef(apiFetch);
  const lastRead = useRef(0);
  const paged = useRef(false);
  const inFlight = useRef<AbortController | null>(null);
  const [items, setItems] = useState<DeliveryItem[]>();
  const [hasMore, setHasMore] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  const key = reviewKey(reviewScope);
  const [saving, setSaving] = useState(false);
  const [showReviewed, setShowReviewed] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const [reviews, setReviews] = useState<string[]>(() => {
    try { return key ? readReviews(localStorage.getItem(key)) : []; }
    catch { return []; }
  });
  useEffect(() => {
    function changed(event: StorageEvent) {
      if (event.key === key || event.key === null) setReviews(readReviews(event.newValue));
      if (event.key === key + ".sync" && event.newValue) {
        const mark = readReviews(event.newValue);
        if (mark.length === 2) setItems(items => items?.map(item =>
          reviewVersion(item) === mark[0] ? {...item, reviewed: mark[1] === "yes"} : item));
      }
    }
    window.addEventListener("storage", changed);
    return () => window.removeEventListener("storage", changed);
  }, [key]);
  async function mark(item: DeliveryItem, reviewed: boolean) {
    if (!key || !owns() || saving || busy) return;
    if (typeof item.reviewed === "boolean") {
      setSaving(true);
      try {
        const response = await fetchRef.current("/v1/tasks/delivery-attention", {
          method: "POST", headers: {"Content-Type":"application/json"},
          body: JSON.stringify({task_id:item.task_id, updated_at:item.updated_at, action:item.action,
            channel:item.channel, provider_rejected:!!item.provider_rejected, reviewed}),
        });
        const result = await readJsonApiResponse<ApiResponse<{saved:boolean}>>(response);
        if (!response.ok || !result.ok || !result.data?.saved) throw Error("review_not_saved");
        if (!owns()) return;
        setItems(items => items?.map(row => reviewVersion(row) === reviewVersion(item) ? {...row,reviewed} : row));
        setSaveFailed(false);
        try {
          localStorage.setItem(key + ".sync",JSON.stringify([reviewVersion(item),reviewed ? "yes" : "no"]));
        } catch { /* The saved state is authoritative even without cross-tab notifications. */ }
      } catch { if (owns()) setSaveFailed(true); }
      finally { if (owns()) setSaving(false); }
      return;
    }
    try {
      const next = updateReviews(readReviews(localStorage.getItem(key)), reviewVersion(item), reviewed);
      localStorage.setItem(key, JSON.stringify(next));
      setReviews(next);
      setSaveFailed(false);
    } catch {
      setSaveFailed(true);
    }
  }
  const visible = items?.filter(item => (item.reviewed ?? reviews.includes(reviewVersion(item))) === showReviewed);
  useEffect(() => { fetchRef.current = apiFetch; }, [apiFetch]);
  const refresh = useCallback(async (after?: DeliveryItem) => {
    if (!owns()) return;
    const controller = new AbortController();
    inFlight.current?.abort();
    inFlight.current = controller;
    const signal = controller.signal;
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
      lastRead.current = Date.now();
      paged.current = !!after;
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
      if (inFlight.current === controller) inFlight.current = null;
      if (owns() && !signal.aborted) setBusy(false);
    }
  }, [owns]);

  useEffect(() => {
    lastRead.current = 0;
    setItems(undefined);
    setHasMore(false);
    void refresh();
    return () => inFlight.current?.abort();
  }, [refresh]);

  // Check again on return from the chat app without polling or resetting pagination.
  const checkOnReturn = !showReviewed && !saving && !busy
    && visible?.some(item => item.channel === "wechat" && item.provider_rejected);
  useEffect(() => {
    if (!checkOnReturn) return;
    function recheck() {
      if (!document.hidden && !paged.current && !inFlight.current && Date.now() - lastRead.current > 30_000) void refresh();
    }
    window.addEventListener("focus", recheck);
    document.addEventListener("visibilitychange", recheck);
    return () => {
      window.removeEventListener("focus", recheck);
      document.removeEventListener("visibilitychange", recheck);
    };
  }, [checkOnReturn, refresh]);

  return <section className="theme-panel-soft space-y-3 p-4 sm:p-5">
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h3 className="font-semibold">{t("待核对的消息投递", "Message delivery to review")}</h3>
      <button type="button" onClick={() => void refresh()} disabled={busy || saving || !requestScope}
        className="theme-secondary-btn px-3 py-2 text-sm">{busy ? t("读取中…", "Loading…") : t("刷新", "Refresh")}</button>
    </div>
    {error && <p role="alert" className="text-sm">{t("暂时无法读取投递记录，请稍后刷新。", "Delivery records are unavailable. Try refreshing shortly.")}</p>}
    {key && (items?.length || reviews.length) ? <div className="flex flex-wrap items-center justify-between gap-2">
      <p className="text-xs opacity-75">{items?.some(item => item.reviewed !== undefined)
        ? t("归档保存在当前账号下。其他设备刷新后可见，消息不会重发。", "Archived for this account. Refresh other devices to sync. No messages are sent.")
        : t("归档只影响当前浏览器，不会重发消息。", "Saved in this browser only. No messages are sent.")}</p>
      <button type="button" className="theme-secondary-btn px-3 py-1.5 text-sm" onClick={() => setShowReviewed(!showReviewed)}>
        {showReviewed ? t("返回待核对", "Back to pending") : t("查看已归档", "View archived")}
      </button>
    </div> : null}
    {saveFailed && <p role="alert" className="text-sm">{t("未能保存，请刷新投递状态后重试。", "Could not save. Refresh delivery status and try again.")}</p>}
    {!error && visible?.length === 0 && <p className="text-sm opacity-70">{hasMore
      ? t("本页没有匹配的记录，可以继续查看更早的投递。", "No matches on this page. Load earlier deliveries to see more.")
      : showReviewed ? t("没有已归档的投递。", "No archived deliveries.") : t("当前没有待核对的投递。", "No deliveries need review.")}</p>}
    {visible && visible.length > 0 && <ul className="divide-y divide-current/10">
      {visible.map(item => <li key={item.task_id} className="space-y-2 py-3 text-sm">
        <p className="font-medium">{item.channel === "wechat" ? t("微信", "WeChat") : item.channel} · {new Date(item.updated_at * 1000).toLocaleString()}</p>
        {recoveryHint(item) === "review_retry" ? <div role="status" className="space-y-1">
          <p className="font-medium">{t("微信会话已更新，可以核对补发", "WeChat context updated. Review retry options")}</p>
          <p className="opacity-80">{t("上次通知未被接收。请核对原结果，确认后才会补发。", "WeChat rejected the notification. Review the result before confirming a retry.")}</p>
        </div> : recoveryHint(item) === "result_only" ? <p className="opacity-80">
          {t("微信未接收这条通知。当前无法直接补发，可以打开原任务查看结果。", "WeChat declined the notification. Retry is unavailable. Open the original task to view its result.")}
        </p> : recoveryHint(item) === "refresh_context" ? <p className="opacity-80">
          {t("请在原微信对话发一条新消息，再回来刷新。原任务结果已保留。", "Send a message in the original WeChat conversation and refresh here. The task result is available.")}
        </p> : <p className="opacity-75">{item.provider_rejected
          ? t("渠道未接收这条消息。请打开任务查看结果及可用操作。", "The channel did not accept this message. Open the task for results and available actions.")
          : item.action === "review_binding"
          ? t("投递遇到渠道绑定问题。请核对收件账户，处理后再查看结果。", "A channel binding blocked delivery. Check the recipient account before reviewing the result.")
          : item.action === "verify_receipt"
            ? t("渠道未确认送达。请先检查原对话，再决定是否补发。", "Delivery is unconfirmed. Check the original conversation before deciding to retry.")
            : t("打开任务详情，查看投递状态及可用的补发操作。", "Open the task to see delivery status and available retry actions.")}</p>}
        {!recoveryHint(item) && item.channel === "wechat" && item.provider_rejected && <p>{t("可先在原微信对话中发一条消息，更新会话后再查看任务。", "Send a message in the original WeChat conversation to refresh its context, then review the task.")}</p>}
        <div className="flex flex-wrap gap-2">
          <button type="button" className="theme-secondary-btn px-3 py-1.5" onClick={() => onViewTask(item.task_id)}>{
            recoveryHint(item) === "review_retry" ? t("查看补发选项", "Review retry options")
              : recoveryHint(item) === "result_only" ? t("查看原结果", "View original result")
              : t("查看任务", "View task")
          }</button>
          {key && <button type="button" className="theme-secondary-btn px-3 py-1.5" disabled={saving || busy} onClick={() => void mark(item, !showReviewed)}>
            {showReviewed ? t("移回待核对", "Move to pending") : t("已核对，归档", "Reviewed, archive")}
          </button>}
          {item.action === "review_binding" && onReviewBinding && <button type="button" className="theme-secondary-btn px-3 py-1.5" onClick={onReviewBinding}>{t("检查渠道绑定", "Check channel binding")}</button>}
        </div>
      </li>)}
    </ul>}
    {hasMore && items && items.length > 0 && <button type="button"
      className="theme-secondary-btn px-3 py-2 text-sm" disabled={busy || saving || !requestScope}
      onClick={() => void refresh(items[items.length - 1])}>
      {t("查看更早的投递", "Show older deliveries")}
    </button>}
  </section>;
}
