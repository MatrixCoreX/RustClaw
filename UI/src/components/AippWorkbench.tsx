import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { appStorageKey } from "../lib/product-identity";
import { newRequestUuid } from "../lib/request-id";
import { uploadTaskAttachments } from "../lib/task-attachment-upload";
import { useRequestOwner } from "../hooks/useRequestOwner";
import type { AippCatalogItem, AippTaskActivityItem, AippWorkbenchField, ApiResponse } from "../types/api";
import { AippWorkbenchResult, type AippWorkbenchJob } from "./AippWorkbenchResult";

type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
type Translate = (zh: string, en: string) => string;
type WorkbenchPage = { schema_version: 1; items: AippWorkbenchJob[]; next_cursor: number | null };
const ATTACHMENT_LIMIT = 20 * 1024 * 1024;
const TEXT_LIMIT = 24_000;

export const workbenchCopy = (copy: Record<string, string>, locale: string) => copy[locale] || copy.en || "";
const fieldLength = (field: AippWorkbenchField) => field.multiline ? TEXT_LIMIT : 400;

async function readBody<T>(response: Response): Promise<T> {
  const body = await response.json() as ApiResponse<T>;
  if (!response.ok || !body.ok || body.data == null) throw new Error(body.error || "aipp_workbench_unavailable");
  return body.data;
}

function localPreferences(key: string): Record<string, string> {
  try {
    return JSON.parse(window.localStorage.getItem(key) || "{}") as Record<string, string>;
  } catch {
    return {};
  }
}

function fieldPreference(values: Record<string, string>, field: AippWorkbenchField): string {
  const saved = field.remember ? values?.[field.name] : undefined;
  return typeof saved === "string" && saved.length <= fieldLength(field) ? saved : field.default || "";
}

function active(job: AippWorkbenchJob) {
  return job.status === "queued" || job.status === "running";
}

export function AippWorkbench({ app, scope, lang, t, apiFetch, sources, renderArtifacts }: {
  app: AippCatalogItem;
  scope: string;
  lang: "zh" | "en";
  t: Translate;
  apiFetch: ApiFetch;
  sources: AippTaskActivityItem[];
  renderArtifacts: (job: AippWorkbenchJob) => ReactNode;
}) {
  const form = app.workbench!;
  const endpoint = "/v1/aipps/" + encodeURIComponent(app.skill_name) + "/workbench";
  const isCurrent = useRequestOwner(scope);
  const fetchRef = useRef(apiFetch);
  fetchRef.current = apiFetch;
  const storageKey = appStorageKey("aipp.workbench.preferences.v1." + JSON.stringify([scope, app.skill_name]));
  const [fields, setFields] = useState(() => {
    const prefs = localPreferences(storageKey);
    return Object.fromEntries(form.fields.map((field) => [field.name, fieldPreference(prefs, field)]));
  });
  const [attachment, setAttachment] = useState<File | null>(null);
  const [jobs, setJobs] = useState<AippWorkbenchJob[]>([]);
  const [nextCursor, setNextCursor] = useState<number | null>(null);
  const [submitError, setSubmitError] = useState("");
  const [historyError, setHistoryError] = useState(false);
  const [busy, setBusy] = useState(false);
  const [fetchingSource, setFetchingSource] = useState(false);
  const [revision, refresh] = useState(0);
  const [acceptedId, setAcceptedId] = useState<string | null>(null);
  const pending = useRef<AbortController | null>(null);
  const retryKey = useRef<string | null>(null);
  const firstPage = useRef(true);
  const pageRequest = useRef<AbortController | null>(null);

  useEffect(() => () => {
    pending.current?.abort();
    pageRequest.current?.abort();
  }, []);

  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const poll = async () => {
      if (!firstPage.current || document.visibilityState === "hidden") {
        if (!controller.signal.aborted) timer = setTimeout(poll, 4_000);
        return;
      }
      let hasActive = false;
      try {
        const page = await readBody<WorkbenchPage>(await fetchRef.current(endpoint, { signal: controller.signal }));
        if (!controller.signal.aborted && firstPage.current && isCurrent()) {
          setJobs(page.items);
          setNextCursor(page.next_cursor);
          setHistoryError(false);
          hasActive = page.items.some(active);
        }
      } catch {
        if (!controller.signal.aborted && isCurrent()) setHistoryError(true);
      } finally {
        if (!controller.signal.aborted) timer = setTimeout(poll, hasActive ? 2_000 : 10_000);
      }
    };
    void poll();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [endpoint, isCurrent, revision]);

  const setValue = (name: string, value: string) => {
    retryKey.current = null;
    setFields((previous) => ({ ...previous, [name]: value }));
  };
  const submit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (pending.current || !isCurrent()) return;
    if (attachment && attachment.size > ATTACHMENT_LIMIT) {
      setSubmitError("aipp_workbench_attachment_too_large");
      return;
    }
    const controller = new AbortController();
    pending.current = controller;
    setBusy(true);
    setSubmitError("");
    const id = retryKey.current || newRequestUuid();
    retryKey.current = id;
    try {
      let uploaded;
      if (attachment) {
        const kind = attachment.type.startsWith("image/") ? "image" : "file";
        [uploaded] = await uploadTaskAttachments(fetchRef.current, id, [{
          name: attachment.name, file: attachment, kind, mimeType: attachment.type, size: attachment.size,
        }], controller.signal);
      }
      const response = await fetchRef.current(endpoint, {
        method: "POST", headers: { "Content-Type": "application/json" }, signal: controller.signal,
        body: JSON.stringify({
          request_id: id, package_version: app.package_version, locale: lang, fields, attachment: uploaded,
        }),
      });
      const job = await readBody<{ task_id: string }>(response);
      if (controller.signal.aborted || !isCurrent()) return;
      setAcceptedId(job.task_id);
      retryKey.current = null;
      const retained = form.fields.filter((field) => field.remember);
      if (retained.length) {
        try {
          window.localStorage.setItem(storageKey, JSON.stringify(Object.fromEntries(retained.map((field) => [field.name, fields[field.name]]))));
        } catch { /* Submission and history do not rely on browser preferences. */ }
      }
      firstPage.current = true;
      refresh((value) => value + 1);
    } catch (error) {
      if (!controller.signal.aborted && isCurrent()) setSubmitError(error instanceof Error ? error.message : "aipp_workbench_unavailable");
    } finally {
      if (pending.current === controller) pending.current = null;
      if (!controller.signal.aborted && isCurrent()) setBusy(false);
    }
  };

  const openOlder = async () => {
    if (nextCursor == null || pageRequest.current) return;
    firstPage.current = false;
    const controller = new AbortController();
    pageRequest.current = controller;
    try {
      const page = await readBody<WorkbenchPage>(await fetchRef.current(endpoint + "?before=" + nextCursor, { signal: controller.signal }));
      if (isCurrent() && !controller.signal.aborted && !firstPage.current) {
        setJobs(page.items);
        setNextCursor(page.next_cursor);
        setHistoryError(false);
      }
    } catch {
      if (isCurrent() && !controller.signal.aborted) setHistoryError(true);
    } finally {
      if (pageRequest.current === controller) pageRequest.current = null;
    }
  };

  const sourceField = form.use_text_artifacts ? form.fields.find((field) => field.multiline) : undefined;
  const textSources = sourceField ? sources.flatMap((task) => task.artifacts
    .filter((artifact) => artifact.mime_type.split(";")[0] === "text/plain" &&
      artifact.size_bytes != null && artifact.size_bytes <= TEXT_LIMIT * 4 &&
      artifact.download_url.startsWith("/v1/tasks/" + encodeURIComponent(task.task_id) + "/artifacts/"))
    .map((artifact) => ({ artifact, task }))) : [];
  const loadSource = async (index: number) => {
    if (!sourceField || !textSources[index] || pending.current) return;
    const controller = new AbortController();
    pending.current = controller;
    setFetchingSource(true);
    setSubmitError("");
    try {
      const response = await fetchRef.current(textSources[index].artifact.download_url, { signal: controller.signal });
      if (!response.ok) throw new Error("aipp_workbench_source_unavailable");
      const source = await response.text();
      if (!source.trim() || source.length > TEXT_LIMIT) throw new Error("aipp_workbench_source_size");
      if (isCurrent() && !controller.signal.aborted) setValue(sourceField.name, source);
    } catch (error) {
      if (isCurrent() && !controller.signal.aborted) setSubmitError(error instanceof Error ? error.message : "aipp_workbench_source_unavailable");
    } finally {
      if (pending.current === controller) pending.current = null;
      if (isCurrent() && !controller.signal.aborted) setFetchingSource(false);
    }
  };

  const message = (code: string) => ({
    aipp_package_changed: t("应用已更新。请重新打开应用后再试。", "This app has changed. Reopen it and try again."),
    aipp_workbench_source_size: t("原文为空或超过长度限制。可以粘贴需要分析的片段。", "The source is empty or too long. Paste a passage to analyze."),
    aipp_workbench_attachment_too_large: t("文件超过 20 MB，请换一个较小的文件。", "Choose a file smaller than 20 MB."),
    aipp_workbench_attachment_invalid: t("请上传页面列出的文件格式。", "Choose one of the listed file formats."),
    aipp_workbench_input_missing: t("请填写标记为必填的字段。", "Fill in the required fields."),
  })[code] || t("操作未完成，请检查输入后重试。", "This operation did not complete. Check your input and try again.");

  return <div className="space-y-5">
    <form onSubmit={(event) => void submit(event)} className="theme-panel-soft space-y-4 p-4">
      {textSources.length > 0 ? <label className="grid gap-1 text-sm">
        {t("从下载记录选正文或转写文本", "Choose an article or transcript from downloads")}
        <select className="theme-input p-2" value="" disabled={busy || fetchingSource}
          onChange={(event) => { if (event.target.value) void loadSource(Number(event.target.value)); }}>
          <option value="">{fetchingSource ? t("正在读取…", "Reading…") : t("选择文本文件", "Select a text file")}</option>
          {textSources.map(({ task, artifact }, index) => <option key={task.task_id + artifact.id} value={index}>{artifact.filename}</option>)}
        </select>
      </label> : null}
      <div className="grid gap-3 sm:grid-cols-2">
        {form.fields.map((field) => {
          const bindings = {
            value: fields[field.name] || "", required: field.required, disabled: busy || fetchingSource,
            onChange: (event: React.ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) => setValue(field.name, event.target.value),
            className: "theme-input w-full p-2",
          };
          return <label key={field.name} className={"grid min-w-0 gap-1 text-sm" + (field.multiline ? " sm:col-span-2" : "")}>
            {workbenchCopy(field.labels, lang)}
            {field.options ? <select {...bindings}>
              {!field.default && <option value="">{t("请选择", "Select an option")}</option>}
              {Object.entries(field.options).map(([key, labels]) => <option key={key} value={key}>{workbenchCopy(labels, lang)}</option>)}
            </select> : field.multiline ? <textarea {...bindings} rows={5} maxLength={fieldLength(field)} /> : <input {...bindings} maxLength={fieldLength(field)} />}
          </label>;
        })}
        {form.attachment_extensions?.length ? <label className="grid gap-1 text-sm sm:col-span-2">
          {form.attachment_required ? t("上传文件", "Upload a file") : t("参考图片（可选）", "Reference image (optional)")}
          <input type="file" className="theme-input p-2" required={form.attachment_required} disabled={busy}
            accept={form.attachment_extensions.map((ext) => "." + ext).join(",")}
            onChange={(event) => { retryKey.current = null; setAttachment(event.target.files?.[0] || null); }} />
          <span className="text-xs text-[var(--theme-text-muted)]">{form.attachment_extensions.join(", ")} · 20 MB</span>
        </label> : null}
      </div>
      <button type="submit" disabled={busy || fetchingSource} className="theme-accent-btn px-4 py-2 text-sm">
        {busy ? t("正在提交…", "Submitting…") : workbenchCopy(form.labels, lang)}
      </button>
      {submitError ? <p role="alert" className="text-sm">{message(submitError)}</p> : null}
      {acceptedId && !jobs.some((job) => job.task_id === acceptedId) ? <p role="status" className="text-sm">{t("任务已提交，正在读取状态。", "Submitted. Checking task status.")}</p> : null}
    </form>
    <section className="space-y-3">
      <header className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="font-semibold">{t("处理记录", "Activity")}</h3>
        <button type="button" className="theme-secondary-btn px-3 py-1.5 text-sm" onClick={() => {
          firstPage.current = true;
          pageRequest.current?.abort();
          refresh((value) => value + 1);
        }}>{t("最新记录", "Latest activity")}</button>
      </header>
      {historyError ? <p role="alert" className="text-sm">{t("记录读取失败，请刷新。", "Could not read the activity. Refresh to retry.")}</p> : null}
      {!jobs.length && !historyError ? <p className="text-sm text-[var(--theme-text-muted)]">{t("完成一次任务后，结果会保存在这里。", "Completed results will appear here.")}</p> : null}
      <div className={form.format === "gallery" ? "grid gap-3 md:grid-cols-2 xl:grid-cols-3" : "space-y-3"}>
        {jobs.map((job) => form.format === "gallery" && job.artifacts.length
          ? <div key={job.task_id}>{renderArtifacts(job)}</div>
          : <article key={job.task_id} className="theme-panel-soft space-y-3 p-4">
            <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
              <strong>{active(job) ? (job.status === "queued" ? t("等待执行", "Queued") : t("正在处理", "Running"))
                : job.status === "succeeded" ? t("处理完成", "Completed") : job.status === "canceled"
                  ? t("已取消", "Canceled") : job.status === "timeout" ? t("处理超时", "Timed out") : t("任务失败", "Failed")}</strong>
              <time className="text-xs text-[var(--theme-text-muted)]">{job.created_at.replace("T", " ").slice(0, 16)}</time>
            </div>
            {job.error_text ? <p role="alert" className="break-words text-sm">{job.error_text}</p> : null}
            {job.result_text ? <AippWorkbenchResult job={job} format={form.format} t={t} /> : null}
            {job.artifacts.length ? renderArtifacts({ ...job, result_text: "" }) : null}
          </article>)}
      </div>
      {nextCursor != null ? <button type="button" className="theme-secondary-btn px-3 py-1.5 text-sm"
        onClick={() => void openOlder()}>{t("查看更早记录", "Older activity")}</button> : null}
    </section>
  </div>;
}
