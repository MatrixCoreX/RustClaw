import assert from "node:assert/strict";
import test from "node:test";
import { isolationKey, isThreadIsolated, setThreadIsolation, subscribeToIsolation } from "./thread-isolation";

test("isolation follows only the same browser account and thread across restore and deletion", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  const saved = new Map<string, string>();
  const browser = Object.assign(new EventTarget(), { localStorage: {
    getItem: (key: string) => saved.get(key) ?? null,
    setItem: (key: string, value: string) => { saved.set(key, value); },
    removeItem: (key: string) => { saved.delete(key); },
  } });
  Object.defineProperty(globalThis, "window", { value: browser, configurable: true });
  let updates = 0;
  const unsubscribe = subscribeToIsolation(() => { updates++; });
  try {
    assert.equal(setThreadIsolation("", "a", true), false);
    assert.equal(setThreadIsolation("alice", "a", true), true);
    assert.equal(saved.get(isolationKey("alice", "a")), "1");
    assert.equal(isThreadIsolated("alice", "a"), true);
    assert.equal(isThreadIsolated("alice", "b"), false);
    assert.equal(isThreadIsolated("bob", "a"), false);
    assert.notEqual(isolationKey("a.b", "c"), isolationKey("a", "b.c"));
    assert.equal(setThreadIsolation("alice", "a", false), true);
    assert.equal(saved.size, 0);
    assert.equal(updates, 2);
    browser.localStorage.setItem = () => { throw new Error("quota"); };
    assert.equal(setThreadIsolation("alice", "a", true), false);
    assert.equal(isThreadIsolated("alice", "a"), true);
    assert.equal(setThreadIsolation("alice", "a", false), true);
    assert.equal(isThreadIsolated("alice", "a"), false);
  } finally {
    unsubscribe();
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
});

test("non-browser and storage-only renderers mount and unsubscribe safely", () => {
  const previous = Object.getOwnPropertyDescriptor(globalThis, "window");
  const saved = new Map<string, string>();
  let updates = 0;
  try {
    Reflect.deleteProperty(globalThis, "window");
    const close = subscribeToIsolation(() => { updates++; });
    assert.equal(isThreadIsolated("alice", "chat"), false);
    close();
    Object.defineProperty(globalThis, "window", { configurable: true, value: {
      localStorage: {
        getItem: (key: string) => saved.get(key) ?? null,
        setItem: (key: string, value: string) => { saved.set(key, value); },
        removeItem: (key: string) => { saved.delete(key); },
      },
    } });
    const unsubscribe = subscribeToIsolation(() => { updates++; });
    try {
      assert.equal(setThreadIsolation("alice", "chat", true), true);
      assert.equal(isThreadIsolated("alice", "chat"), true);
      assert.equal(updates, 1);
    } finally {
      unsubscribe();
    }
    assert.equal(setThreadIsolation("alice", "chat", false), true);
    assert.equal(updates, 1);
  } finally {
    if (previous) Object.defineProperty(globalThis, "window", previous);
    else Reflect.deleteProperty(globalThis, "window");
  }
});
