import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { UiDialogProvider } from "../components/UiDialogProvider";
import { useSkillsRuntime } from "./useSkillsRuntime";
import type { SkillsConfigResponse } from "../types/api";

const ALPHA = "switch_ui_alpha";
const BETA = "switch_ui_beta";
const LOCKED = "switch_ui_locked";
const t = (_zh: string, en: string) => en;

function configuration(switches: Record<string, boolean> = {}): SkillsConfigResponse {
  return {
    revision: "a".repeat(64),
    config_path: "configs/config.toml",
    skills_list: [ALPHA, BETA, LOCKED],
    skill_switches: { [ALPHA]: true, [BETA]: true, [LOCKED]: true, ...switches },
    managed_skills: [ALPHA, BETA, LOCKED],
    locked_skill_names: [LOCKED],
    effective_enabled_skills_preview: [ALPHA, BETA, LOCKED],
    runtime_enabled_skills: [ALPHA, BETA, LOCKED],
    restart_required: false,
  };
}

async function harness(initial = configuration(), load = true,
  store?: (path: string, init?: RequestInit) => Promise<Response>) {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let current!: ReturnType<typeof useSkillsRuntime>;
  let server = initial;
  let failSave = false;
  let readOverride: { data: unknown } | null = null;
  let saveOverride: { data: unknown } | null = null;
  const posts: Array<Record<string, unknown>> = [];
  const apiFetch = async (path: string, init?: RequestInit) => {
    if (store && path.startsWith("/v1/skills/store")) return store(path, init);
    if (path === "/v1/skills/config") {
      if (init?.method === "POST") {
        const request = JSON.parse(String(init.body)) as Record<string, unknown>;
        posts.push(request);
        if (failSave) {
          return new Response(JSON.stringify({ ok: false, data: null, error: "skill_admission_generation_changed" }), { status: 409 });
        }
        if (saveOverride) return new Response(JSON.stringify({ ok: true, data: saveOverride.data }));
        server = { ...server, skill_switches: { ...server.skill_switches, ...(request.skill_switches as Record<string, boolean>) } };
        return new Response(JSON.stringify({ ok: true, data: server }));
      }
      return new Response(JSON.stringify({ ok: true, data: readOverride ? readOverride.data : server }));
    }
    if (path === "/v1/skills") return new Response(JSON.stringify({ ok: true, data: { skills: [], skill_items: [] } }));
    throw new Error(`unexpected fixture request: ${path}`);
  };
  function Probe() { current = useSkillsRuntime({ apiFetch, t, requestScope: "fixture" }); return null; }
  let renderer!: ReactTestRenderer;
  await act(async () => { renderer = create(React.createElement(UiDialogProvider, null, React.createElement(Probe))); });
  if (load) await act(async () => { await current.fetchSkillsConfig(); });
  return {
    get current() { return current; }, posts,
    failSave() { failSave = true; },
    overrideRead(data: unknown) { readOverride = { data }; },
    overrideSave(data: unknown) { saveOverride = { data }; },
    async refresh() { await act(async () => { await current.fetchSkillsConfig(); }); },
    async saveTwice() { await act(async () => { await Promise.all([current.saveSkillSwitches(), current.saveSkillSwitches()]); }); },
    async toggle(name: string, enabled: boolean) { await act(async () => { current.toggleSkillEnabled(name, enabled); }); },
    async save() { await act(async () => { await current.saveSkillSwitches(); }); },
    async dispose() { await act(async () => { renderer.unmount(); }); },
  };
}

test("locked display normalization is not an unsaved user change", async () => {
  const h = await harness(configuration({ [LOCKED]: false }));
  try {
    assert.equal(h.current.configuredEnabledSkills.has(LOCKED), true);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, false);
  } finally { await h.dispose(); }
});

test("saving without an intentional edit sends no mutation request", async () => {
  const h = await harness();
  try {
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, false);
    await h.save();
    assert.equal(h.posts.length, 0);
    assert.equal(h.current.skillSwitchSaving, false);
  } finally { await h.dispose(); }
});

test("one changed switch does not resend unrelated or locked values", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    await h.save();
    assert.equal(h.posts.length, 1);
    assert.deepEqual(h.posts[0].skill_switches, { [ALPHA]: false });
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), false);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, false);
  } finally { await h.dispose(); }
});

test("reenabling a persisted override sends explicit true even when the draft removes its key", async () => {
  const h = await harness(configuration({ [ALPHA]: false }));
  try {
    await h.toggle(ALPHA, true);
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), true);
    await h.save();
    assert.deepEqual(h.posts[0].skill_switches, { [ALPHA]: true });
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), true);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, false);
  } finally { await h.dispose(); }
});

test("successful runtime updates do not claim startup TOML was rewritten", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    await h.save();
    assert.ok(h.current.skillSwitchSaveMessage);
    assert.equal(h.current.skillSwitchSaveMessage.includes("config.toml"), false);
  } finally { await h.dispose(); }
});

test("a failed update keeps the unsaved intent and never reports success or retries", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    h.failSave();
    await h.save();
    assert.equal(h.posts.length, 1);
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), false);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    assert.equal(h.current.skillSwitchSaveMessage, null);
    assert.ok(h.current.skillsConfigError);
    assert.equal(h.current.skillSwitchSaving, false);
  } finally { await h.dispose(); }
});

test("duplicate save callbacks in the same render issue only one mutation", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    await h.saveTwice();
    assert.equal(h.posts.length, 1);
    assert.equal(h.current.skillSwitchSaving, false);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, false);
  } finally { await h.dispose(); }
});

test("saving before the settings are loaded issues no mutation", async () => {
  const h = await harness(configuration(), false);
  try {
    await h.save();
    assert.equal(h.posts.length, 0);
    assert.equal(h.current.skillSwitchSaveMessage, null);
    assert.ok(h.current.skillsConfigError);
  } finally { await h.dispose(); }
});

test("a malformed success response retains the edit without a restart dialog or success message", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    h.overrideSave({ skill_switches: { [ALPHA]: false } });
    await h.save();
    assert.equal(h.posts.length, 1);
    assert.equal(h.current.skillSwitchSaveMessage, null);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    assert.ok(h.current.skillsConfigError);
    assert.equal(h.current.skillSwitchSaving, false);
  } finally { await h.dispose(); }
});

test("an unapplied success acknowledgement retains the edit and explains the next action", async () => {
  const h = await harness();
  try {
    await h.toggle(ALPHA, false);
    h.overrideSave(configuration());
    await h.save();
    assert.equal(h.posts.length, 1);
    assert.equal(h.current.skillSwitchSaveMessage, null);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), false);
    assert.match(h.current.skillsConfigError ?? "", /not applied/);
  } finally { await h.dispose(); }
});

test("malformed configuration reads do not replace an established baseline or pending intent", async () => {
  const h = await harness();
  try {
    const baseline = h.current.skillsConfigData;
    await h.toggle(ALPHA, false);
    h.overrideRead({ ...configuration(), skill_switches: { [ALPHA]: "false" } });
    await h.refresh();
    assert.equal(h.current.skillsConfigData, baseline);
    assert.equal(h.current.configuredEnabledSkills.has(ALPHA), false);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    assert.ok(h.current.skillsConfigError);
    h.overrideRead({ ...configuration(), locked_skill_names: {} });
    await h.refresh();
    assert.equal(h.current.skillsConfigData, baseline);
    assert.equal(h.current.hasUnsavedSkillSwitchChanges, true);
    assert.equal(h.current.skillsConfigLoading, false);
  } finally { await h.dispose(); }
});

function catalogResponse(data: unknown) {
  return new Response(JSON.stringify({ ok: true, data }));
}

test("superseded catalog responses never replace the latest search", async () => {
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  let oldSignal: AbortSignal | null | undefined;
  let count = 0;
  const h = await harness(configuration(), false, async (path, init) => {
    count++;
    const query = new URLSearchParams(path.split("?")[1]).get("q");
    if (query === "old") {
      oldSignal = init?.signal;
      await blocked;
    }
    return catalogResponse({ items: [], query });
  });
  try {
    await act(async () => {
      const old = h.current.fetchSkillStore(true, 1, "old");
      const latest = h.current.fetchSkillStore(true, 1, "latest");
      const duplicate = h.current.fetchSkillStore(true, 1, "latest");
      release();
      await Promise.all([latest, old, duplicate]);
    });
    assert.equal(oldSignal?.aborted, true);
    assert.equal(count, 2);
    assert.equal(h.current.skillStoreData?.query, "latest");
  } finally { release(); await h.dispose(); }
});

test("catalog polls one operation without overlapping and refreshes on completion", async () => {
  let tick!: () => void;
  const page = Object.assign(new EventTarget(), { visibilityState: "hidden", documentElement: { lang: "en" } });
  const prior = ["window", "document"].map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)] as const);
  Object.defineProperty(globalThis, "document", { configurable: true, value: page });
  Object.defineProperty(globalThis, "window", { configurable: true, value: {
    setInterval(fn: () => void) { tick = fn; return 1; }, clearInterval() {},
  } });
  let lists = 0;
  let polls = 0;
  let finish = false;
  let release!: () => void;
  const blocked = new Promise<void>((resolve) => { release = resolve; });
  const op = { operation_id: "op-1", skill_name: "fixture", action: "install" };
  const h = await harness(configuration(), false, async (path) => {
    if (path === "/v1/skills/store/operations/op-1") {
      polls++;
      await blocked;
      return catalogResponse({ operation: { ...op, status: finish ? "success" : "running" } });
    }
    lists++;
    return catalogResponse({
      items: [{ name: op.skill_name, installed: finish }],
      active_operation: finish ? null : { ...op, status: "queued" },
      recent_operations: finish ? [{ ...op, status: "success" }] : [],
    });
  });
  try {
    await act(async () => { await h.current.fetchSkillStore(true); });
    tick();
    assert.equal(polls, 0);
    page.visibilityState = "visible";
    await act(async () => {
      tick(); tick(); page.dispatchEvent(new Event("visibilitychange"));
      release();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(polls, 1);
    assert.equal(lists, 1);
    assert.equal(h.current.skillStoreData?.active_operation?.status, "running");
    finish = true;
    await act(async () => {
      tick();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    assert.equal(polls, 2);
    assert.equal(lists, 2);
    assert.equal(h.current.skillStoreData?.active_operation, null);
    assert.equal(h.current.skillStoreData?.items[0]?.installed, true);
  } finally {
    release();
    await h.dispose();
    for (const [key, descriptor] of prior) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
});
