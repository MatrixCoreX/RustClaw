import { useEffect, useState } from "react";
import { appStorageKey } from "../lib/product-identity";

const IGNORE_MS = 12 * 60 * 60_000;

const noticeKeys = {
  pressure: "monitor.storageWarningIgnoredUntil",
  "writes-paused": "monitor.storageWritePauseIgnoredUntil",
  "host-capacity": "monitor.hostStorageWarningIgnoredUntil",
} as const;

function storageKey(apiBase: string, notice: keyof typeof noticeKeys): string | null {
  try {
    const url = new URL(apiBase, window.location.href);
    return appStorageKey(`${noticeKeys[notice]}:${url.origin}${url.pathname.replace(/\/+$/, "")}`);
  } catch {
    return null;
  }
}

function readDeadline(key: string | null): number {
  if (!key) return 0;
  try {
    const deadline = Number(window.localStorage.getItem(key));
    const now = Date.now();
    return deadline > now && deadline <= now + IGNORE_MS ? deadline : 0;
  } catch {
    return 0;
  }
}

export function useStorageNoticeDismissal(apiBase: string, notice: keyof typeof noticeKeys) {
  const key = storageKey(apiBase, notice);
  const [dismissal, setDismissal] = useState(() => ({ key, deadline: readDeadline(key) }));
  const deadline = dismissal.key === key ? dismissal.deadline : readDeadline(key);

  useEffect(() => {
    if (!deadline) return;
    const timer = setTimeout(() => setDismissal({ key, deadline: 0 }), Math.max(0, deadline - Date.now()));
    return () => clearTimeout(timer);
  }, [key, deadline]);

  function ignore() {
    const until = Date.now() + IGNORE_MS;
    setDismissal({ key, deadline: until });
    if (!key) return;
    try {
      window.localStorage.setItem(key, String(until));
    } catch {
      // Keep the dismissal for this page when browser storage is unavailable.
    }
  }

  return { ignored: deadline > Date.now(), ignore };
}
