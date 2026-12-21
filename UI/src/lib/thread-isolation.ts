import { appStorageKey } from "./product-identity";

// Kept separately from the paged conversation cache. Restoring another page
// must neither lose an isolated thread nor revive a deleted conversation.
export function isolationKey(scope: string, thread: string): string {
  return scope.trim() && thread.trim()
    ? appStorageKey(`ui.threadIsolation.v1.${JSON.stringify([scope.trim(), thread])}`)
    : "";
}

const temporary = new Map<string, boolean>();
const changed = "thread-isolation-changed";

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
  window.dispatchEvent(new Event(changed));
  return !temporary.has(key);
}

export function subscribeToIsolation(refresh: () => void) {
  const onStorage = (event: StorageEvent) => {
    if (event.key === null) temporary.clear();
    else temporary.delete(event.key);
    refresh();
  };
  window.addEventListener("storage", onStorage);
  window.addEventListener(changed, refresh);
  return () => {
    window.removeEventListener("storage", onStorage);
    window.removeEventListener(changed, refresh);
  };
}
