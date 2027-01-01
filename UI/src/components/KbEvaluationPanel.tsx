import { useEffect, useRef, useState } from "react";
import { readJsonApiResponse } from "../lib/api-response";
import { buildKbTaskBody, kbPayload, kbSearchRows, kbTaskIsTerminal, type KbIdentity } from "../lib/kb-maintenance";
import { appStorageKey } from "../lib/product-identity";
import { newRequestUuid } from "../lib/request-id";
import type { ApiResponse, SubmitTaskResponse, TaskQueryResponse } from "../types/api";

type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
type Translate = (zh: string, en: string) => string;
type Check = { id: string; question: string; expected: string };
type Evaluation = { check: Check; status: "matched" | "no_source" | "other_source" | "unavailable"; sources: string[] };
const MAX_CHECKS = 10;

const newCheck = (): Check => ({ id: newRequestUuid(), question: "", expected: "" });

function savedChecks(key: string): Check[] {
  try {
    const decoded: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    if (!Array.isArray(decoded)) return [];
    return decoded.filter((item): item is Check => item != null && typeof item.id === "string"
      && typeof item.question === "string" && item.question.length <= 500
      && typeof item.expected === "string" && item.expected.length <= 2_048);
  } catch {
    return [];
  }
}

async function readResponse<T>(fetcher: ApiFetch, path: string, request: RequestInit) {
  const response = await fetcher(path, request);
  const body = await readJsonApiResponse<ApiResponse<T>>(response);
  if (!response.ok || !body.ok || !body.data) throw new Error("kb_evaluation_unavailable");
  return body.data;
}

async function runEvaluation(check: Check, namespace: string, apiFetch: ApiFetch, identity: KbIdentity, signal: AbortSignal): Promise<Evaluation> {
  const submitted = await readResponse<SubmitTaskResponse>(apiFetch, "/v1/tasks", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(buildKbTaskBody({ action: "search", namespace, query: check.question, top_k: 5 }, identity)),
    signal,
  });
  if (typeof submitted.task_id !== "string" || !submitted.task_id) throw new Error("kb_evaluation_task_missing");
  const route = `/v1/tasks/${encodeURIComponent(submitted.task_id)}`;
  const deadline = Date.now() + 45_000;
  while (Date.now() < deadline) {
    signal.throwIfAborted();
    const task = await readResponse<TaskQueryResponse>(apiFetch, route, { signal });
    if (kbTaskIsTerminal(task)) {
      const payload = kbPayload(task.result_json);
      const hits = kbSearchRows(payload);
      if (task.status !== "succeeded" || payload?.status !== "ok" || !Array.isArray(payload.hits) || hits.length !== payload.hits.length) {
        throw new Error("kb_evaluation_result_invalid");
      }
      const locations = hits.flatMap(hit => typeof hit.location.path === "string" ? [hit.location.path] : []);
      const sources = [...new Set(hits.map(hit => typeof hit.location.path === "string" ? hit.location.path : hit.sourceRef).filter(Boolean))];
      const matched = check.expected
        ? locations.includes(check.expected) || hits.some(hit => hit.sourceRef === check.expected)
        : hits.length === 0;
      return { check, status: matched ? "matched" : hits.length ? "other_source" : "no_source", sources };
    }
    await new Promise<void>(resolve => setTimeout(resolve, 900));
  }
  throw new Error("kb_evaluation_timeout");
}

export function KbEvaluationPanel({ namespace, scope, apiFetch, identity, t }: {
  namespace: string;
  scope: string;
  apiFetch: ApiFetch;
  identity: KbIdentity;
  t: Translate;
}) {
  const key = appStorageKey(`ui.kb-evaluation.v1.${JSON.stringify([scope, namespace])}`);
  const [checks, setChecks] = useState(() => {
    const saved = savedChecks(key);
    return saved.length ? saved : [newCheck()];
  });
  const [results, setResults] = useState<Evaluation[]>([]);
  const [busy, setBusy] = useState(false);
  const [saveStatus, setSaveStatus] = useState<"saved" | "error" | null>(null);
  const running = useRef<AbortController | null>(null);
  useEffect(() => () => { running.current?.abort(); }, []);
  const ready = checks.map(check => ({ ...check, question: check.question.trim(), expected: check.expected.trim() }))
    .filter(check => check.question);

  function update(id: string, change: Partial<Pick<Check, "question" | "expected">>) {
    setChecks(previous => previous.map(check => check.id === id ? { ...check, ...change } : check));
    setSaveStatus(null);
    setResults([]);
  }

  async function evaluate() {
    if (running.current || ready.length > MAX_CHECKS) return;
    const controller = new AbortController();
    running.current = controller;
    setBusy(true);
    setResults([]);
    try {
      for (const check of ready) {
        if (controller.signal.aborted) return;
        const result = await runEvaluation(check, namespace, apiFetch, identity, controller.signal)
          .catch((): Evaluation => ({ check, status: "unavailable", sources: [] }));
        if (!controller.signal.aborted) setResults(previous => [...previous, result]);
      }
    } finally {
      running.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  const stateLabels = {
    matched: t("符合预期", "Matches expectation"), no_source: t("没有检索到资料", "No sources found"),
    other_source: t("检索来源与预期不同", "Sources differ from expectation"), unavailable: t("本题未完成", "Check did not complete"),
  };
  return <details className="mt-4 rounded-xl border border-current/15 p-4 text-sm">
    <summary className="cursor-pointer font-semibold">{t("验收检索结果", "Check retrieval results")}</summary>
    <p className="my-2 opacity-75">{t(
      "用常见问题检查前五条检索结果。填写文档路径或来源标识，留空表示预期没有可用资料。问题保存在此浏览器。",
      "Check the top five search results for common questions. Enter a document path or source reference, or leave it blank to expect no results. Questions are saved in this browser.",
    )}</p>
    <fieldset disabled={busy} className="space-y-3">
      {checks.map(check => <div key={check.id} className="grid items-end gap-2 sm:grid-cols-[1fr_1fr_auto]">
        <label>{t("问题", "Question")}
          <input className="theme-input mt-1 w-full" maxLength={500} value={check.question} onChange={event => update(check.id, { question: event.target.value })} />
        </label>
        <label>{t("预期来源", "Expected source")}
          <input className="theme-input mt-1 w-full" maxLength={2_048} value={check.expected} onChange={event => update(check.id, { expected: event.target.value })} />
        </label>
        <button type="button" className="theme-secondary-btn px-3 py-2" disabled={checks.length === 1}
          onClick={() => { setChecks(previous => previous.filter(item => item.id !== check.id)); setSaveStatus(null); setResults([]); }}>
          {t("移除", "Remove")}
        </button>
      </div>)}
      <div className="flex flex-wrap gap-2">
        <button type="button" className="theme-secondary-btn px-3 py-2" disabled={checks.length >= MAX_CHECKS}
          onClick={() => setChecks(previous => [...previous, newCheck()])}>{t("添加问题", "Add question")}</button>
        <button type="button" className="theme-secondary-btn px-3 py-2" onClick={() => {
          try { localStorage.setItem(key, JSON.stringify(ready)); setSaveStatus("saved"); }
          catch { setSaveStatus("error"); }
        }}>{t("保存问题", "Save questions")}</button>
        <button type="button" className="theme-accent-btn px-3 py-2" disabled={!ready.length || ready.length > MAX_CHECKS}
          onClick={() => void evaluate()}>{t("运行验收", "Run checks")}</button>
      </div>
    </fieldset>
    {ready.length > MAX_CHECKS && <p role="status" className="mt-2">
      {t(`当前有 ${ready.length} 个问题。可全部保存，每次最多验收 ${MAX_CHECKS} 个。请先减少本次问题数量。`,
        `All ${ready.length} questions can be saved. Reduce this run to ${MAX_CHECKS} questions or fewer.`)}
    </p>}
    {saveStatus && <p role={saveStatus === "error" ? "alert" : "status"} className="mt-2">
      {saveStatus === "saved" ? t("已保存。", "Saved.") : t("浏览器无法保存问题。", "The browser could not save these questions.")}
    </p>}
    {busy && <div className="mt-2 flex items-center gap-2">
      <span role="status">{t(`正在验收，已检查 ${results.length}/${ready.length} 题`, `Checking, ${results.length}/${ready.length} complete`)}</span>
      <button type="button" className="theme-secondary-btn px-3 py-1" onClick={() => { running.current?.abort(); setBusy(false); }}>
        {t("停止剩余检查", "Stop remaining checks")}
      </button>
    </div>}
    {results.length > 0 && <ul className="mt-3 divide-y divide-current/10">
      {results.map(result => <li key={result.check.id} className="space-y-1 break-words py-2">
        <p>{result.check.question} · {stateLabels[result.status]}</p>
        {result.sources.length > 0 && <p className="opacity-75">{result.sources.join(" · ")}</p>}
      </li>)}
    </ul>}
  </details>;
}
