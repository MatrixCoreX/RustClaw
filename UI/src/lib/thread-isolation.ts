import { appStorageKey } from "./product-identity";

// Kept separately from the paged conversation cache. Restoring another page
// must neither lose an isolated thread nor revive a deleted conversation.
export function isolationKey(scope: string, thread: string): string {
  return scope.trim() && thread.trim()
    ? appStorageKey(`ui.threadIsolation.v1.${JSON.stringify([scope.trim(), thread])}`)
    : "";
}

const temporary = new Map<string, boolean>();
const subscribers = new Set<() => void>();

export function isThreadIsolated(scope: string, thread: string): boolean {
  const key = isolationKey(scope, thread);
  if (!key || typeof window === "undefined") return false;
  const fallback = temporary.get(key);
  if (fallback !== undefined) return fallback;
  try {
    return window.localStorage.getItem(key) === "1";
  } catch {
    return false;
  }
}

export function setThreadIsolation(scope: string, thread: string, isolated: boolean): boolean {
  const key = isolationKey(scope, thread);
  if (!key || typeof window === "undefined") return false;
  try {
    if (isolated) window.localStorage.setItem(key, "1");
    else window.localStorage.removeItem(key);
    temporary.delete(key);
  } catch {
    temporary.set(key, isolated);
  }
  for (const notify of subscribers) notify();
  return !temporary.has(key);
}

export function subscribeToIsolation(refresh: () => void) {
  // Some renderers provide storage without a DOM event target. Keep local
  // notifications independent of the optional cross-tab event subscription.
  if (typeof window === "undefined") return () => {};
  const host = window;
  const canListen = typeof host.addEventListener === "function" &&
    typeof host.removeEventListener === "function";
  const onStorage = (event: StorageEvent) => {
    if (event.key === null) temporary.clear();
    else temporary.delete(event.key);
    refresh();
  };
  subscribers.add(refresh);
  if (canListen) host.addEventListener("storage", onStorage);
  return () => {
    subscribers.delete(refresh);
    if (canListen) host.removeEventListener("storage", onStorage);
  };
}
