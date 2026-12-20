import { AippDownloadStorage } from "./AippDownloadStorage";
import { AippTranscriptFrame } from "./AippTranscriptFrame";
import { AippEditionList } from "./AippEditionList";
import { AippScheduledHistory } from "./AippScheduledHistory";
import { AippWorkbench, workbenchCopy } from "./AippWorkbench";
import { useCallback, useEffect, useMemo, useRef, useState, type PointerEvent, type ReactNode } from "react";
import {
  ArrowLeft,
  AudioLines,
  Newspaper,
  Bot,
  BookOpen,
  Bookmark,
  Camera,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  Coins,
  Download,
  Eye,
  ExternalLink,
  FileText,
  GalleryVerticalEnd,
  Grip,
  Heart,
  Image as ImageIcon,
  LoaderCircle,
  MapPin,
  MessageCircle,
  Music,
  PanelsTopLeft,
  PackagePlus,
  Package,
  RefreshCw,
  Repeat2,
  Search,
  Share2,
  Trash2,
  Video,
  ZoomIn,
} from "lucide-react";

import { formatUiError } from "../lib/ui-error";
import { newRequestUuid } from "../lib/request-id";
import { PageRequestLifecycle } from "../lib/page-request-lifecycle";
import { useRequestOwner } from "../hooks/useRequestOwner";
import { AippSkillRemovalError, removeAippAndSkill } from "../lib/aipp-skill-removal";
import { skillStoreErrorMessage } from "../lib/skill-store";
import { AIPP_PAGE_SIZE, collectionGroupKey, completeCollectionPage, groupCollectionItems } from "../lib/aipp-collection";
import { appStorageKey } from "../lib/product-identity";
import { useUiDialog } from "./UiDialogProvider";
import { AippImageViewer, type AippViewerImage } from "./AippImageViewer";
import { AippVideoViewer } from "./AippVideoViewer";
import {
  ActivityImagePreview,
  ActivityVideoPreview,
  activityImageArtifacts,
  activityVideoArtifacts,
  activityViewerImage,
} from "./AippTaskActivityMedia";
import { fetchAippImage } from "../lib/aipp-image-download";
import { fetchTaskArtifactBlob, saveTaskArtifactBlob } from "../lib/task-artifact-content";
import { AippUsageGuide } from "./AippUsageGuide";
import { AippAccountsPanel, AippAccountUse, platformLabel } from "./AippAccountsPanel";
import type {
  AippCatalogItem,
  AippCatalogResponse,
  AippMediaItem,
  AippMediaPageResponse,
  AippTaskActivityArtifact,
  AippTaskActivityItem,
  AippTaskActivityPageResponse,
  ApiResponse,
} from "../types/api";

type Translate = (zh: string, en: string) => string;
type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;

const SELECTED_AIPP_STORAGE_KEY = appStorageKey("monitor.aipp.selectedSkill");
const AIPP_CATALOG_CACHE_KEY = appStorageKey("monitor.aipp.catalog.v1");
const AIPP_CATALOG_CACHE_TTL_MS = 5 * 60_000;
const AIPP_CATALOG_CACHE_MAX_BYTES = 256 * 1024;
const AIPP_AUTO_REFRESH_INTERVAL_MS = 10_000;
const AIPP_BRIDGE_MAX_IN_FLIGHT = 4;
const AIPP_BRIDGE_MAX_ARGS_BYTES = 64 * 1024;
const AIPP_RESULT_GRID_CLASS = "grid min-w-0 gap-2 md:grid-cols-2 xl:grid-cols-3";

export function readSelectedAipp(storage: Pick<Storage, "getItem"> | undefined): string {
  return storage?.getItem(SELECTED_AIPP_STORAGE_KEY)?.trim() || "";
}

type AippCatalogStorage = Pick<Storage, "getItem" | "setItem" | "removeItem">;

function isCachedAippCatalogItem(value: unknown): value is AippCatalogItem {
  if (!value || typeof value !== "object") return false;
  const item = value as Partial<AippCatalogItem>;
  const localizedCopyIsValid = (copy: unknown) => (
    Boolean(copy)
    && typeof copy === "object"
    && Object.entries(copy as Record<string, unknown>).every(([locale, text]) => (
      locale.length > 0
      && locale.length <= 32
      && typeof text === "string"
      && text.length <= 4_096
    ))
  );
  return (
    typeof item.skill_name === "string"
    && item.skill_name.length > 0
    && item.skill_name.length <= 128
    && typeof item.package_version === "string"
    && item.package_version.length <= 128
    && typeof item.renderer === "string"
    && item.renderer.length <= 128
    && typeof item.data_contract === "string"
    && item.data_contract.length <= 128
    && typeof item.icon === "string"
    && item.icon.length <= 128
    && typeof item.default_locale === "string"
    && item.default_locale.length <= 32
    && localizedCopyIsValid(item.titles)
    && localizedCopyIsValid(item.descriptions)
    && typeof item.installed === "boolean"
    && (item.entrypoint == null || (typeof item.entrypoint === "string" && item.entrypoint.length <= 1_024))
    && Array.isArray(item.bridge_capabilities)
    && item.bridge_capabilities.length <= 128
    && item.bridge_capabilities.every((capability) => typeof capability === "string" && capability.length <= 256)
    && (item.task_channel_scope == null || (typeof item.task_channel_scope === "string" && item.task_channel_scope.length <= 64))
  );
}

export function readCachedAippCatalog(
  storage: AippCatalogStorage | undefined,
  nowMs = Date.now(),
  scope = "",
): AippCatalogItem[] {
  if (!storage) return [];
  try {
    const raw = storage.getItem(AIPP_CATALOG_CACHE_KEY);
    if (!raw || raw.length > AIPP_CATALOG_CACHE_MAX_BYTES) return [];
    const cached = JSON.parse(raw) as {
      schema_version?: unknown;
      cached_at_ms?: unknown;
      apps?: unknown;
      scope?: unknown;
    };
    if (
      cached.schema_version !== 1
      || (cached.scope ?? "") !== scope
      || typeof cached.cached_at_ms !== "number"
      || cached.cached_at_ms > nowMs
      || nowMs - cached.cached_at_ms > AIPP_CATALOG_CACHE_TTL_MS
      || !Array.isArray(cached.apps)
      || cached.apps.length > 256
      || !cached.apps.every(isCachedAippCatalogItem)
    ) {
      storage.removeItem(AIPP_CATALOG_CACHE_KEY);
      return [];
    }
    return cached.apps;
  } catch {
    storage.removeItem(AIPP_CATALOG_CACHE_KEY);
    return [];
  }
}

export function writeCachedAippCatalog(
  storage: AippCatalogStorage | undefined,
  apps: AippCatalogItem[],
  nowMs = Date.now(),
  scope = "",
): void {
  if (!storage || apps.length > 256 || !apps.every(isCachedAippCatalogItem)) return;
  try {
    storage.setItem(AIPP_CATALOG_CACHE_KEY, JSON.stringify({
      schema_version: 1,
      scope,
      cached_at_ms: nowMs,
      apps,
    }));
  } catch {
    // Storage may be unavailable or full; the live catalog remains authoritative.
  }
}

export interface AippPageProps {
  canManage?: boolean;
  requestScope: string;
  orderScope?: string;
  lang: "zh" | "en";
  t: Translate;
  apiFetch: ApiFetch;
  onOpenAgent: () => void;
  onOpenSkillStore: () => void;
  onSkillsChanged?: () => void;
}

export function localizedAippCopy(
  values: Record<string, string>,
  lang: "zh" | "en",
  fallbackLocale: string,
): string {
  return values[lang] || values[fallbackLocale] || Object.values(values)[0] || "";
}

function AippIcon({ icon, className }: { icon: string; className?: string }) {
  if (icon === "gallery_vertical_end") {
    return <GalleryVerticalEnd className={className} />;
  }
  if (icon === "audio_lines") return <AudioLines className={className} />;
  if (icon === "newspaper") return <Newspaper className={className} />;
  if (icon === "camera") return <Camera className={className} />;
  if (icon === "image") return <ImageIcon className={className} />;
  if (icon === "package") return <Package className={className} />;
  if (icon === "files") return <FileText className={className} />;
  if (icon === "map_pin") return <MapPin className={className} />;
  if (icon === "chart_no_axes_combined") return <Coins className={className} />;
  if (icon === "download") {
    return <Download className={className} />;
  }
  return <PanelsTopLeft className={className} />;
}

export function AippCatalogCard({
  app,
  lang,
  onOpen,
  onInstall,
  disabled = false,
}: {
  app: AippCatalogItem;
  lang: "zh" | "en";
  onOpen: () => void;
  onInstall: () => void;
  disabled?: boolean;
}) {
  const title = localizedAippCopy(app.titles, lang, app.default_locale);
  const description = localizedAippCopy(app.descriptions, lang, app.default_locale);
  return (
    <article className="min-w-0">
      <button
        type="button"
        className="group flex w-full min-w-0 flex-col items-center rounded-xl text-center focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-[var(--theme-focus-ring)]"
        aria-label={`${app.installed ? (lang === "zh" ? "打开" : "Open") : (lang === "zh" ? "安装 Ai APP" : "Install Ai APP")}：${title}`}
        title={description || title}
        disabled={disabled}
        onClick={app.installed ? onOpen : onInstall}
      >
        <span
          data-testid="aipp-launcher-icon"
          aria-hidden="true"
          className="relative flex aspect-square w-full max-w-20 items-center justify-center rounded-[24%] border border-[var(--theme-secondary-btn-border)] bg-linear-to-br from-[var(--theme-secondary-btn-bg)] to-[var(--theme-card)] text-[var(--theme-secondary-btn-text)] shadow-sm transition-transform group-active:scale-95 motion-safe:group-hover:-translate-y-0.5 sm:max-w-24"
        >
          <AippIcon icon={app.icon} className="h-9 w-9 sm:h-10 sm:w-10" />
          {!app.installed ? (
            <span className="absolute bottom-0.5 right-0.5 flex h-7 w-7 items-center justify-center rounded-full border border-[var(--theme-border-strong)] bg-[var(--theme-dialog-bg)] text-[var(--theme-text-body)]">
              <PackagePlus className="h-4 w-4" />
            </span>
          ) : null}
        </span>
        <span className="mt-2 line-clamp-2 w-full break-words text-sm font-medium leading-5 text-[var(--theme-text-strong)]" title={title}>
          {title}
        </span>
        {!app.installed ? <span className="mt-1 text-xs text-[var(--theme-text-muted)]">{lang === "zh" ? "安装 Ai APP" : "Install Ai APP"}</span> : null}
      </button>
    </article>
  );
}

function readAppOrder(key?: string): string[] {
  if (!key) return [];
  try {
    const value: unknown = JSON.parse(window.localStorage.getItem(key) ?? "null");
    return Array.isArray(value) && value.length <= 256
      ? value.filter((item): item is string => typeof item === "string" && item.length <= 128)
      : [];
  } catch {
    return [];
  }
}

export function AippCatalogGrid({ apps, lang, onOpen, onInstall, orderScope, leadingAction }: {
  apps: AippCatalogItem[];
  lang: "zh" | "en";
  onOpen: (app: AippCatalogItem) => void;
  onInstall: (app: AippCatalogItem) => void;
  orderScope?: string;
  leadingAction?: ReactNode;
}) {
  const storageKey = orderScope ? appStorageKey(`monitor.aipp.order.v1:${orderScope}`) : undefined;
  const [savedOrder, setSavedOrder] = useState(() => readAppOrder(storageKey));
  const [sorting, setSorting] = useState(false);
  const [drag, setDrag] = useState<{ source: string; target: string } | null>(null);
  const [announcement, setAnnouncement] = useState("");
  const pointer = useRef<{ id: number; source: string } | null>(null);
  const grid = useRef<HTMLDivElement>(null);
  const installed = new Map(apps.filter((app) => app.installed).map((app) => [app.skill_name, app]));
  const positions = [...new Set([...savedOrder, ...installed.keys()])]
    .filter((name) => installed.has(name));
  const text = (zh: string, en: string) => lang === "zh" ? zh : en;
  const titleFor = (app: AippCatalogItem) => localizedAippCopy(app.titles, lang, app.default_locale);

  const move = (source: string, target: string) => {
    const from = positions.indexOf(source);
    const to = positions.indexOf(target);
    if (from < 0 || to < 0 || from === to) return;
    const next = [...positions];
    next.splice(from, 1);
    next.splice(to, 0, source);
    setSavedOrder(next);
    if (storageKey) {
      try {
        window.localStorage.setItem(storageKey, JSON.stringify(next));
      } catch {
        // The current grid can still be sorted if browser storage is unavailable.
      }
    }
    const title = titleFor(installed.get(source)!);
    setAnnouncement(text(`${title}已移到第 ${to + 1} 位`, `${title} moved to position ${to + 1}`));
  };
  const targetAt = (event: PointerEvent) => {
    const tile = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>("[data-aipp-sort-target]");
    return tile && grid.current?.contains(tile) ? tile.dataset.aippSortTarget : undefined;
  };
  const movementKeys: Record<string, number> = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 };
  const cancelDrag = () => {
    pointer.current = null;
    setDrag(null);
  };

  return (
    <div className="space-y-3">
      {leadingAction || positions.length > 1 ? (
        <div className="flex flex-wrap items-center gap-2">
          {leadingAction}
          {positions.length > 1 ? (
            <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" aria-pressed={sorting}
              onClick={() => { cancelDrag(); setSorting(!sorting); }}>
              <Grip className="h-4 w-4" />{sorting ? text("完成", "Done") : text("排序", "Reorder")}
            </button>
          ) : null}
        </div>
      ) : null}
      {sorting ? <p className="text-sm text-[var(--theme-text-muted)]">{text("拖动应用调整顺序，也可以使用方向键。", "Drag an app to reorder it, or use the arrow keys.")}</p> : null}
      <div ref={grid} data-testid="aipp-catalog-grid" className="grid grid-cols-3 items-start gap-x-4 gap-y-6 sm:grid-cols-[repeat(auto-fill,112px)] sm:gap-x-6">
        {positions.map((name, index) => {
          const app = installed.get(name)!;
          return (
            <div key={name} data-aipp-sort-target={name}
              className={`relative min-w-0 rounded-xl ${drag?.source === name ? "opacity-55" : ""} ${drag?.target === name && drag.source !== name ? "outline-2 outline-offset-4 outline-[var(--theme-focus-ring)]" : ""}`}>
              <AippCatalogCard app={app} lang={lang} disabled={sorting} onOpen={() => onOpen(app)} onInstall={() => onInstall(app)} />
              {sorting ? (
                <button type="button"
                  aria-label={text(`移动 ${titleFor(app)}`, `Move ${titleFor(app)}`)}
                  style={{ touchAction: "none" }}
                  className="absolute inset-0 w-full select-none rounded-xl cursor-grab active:cursor-grabbing focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-[var(--theme-focus-ring)]"
                  onPointerDown={(event) => {
                    if (!event.isPrimary || event.button !== 0) return;
                    event.currentTarget.setPointerCapture(event.pointerId);
                    pointer.current = { id: event.pointerId, source: name };
                    setDrag({ source: name, target: name });
                  }}
                  onPointerMove={(event) => {
                    if (pointer.current?.id !== event.pointerId) return;
                    setDrag({ source: name, target: targetAt(event) ?? name });
                  }}
                  onPointerUp={(event) => {
                    if (pointer.current?.id !== event.pointerId) return;
                    const target = targetAt(event);
                    if (target) move(pointer.current.source, target);
                    cancelDrag();
                  }}
                  onPointerCancel={cancelDrag}
                  onLostPointerCapture={cancelDrag}
                  onKeyDown={(event) => {
                    if (event.key === "Escape") { cancelDrag(); return; }
                    const direction = movementKeys[event.key];
                    if (!direction) return;
                    event.preventDefault();
                    const target = positions[index + direction];
                    if (target) move(name, target);
                  }}>
                  <span className="pointer-events-none absolute right-0 top-0 flex h-7 w-7 items-center justify-center rounded-full border border-[var(--theme-border-strong)] bg-[var(--theme-card)] text-[var(--theme-text-body)]" aria-hidden="true">
                    <Grip className="h-4 w-4" />
                  </span>
                </button>
              ) : null}
            </div>
          );
        })}
      </div>
      <p className="sr-only" aria-live="polite">{announcement}</p>
    </div>
  );
}

interface AippBridgeRequest {
  schema_version: 1;
  type: "aipp.capability.invoke";
  request_id: string;
  capability: string;
  args?: Record<string, unknown>;
}

async function waitForAippTask(apiFetch: ApiFetch, taskId: string, signal: AbortSignal): Promise<unknown> {
  const deadline = Date.now() + 120_000;
  while (Date.now() < deadline) {
    signal.throwIfAborted();
    const response = await apiFetch(`/v1/tasks/${encodeURIComponent(taskId)}`, { signal });
    const body = (await response.json()) as ApiResponse<import("../types/api").TaskQueryResponse>;
    signal.throwIfAborted();
    if (!response.ok || !body.ok || !body.data) throw new Error(body.error || `aipp_task_http_${response.status}`);
    if (["succeeded", "failed", "canceled", "timeout"].includes(body.data.status)) {
      return {
        task_id: body.data.task_id,
        status: body.data.status,
        result_json: body.data.result_json ?? null,
        error_text: body.data.error_text ?? null,
      };
    }
    await new Promise<void>((resolve, reject) => {
      const abort = () => { window.clearTimeout(timer); reject(signal.reason); };
      const timer = window.setTimeout(() => { signal.removeEventListener("abort", abort); resolve(); }, 500);
      signal.addEventListener("abort", abort, { once: true });
      if (signal.aborted) abort();
    });
  }
  throw new Error("aipp_task_wait_timeout");
}

export function SandboxedAipp({
  app,
  lang,
  apiFetch,
  requestScope,
}: {
  app: AippCatalogItem;
  lang: "zh" | "en";
  apiFetch: ApiFetch;
  requestScope: string;
}) {
  const isCurrent = useRequestOwner(requestScope);
  const apiFetchRef = useRef(apiFetch);
  apiFetchRef.current = apiFetch;
  const frameRef = useRef<HTMLIFrameElement | null>(null);
  const allowedCapabilities = useMemo(() => new Set(app.bridge_capabilities), [app.bridge_capabilities]);
  const post = useCallback((payload: unknown) => frameRef.current?.contentWindow?.postMessage(payload, "*"), []);
  const postContext = useCallback(() => post({
    schema_version: 1,
    type: "aipp.host.context",
    locale: lang,
    skill_name: app.skill_name,
    package_version: app.package_version,
    capabilities: [...allowedCapabilities],
  }), [allowedCapabilities, app.package_version, app.skill_name, lang, post]);

  useEffect(() => {
    let disposed = false;
    const pendingRequests = new Map<string, AbortController>();
    const receive = (event: MessageEvent) => {
      if (disposed || !isCurrent()) return;
      if (event.source !== frameRef.current?.contentWindow || !event.data || typeof event.data !== "object") return;
      const request = event.data as Partial<AippBridgeRequest>;
      if (request.schema_version === 1 && (request as { type?: string }).type === "aipp.ready") {
        postContext();
        return;
      }
      if (
        request.schema_version !== 1
        || request.type !== "aipp.capability.invoke"
        || typeof request.request_id !== "string"
        || request.request_id.length === 0
        || request.request_id.length > 128
        || typeof request.capability !== "string"
      ) return;
      const frame = frameRef.current;
      const target = frame?.contentWindow;
      const respond = (ok: boolean, data?: unknown, error_code?: string) => {
        if (disposed || !isCurrent() || frameRef.current !== frame || frame?.contentWindow !== target) return;
        target?.postMessage({
        schema_version: 1,
        type: "aipp.capability.result",
        request_id: request.request_id,
        ok,
        data,
        error_code,
        }, "*");
      };
      if (!allowedCapabilities.has(request.capability)) {
        respond(false, undefined, "aipp_bridge_capability_denied");
        return;
      }
      const args = request.args && typeof request.args === "object" && !Array.isArray(request.args) ? request.args : {};
      let argsBytes = AIPP_BRIDGE_MAX_ARGS_BYTES + 1;
      try {
        argsBytes = new TextEncoder().encode(JSON.stringify(args)).byteLength;
      } catch {
        respond(false, undefined, "aipp_bridge_args_invalid");
        return;
      }
      if (
        pendingRequests.has(request.request_id)
        || pendingRequests.size >= AIPP_BRIDGE_MAX_IN_FLIGHT
      ) {
        respond(false, undefined, "aipp_bridge_busy");
        return;
      }
      if (argsBytes > AIPP_BRIDGE_MAX_ARGS_BYTES) {
        respond(false, undefined, "aipp_bridge_args_too_large");
        return;
      }
      const controller = new AbortController();
      const requestApiFetch = apiFetchRef.current;
      pendingRequests.set(request.request_id, controller);
      void (async () => {
        try {
          const response = await requestApiFetch("/v1/tasks", {
            signal: controller.signal,
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
              channel: "ui",
              kind: "ask",
              idempotency_key: `aipp-${newRequestUuid()}`,
              payload: {
                entrypoint: "run_capability",
                capability: request.capability,
                args,
              },
            }),
          });
          const body = (await response.json()) as ApiResponse<{ task_id: string }>;
          controller.signal.throwIfAborted();
          if (!response.ok || !body.ok || !body.data?.task_id) throw new Error(body.error || `aipp_submit_http_${response.status}`);
          respond(true, await waitForAippTask(requestApiFetch, body.data.task_id, controller.signal));
        } catch (error) {
          if (!controller.signal.aborted) respond(false, undefined, error instanceof Error ? error.message : "aipp_bridge_request_failed");
        } finally {
          pendingRequests.delete(request.request_id as string);
        }
      })();
    };
    window.addEventListener("message", receive);
    return () => {
      disposed = true;
      window.removeEventListener("message", receive);
      for (const controller of pendingRequests.values()) controller.abort();
      pendingRequests.clear();
    };
  }, [allowedCapabilities, isCurrent, postContext]);

  const entrypoint = app.entrypoint || "";
  return (
    <iframe
      ref={frameRef}
      className="min-h-[65vh] w-full rounded-md border border-white/10 bg-transparent"
      src={`/v1/aipps/${encodeURIComponent(app.skill_name)}/assets/${entrypoint.split("/").map(encodeURIComponent).join("/")}`}
      title={localizedAippCopy(app.titles, lang, app.default_locale)}
      sandbox="allow-scripts allow-downloads"
      referrerPolicy="no-referrer"
      onLoad={postContext}
    />
  );
}

function formatCollectedAt(value: string | null, lang: "zh" | "en"): string {
  if (!value) return "-";
  const numeric = /^\d+$/.test(value) ? Number(value) : Number.NaN;
  const timestamp = Number.isFinite(numeric)
    ? numeric * (numeric < 10_000_000_000 ? 1_000 : 1)
    : Date.parse(value);
  if (!Number.isFinite(timestamp)) return value;
  return new Intl.DateTimeFormat(lang === "zh" ? "zh-CN" : "en", {
    dateStyle: "medium",
    timeStyle: "short",
  }).format(new Date(timestamp));
}

export function formatPublishedAt(value: string | null | undefined, lang: "zh" | "en"): string | null {
  if (!value) return null;
  // Preserve date-only precision and avoid shifting it across browser timezones.
  if (/^\d{4}-\d{2}-\d{2}$/.test(value)) {
    const date = new Date(`${value}T00:00:00Z`);
    return Number.isFinite(date.getTime()) && date.toISOString().slice(0, 10) === value ? value : null;
  }
  if (!/^\d{4}-\d{2}-\d{2}T.+(?:Z|[+-]\d{2}:\d{2})$/.test(value) || !Number.isFinite(Date.parse(value))) return null;
  return formatCollectedAt(value, lang);
}

function formatArtifactSize(value: number | null): string {
  if (value == null || !Number.isFinite(value) || value < 0) return "-";
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`;
  return `${(value / (1024 * 1024)).toFixed(1)} MB`;
}

function activityChannelLabel(channel: string, t: Translate): string {
  const labels: Record<string, [string, string]> = {
    ui: ["网页", "Web"],
    wechat: ["微信", "WeChat"],
    telegram: ["Telegram", "Telegram"],
    whatsapp: ["WhatsApp", "WhatsApp"],
    feishu: ["飞书", "Feishu"],
    lark: ["Lark", "Lark"],
  };
  const label = labels[channel];
  return label ? t(label[0], label[1]) : channel;
}

function activityStatusLabel(status: string, t: Translate): string {
  const labels: Record<string, [string, string]> = {
    queued: ["等待中", "Queued"],
    running: ["处理中", "Running"],
    succeeded: ["已完成", "Completed"],
    failed: ["失败", "Failed"],
    canceled: ["已取消", "Canceled"],
    timeout: ["已超时", "Timed out"],
  };
  const label = labels[status];
  return label ? t(label[0], label[1]) : status;
}

function activityErrorLabel(error: string, t: Translate): string {
  const labels: Record<string, [string, string]> = {
    resource_admission_unavailable: [
      "设备当前资源紧张，任务尚未开始，请稍后重试。",
      "The device is currently short on available resources. Try again shortly.",
    ],
    collection_download_failed: ["这批作品未能下载。", "No files were downloaded in this batch."],
    media_not_found: ["平台未提供可下载的媒体。", "The platform did not provide downloadable media."],
    login_required: ["请登录平台账号后重试。", "Sign in to the platform and try again."],
    kuaishou_media_unavailable: ["快手没有返回可下载的媒体。", "Kuaishou did not return downloadable media."],
  };
  const label = labels[error];
  return label ? t(label[0], label[1]) : error;
}

function ActivityArtifactIcon({ artifact }: { artifact: AippTaskActivityArtifact }) {
  if (artifact.kind === "image") return <ImageIcon className="h-4 w-4" />;
  if (artifact.kind === "video") return <Video className="h-4 w-4" />;
  if (artifact.kind === "audio") return <Music className="h-4 w-4" />;
  return <FileText className="h-4 w-4" />;
}

function ActivityMetrics({ metrics, t }: { metrics: NonNullable<AippTaskActivityItem["metrics"]>; t: Translate }) {
  if (!Object.values(metrics).some(value => value != null)) return null;
  return <details className="px-3 pt-2 text-xs text-[var(--theme-text-muted)] sm:px-4">
    <summary className="cursor-pointer">
      {t("任务用量", "Task usage")}
      {metrics.elapsed_seconds != null && <span> · {metrics.elapsed_seconds} {t("秒", "s")}</span>}
      {metrics.calls != null && <span> · {t("模型调用", "Model calls")} {metrics.calls}</span>}
    </summary>
    <div className="flex flex-wrap gap-x-3 gap-y-1 py-2">
      {metrics.model_ms != null && <span>{t("模型耗时", "Model time")} {(metrics.model_ms / 1000).toFixed(1)} {t("秒", "s")}</span>}
      {metrics.input_tokens != null && <span>{t("输入", "Input")} {metrics.input_tokens} tokens</span>}
      {metrics.output_tokens != null && <span>{t("输出", "Output")} {metrics.output_tokens} tokens</span>}
      {metrics.cached_input_tokens != null && <span>{t("缓存命中", "Cached input")} {metrics.cached_input_tokens} tokens</span>}
      {metrics.model_ms == null && metrics.input_tokens == null && metrics.output_tokens == null &&
        <span>{t("没有详细用量记录。", "No detailed usage recorded.")}</span>}
    </div>
  </details>;
}

export function AippTaskActivityCard({
  item,
  apiFetch,
  t,
  lang,
  showAccountUse = false,
  selected = false,
  deleting = false,
  onToggleSelected,
  onDelete,
}: {
  item: AippTaskActivityItem;
  apiFetch: ApiFetch;
  t: Translate;
  lang: "zh" | "en";
  showAccountUse?: boolean;
  selected?: boolean;
  deleting?: boolean;
  onToggleSelected?: (taskId: string) => void;
  onDelete?: (taskId: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [artifactAction, setArtifactAction] = useState<string | null>(null);
  const [artifactError, setArtifactError] = useState<string | null>(null);
  const artifactRequest = useRef<AbortController | null>(null);
  useEffect(() => () => { artifactRequest.current?.abort(); artifactRequest.current = null; }, []);
  const [previewIndex, setPreviewIndex] = useState(0);
  const [videoIndex, setVideoIndex] = useState(0);
  const [viewerImage, setViewerImage] = useState<AippViewerImage | null>(null);
  const [viewerVideo, setViewerVideo] = useState<{ artifact: AippTaskActivityArtifact; initialPoster: Blob | null } | null>(null);
  const videoPoster = useRef<{ id: string; endpoint: string; blob: Blob } | null>(null);
  const previewImages = activityImageArtifacts(item);
  const previewVideos = activityVideoArtifacts(item);
  const selectedPreviewIndex = previewImages.length === 0 ? 0 : Math.min(previewIndex, previewImages.length - 1);
  const selectedVideoIndex = previewVideos.length === 0 ? 0 : Math.min(videoIndex, previewVideos.length - 1);
  const preview = previewImages[selectedPreviewIndex];
  const video = previewVideos[selectedVideoIndex];
  const hasVisualMedia = Boolean(preview || video);
  const accountPlatforms = [...new Set(item.account_use?.map(({ platform }) => platform))];
  const viewerImages = previewImages.map((artifact) => activityViewerImage(artifact));
  const error = item.error_text?.trim();
  const visibleError = error && !(item.status === "canceled" && ["user_cancelled", "task_cancelled"].includes(error))
    ? activityErrorLabel(error, t) : null;
  const openImage = (artifact: AippTaskActivityArtifact, initialSource?: string | null) => {
    setViewerImage(activityViewerImage(artifact, initialSource));
  };
  const openVideo = (artifact: AippTaskActivityArtifact) => {
    const cached = videoPoster.current;
    setViewerVideo({ artifact, initialPoster: cached?.id === artifact.id && cached.endpoint === (artifact.preview_url || artifact.download_url) ? cached.blob : null });
  };
  const longContent = item.input_text.length > 320 || item.result_text.length > 720;
  const fetchArtifact = async (artifact: AippTaskActivityArtifact, open: boolean) => {
    if (open && artifact.kind === "image") {
      openImage(artifact);
      return;
    }
    if (open && artifact.kind === "video") {
      const index = previewVideos.findIndex((entry) => entry.id === artifact.id);
      if (index >= 0) setVideoIndex(index);
      openVideo(artifact);
      return;
    }
    if (artifactRequest.current) return;
    const controller = new AbortController();
    artifactRequest.current = controller;
    setArtifactAction(`${open ? "open" : "download"}:${artifact.id}`);
    setArtifactError(null);
    try {
      const blob = await fetchTaskArtifactBlob(apiFetch, open && artifact.preview_url ? artifact.preview_url : artifact.download_url, controller.signal);
      if (controller.signal.aborted) return;
      if (open) {
        const objectUrl = URL.createObjectURL(blob);
        const anchor = document.createElement("a");
        anchor.href = objectUrl;
        anchor.target = "_blank";
        anchor.rel = "noreferrer noopener";
        document.body.appendChild(anchor);
        anchor.click();
        anchor.remove();
        window.setTimeout(() => URL.revokeObjectURL(objectUrl), 60_000);
      } else {
        saveTaskArtifactBlob(blob, artifact.filename);
      }
    } catch {
      if (!controller.signal.aborted) setArtifactError(t("文件读取失败，请重试。", "Could not read the file. Try again."));
    } finally {
      if (artifactRequest.current === controller) {
        artifactRequest.current = null;
        if (!controller.signal.aborted) setArtifactAction(null);
      }
    }
  };
  const selectControl = onToggleSelected ? (
    <label className="inline-flex h-8 w-8 shrink-0 items-center justify-center">
      <input
        type="checkbox"
        className="h-4 w-4"
        checked={selected}
        onChange={() => onToggleSelected(item.task_id)}
        aria-label={t("选择这条记录", "Select this record")}
      />
    </label>
  ) : null;
  const deleteControl = onDelete ? (
    <button
      type="button"
      className="theme-icon-btn h-8 w-8 shrink-0 text-red-200"
      disabled={deleting}
      onClick={() => onDelete(item.task_id)}
      title={t("删除这条记录", "Delete this record")}
    >
      {deleting ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
    </button>
  ) : null;
  return (
    <article className="theme-panel min-w-0 overflow-hidden">
      {item.metrics && <ActivityMetrics metrics={item.metrics} t={t} />}
      {showAccountUse && accountPlatforms.length > 0 ? (
        <header className="flex flex-wrap gap-x-3 gap-y-1 px-3 pb-2 pt-2 text-xs font-medium text-[var(--theme-text-muted)] sm:px-4">
          {accountPlatforms.map((platform) => <span key={platform}>{platformLabel(platform, t)}</span>)}
        </header>
      ) : null}
      <div className={hasVisualMedia
        ? "grid min-w-0 grid-cols-[minmax(0,1fr)_auto] sm:grid-cols-[minmax(104px,24%)_minmax(0,1fr)_auto]"
        : "flex min-w-0"}>
        {hasVisualMedia ? (
          <div className="relative col-start-1 row-start-1 flex min-h-24 flex-col overflow-hidden bg-black/20 sm:min-h-28">
            {preview ? (
              <div className={`relative aspect-video max-h-36 min-h-24 overflow-hidden ${video ? "" : "sm:aspect-auto sm:min-h-28 sm:max-h-36"}`}>
                <div className={previewImages.length > 1 ? "h-[calc(100%-2rem)]" : "h-full"}>
                  <ActivityImagePreview
                    key={preview.id}
                    artifact={preview}
                    apiFetch={apiFetch}
                    t={t}
                    onOpen={(source) => openImage(preview, source)}
                  />
                </div>
                {previewImages.length > 1 ? (
                  <div className="absolute inset-x-0 bottom-0 flex h-8 items-center justify-between border-t border-[var(--theme-border)] bg-[var(--theme-dialog-bg)] px-1 text-xs text-[var(--theme-text-strong)]">
                    <button
                      type="button"
                      className="flex h-7 w-7 items-center justify-center disabled:opacity-30"
                      title={t("上一张图片", "Previous image")}
                      disabled={selectedPreviewIndex <= 0}
                      onClick={() => setPreviewIndex((index) => Math.max(0, index - 1))}
                    >
                      <ChevronLeft className="h-4 w-4" />
                    </button>
                    <span className="tabular-nums" aria-live="polite">{selectedPreviewIndex + 1} / {previewImages.length}</span>
                    <button
                      type="button"
                      className="flex h-7 w-7 items-center justify-center disabled:opacity-30"
                      title={t("下一张图片", "Next image")}
                      disabled={selectedPreviewIndex >= previewImages.length - 1}
                      onClick={() => setPreviewIndex((index) => Math.min(previewImages.length - 1, index + 1))}
                    >
                      <ChevronRight className="h-4 w-4" />
                    </button>
                  </div>
                ) : null}
              </div>
            ) : null}
            {video ? (
              <div className={`relative ${preview ? "border-t border-white/10" : "aspect-video min-h-24 max-h-36 flex-1 sm:aspect-auto sm:min-h-28"}`}>
                <div className={previewVideos.length > 1 ? "h-[calc(100%-2rem)]" : "h-full"}>
                  <ActivityVideoPreview key={video.id} artifact={video} apiFetch={apiFetch} t={t} onOpen={() => openVideo(video)}
                    onPosterLoaded={blob => { videoPoster.current = { id: video.id, endpoint: video.preview_url || video.download_url, blob }; }} />
                </div>
                {previewVideos.length > 1 ? (
                  <div className="absolute inset-x-0 bottom-0 flex h-8 items-center justify-between border-t border-[var(--theme-border)] bg-[var(--theme-dialog-bg)] px-1 text-xs text-[var(--theme-text-strong)]">
                    <button
                      type="button"
                      className="flex h-7 w-7 items-center justify-center disabled:opacity-30"
                      title={t("上一个视频", "Previous video")}
                      disabled={selectedVideoIndex <= 0}
                      onClick={() => setVideoIndex((index) => Math.max(0, index - 1))}
                    >
                      <ChevronLeft className="h-4 w-4" />
                    </button>
                    <span className="tabular-nums" aria-live="polite">{selectedVideoIndex + 1} / {previewVideos.length}</span>
                    <button
                      type="button"
                      className="flex h-7 w-7 items-center justify-center disabled:opacity-30"
                      title={t("下一个视频", "Next video")}
                      disabled={selectedVideoIndex >= previewVideos.length - 1}
                      onClick={() => setVideoIndex((index) => Math.min(previewVideos.length - 1, index + 1))}
                    >
                      <ChevronRight className="h-4 w-4" />
                    </button>
                  </div>
                ) : null}
              </div>
            ) : null}
          </div>
        ) : null}
        <div className={`min-w-0 flex-1 p-3 sm:p-4 ${hasVisualMedia ? "col-span-2 row-start-2 sm:col-span-1 sm:col-start-2 sm:row-start-1" : ""}`}>
          <div className="flex min-w-0 items-start justify-between gap-2">
            <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-white/48">
              <span>{activityChannelLabel(item.channel, t)}</span>
              <span className={item.status === "failed" || item.status === "timeout" ? "text-red-200" : "text-white/70"}>
                {activityStatusLabel(item.status, t)}
              </span>
              <span>{formatCollectedAt(item.created_at, lang)}</span>
              <span title={item.task_id}>#{item.task_id.slice(0, 8)}</span>
            </div>
            {hasVisualMedia ? null : (
              <div className="flex shrink-0 items-start gap-1">
                {selectControl}
                {deleteControl}
              </div>
            )}
          </div>
          {item.actions.length > 0 ? (
            <div className="mt-2 flex flex-wrap gap-1.5">
              {item.actions.map((action) => (
                <span key={action} className="rounded border border-white/10 px-2 py-0.5 text-xs text-white/55">
                  {action.split(".").pop() || action}
                </span>
              ))}
            </div>
          ) : null}
          <section className="mt-3 min-w-0">
            <p className="text-xs font-medium text-white/45">{t("原始请求", "Original request")}</p>
            <p className={`mt-1 whitespace-pre-wrap break-words text-sm leading-5 text-white/72 [overflow-wrap:anywhere] ${longContent && !expanded ? "line-clamp-3" : ""}`}>
              {item.input_text || t("没有可展示的文本输入", "No text input is available")}
            </p>
          </section>
          {item.source_urls.length > 0 ? (
            <div className="mt-2 flex min-w-0 flex-wrap gap-2">
              {item.source_urls.map((url, index) => (
                <a key={url} className="theme-secondary-btn max-w-full px-2.5 py-1 text-xs" href={url} target="_blank" rel="noreferrer noopener" title={url}>
                  <span className="max-w-64 truncate">{t("媒体链接", "Media link")} {index + 1}</span>
                  <ExternalLink className="h-3.5 w-3.5 shrink-0" />
                </a>
              ))}
            </div>
          ) : null}
          {item.result_text ? (
            <section className="mt-3 min-w-0 border-t border-white/8 pt-3">
              <p className="text-xs font-medium text-white/45">{t("处理结果", "Processed result")}</p>
              <p className={`mt-1 whitespace-pre-wrap break-words text-sm leading-6 text-white/80 [overflow-wrap:anywhere] ${longContent && !expanded ? "line-clamp-6" : ""}`}>
                {item.result_text}
              </p>
            </section>
          ) : null}
          {visibleError ? <p className="mt-3 break-words text-sm text-red-200">{visibleError}</p> : null}
          {item.collection_download ? (
            <details className="mt-3 min-w-0 text-sm text-white/75">
              <summary className="cursor-pointer">
                {t(`下载成功 ${item.collection_download.succeeded} / ${item.collection_download.requested} 条`,
                  `Downloaded ${item.collection_download.succeeded} of ${item.collection_download.requested} posts`)}
              </summary>
              <ol className="mt-2 list-decimal space-y-1 pl-5">
                {item.collection_download.items.map((post, index) => (
                  <li key={`${post.source_url || post.platform}:${index}`}>
                    {post.source_url ? <a className="underline" href={post.source_url} target="_blank" rel="noreferrer noopener">{platformLabel(post.platform, t)}</a> : platformLabel(post.platform, t)}
                    {" · "}
                    {post.status === "succeeded" ? t(`${post.file_count} 个文件`, `${post.file_count} files`) : t("下载失败", "Download failed")}
                    {post.error_code ? <span title={post.error_code} className="ml-2 text-xs opacity-70">{activityErrorLabel(post.error_code, t)}</span> : null}
                  </li>
                ))}
              </ol>
              {item.collection_download.items.length < item.collection_download.requested ? (
                <p className="mt-2 text-xs">{t(
                  `显示 ${item.collection_download.items.length} 条作品明细，统计包含整批作品。`,
                  `Showing ${item.collection_download.items.length} post details. Totals cover the entire batch.`,
                )}</p>
              ) : null}
            </details>
          ) : null}
          {longContent ? (
            <button type="button" className="theme-secondary-btn mt-3 px-3 py-1.5 text-xs" onClick={() => setExpanded((current) => !current)}>
              {expanded ? t("收起", "Collapse") : t("展开全文", "Show all")}
              {expanded ? <ChevronUp className="h-3.5 w-3.5" /> : <ChevronDown className="h-3.5 w-3.5" />}
            </button>
          ) : null}
        </div>
        {hasVisualMedia && (selectControl || deleteControl) ? (
          <div className="col-start-2 row-start-1 flex shrink-0 flex-col items-center gap-1 p-2 sm:col-start-3 sm:p-3">
            {selectControl}
            {deleteControl}
          </div>
        ) : null}
      </div>
      {item.artifacts.length > 0 ? (
        <div className="border-t border-white/8 px-3 py-2 sm:px-4">
          <p className="mb-1 text-xs font-medium text-white/45">{t("生成文件", "Output files")}</p>
          {item.artifacts.map((artifact) => (
            <div key={artifact.id} className="flex min-w-0 items-center gap-2 border-t border-white/6 py-2 first:border-t-0">
              <span className="shrink-0 text-white/50"><ActivityArtifactIcon artifact={artifact} /></span>
              <span className="min-w-0 flex-1 truncate text-sm text-white/75" title={artifact.filename}>{artifact.filename}</span>
              <span className="shrink-0 text-xs text-white/40">{formatArtifactSize(artifact.size_bytes)}</span>
              {artifact.kind === "image" || artifact.kind === "video" || artifact.preview_url ? (
                <button type="button" className="theme-icon-btn h-8 w-8 shrink-0" onClick={() => void fetchArtifact(artifact, true)} title={t("预览", "Preview")}>
                  {artifactAction === `open:${artifact.id}` ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Eye className="h-4 w-4" />}
                </button>
              ) : null}
              <button type="button" className="theme-icon-btn h-8 w-8 shrink-0" onClick={() => void fetchArtifact(artifact, false)} title={t("下载", "Download")}>
                {artifactAction === `download:${artifact.id}` ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
              </button>
            </div>
          ))}
          {artifactError ? <p className="pb-2 text-xs text-red-200">{artifactError}</p> : null}
        </div>
      ) : null}
      {showAccountUse ? (
        <footer className="border-t border-[var(--theme-border)] px-3 pb-2 sm:px-4">
          <AippAccountUse uses={item.account_use} t={t} showPlatform={accountPlatforms.length > 1} />
        </footer>
      ) : null}
      {viewerImage ? <AippImageViewer image={viewerImage} images={viewerImages} apiFetch={apiFetch} t={t} onClose={() => setViewerImage(null)} /> : null}
      {viewerVideo ? <AippVideoViewer artifact={viewerVideo.artifact} initialPoster={viewerVideo.initialPoster} apiFetch={apiFetch} t={t} onClose={() => setViewerVideo(null)} /> : null}
    </article>
  );
}

function MediaPreview({
  item,
  images,
  skillName,
  apiFetch,
  t,
}: {
  item: AippMediaItem;
  images: AippMediaItem[];
  skillName: string;
  apiFetch: ApiFetch;
  t: Translate;
}) {
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const mayHaveLocalPreview = item.kind === "image" || item.preview_available;
  const [shouldLoad, setShouldLoad] = useState(!mayHaveLocalPreview);
  const [viewerOpen, setViewerOpen] = useState(false);
  const [failed, setFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  const [remoteFallback, setRemoteFallback] = useState(false);
  const visibilityRef = useRef<HTMLDivElement | null>(null);
  const apiFetchRef = useRef(apiFetch);
  apiFetchRef.current = apiFetch;

  useEffect(() => {
    if (!mayHaveLocalPreview || shouldLoad) return;
    if (typeof IntersectionObserver === "undefined") {
      setShouldLoad(true);
      return;
    }
    const target = visibilityRef.current;
    if (!target) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) setShouldLoad(true);
    }, { rootMargin: "240px" });
    observer.observe(target);
    return () => observer.disconnect();
  }, [mayHaveLocalPreview, shouldLoad]);

  useEffect(() => {
    if (!mayHaveLocalPreview || !shouldLoad) return;
    const controller = new AbortController();
    let objectUrl: string | null = null;
    setPreviewUrl(null);
    setFailed(false);
    setRemoteFallback(false);
    void fetchAippImage(apiFetchRef.current,
      `/v1/aipps/${encodeURIComponent(skillName)}/items/${item.global_sequence}/preview`,
      controller.signal,
    )
      .then((blob) => {
        if (controller.signal.aborted) return;
        objectUrl = URL.createObjectURL(blob);
        setPreviewUrl(objectUrl);
      })
      .catch((error: unknown) => {
        if (controller.signal.aborted) return;
        if (error instanceof Error && error.message === "aipp_image_http_404" && item.kind === "image" && item.image_url) setRemoteFallback(true);
        else setFailed(true);
      });
    return () => {
      controller.abort();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [item.global_sequence, item.image_url, item.kind, mayHaveLocalPreview, shouldLoad, skillName, retry]);

  const source = previewUrl || (remoteFallback ? item.image_url : null);
  const viewerImages = images.map((entry): AippViewerImage => ({
    title: entry.title,
    filename: `media-${String(entry.global_sequence).padStart(12, "0")}.png`,
    previewUrl: `/v1/aipps/${encodeURIComponent(skillName)}/items/${entry.global_sequence}/preview`,
    downloadUrl: `/v1/aipps/${encodeURIComponent(skillName)}/items/${entry.global_sequence}/preview`,
    initialSource: entry.global_sequence === item.global_sequence && !failed ? source : null,
  }));
  return (
    <div ref={visibilityRef} className="h-full w-full">
      {source && !failed ? <>
        <button
          type="button"
          className="group relative block h-full w-full cursor-zoom-in overflow-hidden"
          onClick={() => setViewerOpen(true)}
          title={t("放大图片", "Enlarge image")}
          aria-label={t("放大图片", "Enlarge image")}
        >
          <img src={source} alt={item.title} loading="lazy" decoding="async" referrerPolicy="no-referrer" className="h-full w-full object-contain" onError={() => setFailed(true)} />
          <span className="absolute right-2 top-2 flex h-7 w-7 items-center justify-center rounded-md border border-white/20 bg-black/60 text-white/85 opacity-80 transition group-hover:opacity-100">
            <ZoomIn className="h-4 w-4" />
          </span>
        </button>
      </> : <div className="flex h-full w-full flex-col items-center justify-center gap-1 text-[var(--theme-text-muted)]">
        {shouldLoad && !failed && mayHaveLocalPreview ? <LoaderCircle role="status" aria-label={t("正在加载图片", "Loading image")} className="h-6 w-6 animate-spin" /> : <>
          {!failed ? item.kind === "video" ? <Video className="h-6 w-6" /> : <ImageIcon className="h-6 w-6" /> : null}
          <span className="text-xs">{t("暂无预览", "Preview unavailable")}</span>
        </>}
        {failed ? <button type="button" className="theme-secondary-btn px-2 py-1 text-xs" onClick={() => { setShouldLoad(true); setRetry((value) => value + 1); }}><RefreshCw className="h-3 w-3" />{t("重试", "Retry")}</button> : null}
        {failed && images.length > 1 ? <button type="button" className="theme-secondary-btn px-2 py-1 text-xs" onClick={() => setViewerOpen(true)}>{t("查看图片组", "Open gallery")}</button> : null}
      </div>}
      {viewerOpen ? <AippImageViewer image={viewerImages.find((entry) => entry.previewUrl.endsWith(`/${item.global_sequence}/preview`)) || viewerImages[0]} images={viewerImages} apiFetch={apiFetch} t={t} onClose={() => setViewerOpen(false)} /> : null}
    </div>
  );
}

export function AippMediaItemCard({
  item,
  images,
  skillName,
  apiFetch,
  t,
  lang,
  showAccountUse = false,
  selected = false,
  deleting = false,
  onToggleSelected,
  onDelete,
}: {
  item: AippMediaItem;
  images?: AippMediaItem[];
  skillName: string;
  apiFetch: ApiFetch;
  t: Translate;
  lang: "zh" | "en";
  showAccountUse?: boolean;
  selected?: boolean;
  deleting?: boolean;
  onToggleSelected?: (sequences: number[]) => void;
  onDelete?: (sequences: number[]) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [selectedImageId, setSelectedImageId] = useState(item.global_sequence);
  const gallery = images?.length ? images : [item];
  const sequences = gallery.map((entry) => entry.global_sequence);
  const selectedIndex = Math.max(0, gallery.findIndex(image => image.global_sequence === selectedImageId));
  const selectedImage = gallery[selectedIndex];
  const captionText = item.platform_text.trim();
  const publishedAt = formatPublishedAt(item.published_at, lang);
  const captionRef = useRef<HTMLParagraphElement>(null);
  const [canCollapse, setCanCollapse] = useState(false);
  const selectControl = onToggleSelected ? (
    <label className="inline-flex h-8 w-8 shrink-0 items-center justify-center">
      <input
        type="checkbox"
        className="h-4 w-4"
        checked={selected}
        onChange={() => onToggleSelected(sequences)}
        aria-label={t("选择这条记录", "Select this record")}
      />
    </label>
  ) : null;
  const deleteControl = onDelete ? (
    <button
      type="button"
      className="theme-icon-btn h-8 w-8 shrink-0 text-red-200"
      disabled={deleting}
      onClick={() => onDelete(sequences)}
      title={t("删除这条记录", "Delete this record")}
    >
      {deleting ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
    </button>
  ) : null;
  const hasControls = Boolean(selectControl || deleteControl);
  useEffect(() => {
    if (expanded) return;
    const node = captionRef.current;
    if (!node) { setCanCollapse(false); return; }
    const measure = () => setCanCollapse(node.scrollHeight > node.clientHeight + 1);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [captionText, expanded]);
  const textSections = [
    { key: "caption", label: t("帖子文案", "Post caption"), text: captionText },
  ].filter((section) => section.text);
  const hasPreview = gallery.length > 1 || selectedImage.preview_available || (selectedImage.kind === "image" && Boolean(selectedImage.image_url));
  const metricPresentation = [
    { key: "views" as const, icon: Eye, label: t("播放", "Views") },
    { key: "reads" as const, icon: FileText, label: t("阅读", "Reads") },
    { key: "likes" as const, icon: Heart, label: t("点赞", "Likes") },
    { key: "comments" as const, icon: MessageCircle, label: t("评论", "Comments") },
    { key: "favorites" as const, icon: Bookmark, label: t("收藏", "Favorites") },
    { key: "shares" as const, icon: Share2, label: t("分享", "Shares") },
    { key: "reposts" as const, icon: Repeat2, label: t("转发", "Reposts") },
    { key: "coins" as const, icon: Coins, label: t("投币", "Coins") },
    { key: "danmaku" as const, icon: MessageCircle, label: t("弹幕", "Danmaku") },
  ].flatMap(({ key, icon: Icon, label }) => {
    const metric = item.engagement?.metrics[key];
    return metric ? [{ key, Icon, label, display: metric.display, value: metric.value }] : [];
  });
  return (
    <article className="theme-panel min-w-0 overflow-hidden">
      {showAccountUse ? <div className="px-3"><AippAccountUse uses={item.account_use} t={t} /></div> : null}
      <div className={hasPreview
        ? (hasControls
          ? "grid min-w-0 grid-cols-[minmax(0,1fr)_auto] sm:grid-cols-[minmax(104px,24%)_minmax(0,1fr)_auto]"
          : "grid min-w-0 sm:grid-cols-[minmax(104px,24%)_minmax(0,1fr)]")
        : "flex min-w-0"}>
        {hasPreview ? (
          <div className="relative aspect-video max-h-36 min-h-24 overflow-hidden bg-black/20 sm:aspect-auto sm:min-h-28 sm:max-h-36">
            <div className={gallery.length > 1 ? "h-[calc(100%-2rem)]" : "h-full"}>
              <MediaPreview key={selectedImage.global_sequence} item={selectedImage} images={gallery} skillName={skillName} apiFetch={apiFetch} t={t} />
            </div>
            {gallery.length > 1 ? <div className="absolute inset-x-0 bottom-0 flex h-8 items-center justify-between border-t border-[var(--theme-border)] bg-[var(--theme-dialog-bg)] px-1 text-xs text-[var(--theme-text-strong)]">
              <button type="button" className="flex h-7 w-7 items-center justify-center disabled:opacity-30" title={t("上一张图片", "Previous image")} disabled={selectedIndex === 0} onClick={() => setSelectedImageId(gallery[selectedIndex - 1].global_sequence)}><ChevronLeft className="h-4 w-4" /></button>
              <span aria-live="polite">{selectedIndex + 1} / {gallery.length}</span>
              <button type="button" className="flex h-7 w-7 items-center justify-center disabled:opacity-30" title={t("下一张图片", "Next image")} disabled={selectedIndex === gallery.length - 1} onClick={() => setSelectedImageId(gallery[selectedIndex + 1].global_sequence)}><ChevronRight className="h-4 w-4" /></button>
            </div> : null}
          </div>
        ) : null}
        <div className={`min-w-0 p-3 sm:p-4 ${hasPreview && hasControls ? "col-span-2 row-start-2 sm:col-span-1 sm:col-start-2 sm:row-start-1" : "flex-1"}`}>
          <div className="flex min-w-0 items-start justify-between gap-2">
            <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-xs text-white/45">
              <span className="inline-flex items-center gap-1">{item.kind === "video" ? <Video className="h-3.5 w-3.5" /> : <ImageIcon className="h-3.5 w-3.5" />}{item.kind === "video" ? t("视频", "Video") : t("图片", "Image")}</span>
              <span className="break-all">{item.platform}</span>
              <span>#{item.global_sequence}</span>
              {gallery.length > 1 ? <span>{gallery.length} {t("张图片", "images")}</span> : null}
            </div>
            {hasPreview ? null : (
              <div className="flex shrink-0 items-start gap-1">
                {selectControl}
                {deleteControl}
              </div>
            )}
          </div>
          <h2 className="mt-2 line-clamp-2 break-words text-sm font-semibold leading-5 text-white/90 [overflow-wrap:anywhere]">{item.title || t("未提供标题", "Untitled")}</h2>
          <div className="mt-1.5 space-y-1 break-words text-xs leading-4 text-white/45 [overflow-wrap:anywhere]">
            <p>{publishedAt ? t("发布：", "Published: ") : item.publication_text ? t("发布（采集时显示）：", "Published (as captured): ") : t("发布：", "Published: ")}{publishedAt || item.publication_text || t("未提供", "Unavailable")}</p>
            <p>{t("采集：", "Collected: ")}{formatCollectedAt(item.discovered_at, lang)}</p>
          </div>
          {metricPresentation.length > 0 ? (
            <div className="mt-2 flex min-w-0 flex-wrap gap-x-3 gap-y-1.5 text-xs text-white/58" aria-label={t("采集时互动数据", "Engagement at capture")}>
              {metricPresentation.map(({ key, Icon, label, display, value }) => (
                <span key={key} className="inline-flex max-w-full items-center gap-1" title={`${label}: ${display}${value != null && String(value) !== display ? ` (${value})` : ""} · ${t("采集：", "Captured: ")}${formatCollectedAt(item.engagement?.captured_at || item.discovered_at, lang)}`}>
                  <Icon className="h-3.5 w-3.5 shrink-0" />
                  <span className="break-all">{label} {display}</span>
                </span>
              ))}
            </div>
          ) : null}
          {textSections.length > 0 ? (
            <div className="mt-2 space-y-2">
              {textSections.map((section) => (
                <section key={section.key} className="min-w-0">
                  <p className="text-xs font-medium text-white/45">{section.label}</p>
                  <p ref={captionRef} className={`mt-0.5 whitespace-pre-wrap break-words text-sm leading-5 text-white/72 [overflow-wrap:anywhere] ${!expanded ? "line-clamp-2" : ""}`}>
                    {section.text}
                  </p>
                </section>
              ))}
            </div>
          ) : null}
          <div className="mt-3 flex flex-wrap items-center gap-2">
            {canCollapse ? (
              <button type="button" className="theme-secondary-btn px-3 py-1.5 text-xs" onClick={() => setExpanded((current) => !current)}>
                {expanded ? t("收起", "Collapse") : t("展开全文", "Show all")}
                {expanded ? <ChevronUp className="h-3.5 w-3.5" /> : <ChevronDown className="h-3.5 w-3.5" />}
              </button>
            ) : null}
            {item.source_url ? (
              <a className="theme-secondary-btn px-3 py-1.5 text-xs" href={item.source_url} target="_blank" rel="noreferrer noopener">
              {t("查看来源", "Open source")}<ExternalLink className="h-3.5 w-3.5" />
              </a>
            ) : null}
          </div>
        </div>
        {hasPreview && hasControls ? (
          <div className="col-start-2 row-start-1 flex shrink-0 flex-col items-center gap-1 p-2 sm:col-start-3 sm:p-3">
            {selectControl}
            {deleteControl}
          </div>
        ) : null}
      </div>
    </article>
  );
}

export function AippPage({ canManage = true, lang, t, apiFetch, requestScope, orderScope, onOpenAgent, onOpenSkillStore, onSkillsChanged }: AippPageProps) {
  const isCurrent = useRequestOwner(requestScope);
  const { confirm, choose } = useUiDialog();
  const initialCatalog = useRef(
    readCachedAippCatalog(typeof window === "undefined" ? undefined : window.sessionStorage, Date.now(), requestScope),
  );
  const [catalog, setCatalog] = useState<AippCatalogItem[]>(initialCatalog.current);
  const catalogRef = useRef(initialCatalog.current);
  const catalogRequestSequence = useRef(0);
  const [selectedSkill, setSelectedSkill] = useState(() =>
    readSelectedAipp(typeof window === "undefined" ? undefined : window.localStorage),
  );
  const [catalogLoading, setCatalogLoading] = useState(initialCatalog.current.length === 0);
  const [guideSkill, setGuideSkill] = useState<string | null>(null);
  const [workbenchSkill, setWorkbenchSkill] = useState<string | null>(null);
  const [downloadSkill, setDownloadSkill] = useState<string | null>(null);
  const showGuide = guideSkill === selectedSkill;
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [page, setPage] = useState<AippMediaPageResponse | null>(null);
  const [activityPage, setActivityPage] = useState<AippTaskActivityPageResponse | null>(null);
  const [kind, setKind] = useState<"all" | "video" | "image">("all");
  const [platform, setPlatform] = useState("all");
  const [activityChannel, setActivityChannel] = useState("all");
  const [activityStatus, setActivityStatus] = useState("all");
  const [searchDraft, setSearchDraft] = useState("");
  const [searchQuery, setSearchQuery] = useState("");
  const [sortOrder, setSortOrder] = useState<"newest" | "oldest">("newest");
  const [cursor, setCursor] = useState<number | null>(null);
  const [cursorHistory, setCursorHistory] = useState<Array<number | null>>([]);
  const [selectedTaskIds, setSelectedTaskIds] = useState<string[]>([]);
  const [removingTaskIds, setRemovingTaskIds] = useState<string[]>([]);
  const [selectedCollectionSequences, setSelectedCollectionSequences] = useState<number[]>([]);
  const [removingCollectionSequences, setRemovingCollectionSequences] = useState<number[]>([]);
  const [installActionSkill, setInstallActionSkill] = useState<string | null>(null);
  const installAbortRef = useRef<AbortController | null>(null);
  const pageRequests = useRef(new PageRequestLifecycle());
  const pageRead = useRef<AbortController | null>(null);
  const apiFetchRef = useRef(apiFetch);
  const translateRef = useRef(t);
  apiFetchRef.current = apiFetch;
  translateRef.current = t;
  const selectedApp = useMemo(
    () => catalog.find((app) => app.skill_name === selectedSkill && app.installed) || null,
    [catalog, selectedSkill],
  );
  const collectionApp = selectedApp?.renderer === "collection_feed_v1";
  const standaloneWorkbench = selectedApp?.renderer === "workbench_v1";
  const showWorkbench = Boolean(selectedApp?.workbench && (standaloneWorkbench || workbenchSkill === selectedSkill));
  const hasDownloadStorage = collectionApp || selectedApp?.data_contract === "skill_task_activity_v1";
  const [storageRefresh, setStorageRefresh] = useState(0);
  const collectionDownloads = collectionApp && downloadSkill === selectedSkill;
  const activityView = selectedApp?.renderer === "task_activity_v1" || collectionDownloads;
  const isCurrentRemovalView = useRequestOwner(requestScope, JSON.stringify([selectedSkill, collectionDownloads, showGuide]));
  const installedApps = catalog.filter((app) => app.installed);
  const availableApps = catalog.filter((app) => !app.installed);
  const activityChannels = selectedApp?.task_channel_scope === "communication"
    ? (["wechat", "telegram", "whatsapp", "feishu", "lark"] as const)
    : (["ui", "wechat", "telegram", "whatsapp", "feishu", "lark"] as const);

  const applyCatalog = useCallback((apps: AippCatalogItem[]) => {
    if (!isCurrent()) return;
    catalogRef.current = apps;
    setCatalog(apps);
    writeCachedAippCatalog(
      typeof window === "undefined" ? undefined : window.sessionStorage,
      apps,
      Date.now(), requestScope,
    );
  }, [isCurrent, requestScope]);

  const fetchCatalog = useCallback(async (silent = false) => {
    if (!isCurrent()) return;
    const currentRequest = ++catalogRequestSequence.current;
    if (!silent) {
      setCatalogLoading(true);
      setError(null);
    }
    try {
      const response = await apiFetchRef.current("/v1/aipps", { cache: "no-store" });
      const body = (await response.json()) as ApiResponse<AippCatalogResponse>;
      if (currentRequest !== catalogRequestSequence.current) return;
      if (!response.ok || !body.ok || !body.data) {
        throw new Error(body.error || `aipp_catalog_http_${response.status}`);
      }
      applyCatalog(body.data.apps);
      setSelectedSkill((current) =>
        body.data?.apps.some((app) => app.skill_name === current && app.installed)
          ? current
          : "",
      );
    } catch (cause) {
      if (currentRequest !== catalogRequestSequence.current) return;
      if (!silent) {
        setError(formatUiError(cause, translateRef.current, "AiAPP 列表读取失败。", "Could not load the AiAPP catalog."));
      }
    } finally {
      if (!silent && currentRequest === catalogRequestSequence.current) setCatalogLoading(false);
    }
  }, [applyCatalog, isCurrent]);

  const updateAippInstallState = useCallback(async (app: AippCatalogItem, installed: boolean) => {
    if (!isCurrent()) return;
    if (!installed) {
      const accepted = await confirm({
        title: t("卸载应用和技能", "Uninstall app and skill"),
        message: t(
          `将卸载“${localizedAippCopy(app.titles, lang, app.default_locale)}”及对应技能 ${app.skill_name}。卸载后 Agent 和通信端将无法再调用此技能。配置和已采集数据会保留，可以从 Skill Store 重新安装。`,
          `This will uninstall "${localizedAippCopy(app.titles, lang, app.default_locale)}" and its skill ${app.skill_name}. Agent and messaging channels will no longer be able to call this skill. Configuration and collected data will be kept for reinstallation from Skill Store.`,
        ),
        confirmLabel: t("卸载应用和技能", "Uninstall app and skill"),
        cancelLabel: t("取消", "Cancel"),
        tone: "danger",
      });
      if (!accepted || !isCurrent()) return;
      const finalAccepted = await confirm({
        title: t("最后确认", "Final confirmation"),
        message: t(
          `确定继续卸载“${localizedAippCopy(app.titles, lang, app.default_locale)}”吗？再次确认后会立即提交卸载任务，对应技能将停止提供服务。`,
          `Continue uninstalling "${localizedAippCopy(app.titles, lang, app.default_locale)}"? Confirming again immediately submits the removal job and stops the associated skill from providing service.`,
        ),
        confirmLabel: t("再次确认卸载", "Confirm uninstall again"),
        cancelLabel: t("返回", "Go back"),
        tone: "danger",
      });
      if (!finalAccepted || !isCurrent()) return;
    }
    setInstallActionSkill(app.skill_name);
    const controller = new AbortController();
    installAbortRef.current = controller;
    setError(null);
    try {
      if (installed) {
        const response = await apiFetchRef.current(`/v1/aipps/${encodeURIComponent(app.skill_name)}`, { method: "POST", signal: controller.signal });
        const body = (await response.json()) as ApiResponse<{ installed: boolean }>;
        if (!response.ok || !body.ok || body.data?.installed !== true) {
          throw new Error(body.error || `aipp_install_state_http_${response.status}`);
        }
      } else {
        await removeAippAndSkill((path, init) => apiFetchRef.current(path, init), app.skill_name, { signal: controller.signal });
      }
      if (controller.signal.aborted || !isCurrent()) return;
      // Commit the acknowledged state before refreshing; stale reads must not restore removed apps.
      catalogRequestSequence.current += 1;
      applyCatalog(installed
        ? catalogRef.current.map((item) => item.skill_name === app.skill_name ? { ...item, installed } : item)
        : catalogRef.current.filter((item) => item.skill_name !== app.skill_name));
      if (installed) setSelectedSkill(app.skill_name);
      else if (selectedSkill === app.skill_name) setSelectedSkill("");
      if (!installed) onSkillsChanged?.();
      await fetchCatalog();
    } catch (cause) {
      if (controller.signal.aborted || !isCurrent()) return;
      setError(cause instanceof AippSkillRemovalError
        ? cause.pending
          ? t("卸载仍在后台处理中，请到 Skill Store 查看进度。", "Removal is still running in the background. Check progress in Skill Store.")
          : skillStoreErrorMessage(cause.code, t)
        : formatUiError(cause, t, "Ai APP 状态更新失败。", "Could not update the Ai APP."));
    } finally {
      if (!controller.signal.aborted && isCurrent()) setInstallActionSkill(null);
      if (installAbortRef.current === controller) installAbortRef.current = null;
    }
  }, [applyCatalog, confirm, fetchCatalog, isCurrent, lang, onSkillsChanged, selectedSkill, t]);

  const chooseAppToInstall = async () => {
    const skill = await choose({
      title: t("安装应用", "Install app"),
      message: t("选择要安装的应用。", "Choose an app to install."),
      cancelLabel: t("取消", "Cancel"),
      choices: availableApps.map((app) => ({
        value: app.skill_name,
        label: localizedAippCopy(app.titles, lang, app.default_locale),
        description: localizedAippCopy(app.descriptions, lang, app.default_locale),
      })),
    });
    const app = catalogRef.current.find((item) => item.skill_name === skill && !item.installed);
    if (app) await updateAippInstallState(app, true);
  };

  const fetchPage = useCallback(async (silent = false) => {
    if (!isCurrent()) return;
    if (silent && pageRead.current) return;
    const currentRequest = pageRequests.current.begin(silent);
    if (currentRequest === null) return;
    pageRead.current?.abort();
    pageRead.current = null;
    if (showGuide) { pageRequests.current.invalidate(); setLoading(false); return; }
    if (
      !selectedSkill
      || !selectedApp?.installed
      || !["collection_feed_v1", "task_activity_v1"].includes(selectedApp.renderer)
    ) {
      setPage(null);
      setActivityPage(null);
      pageRequests.current.invalidate();
      setLoading(false);
      return;
    }
    if (!silent) {
      setLoading(true);
      setError(null);
    }
    const params = new URLSearchParams({ limit: String(AIPP_PAGE_SIZE), sort_order: sortOrder });
    if (cursor != null) params.set("cursor_sequence", String(cursor));
    if (collectionDownloads) params.set("view", "downloads");
    if (!activityView) {
      if (kind !== "all") params.set("kind", kind);
      if (platform !== "all") params.set("platform", platform);
    } else {
      if (activityChannel !== "all") params.set("channel", activityChannel);
      if (activityStatus !== "all") params.set("status", activityStatus);
    }
    if (searchQuery) params.set("query", searchQuery);
    const controller = new AbortController();
    pageRead.current = controller;
    const requestApiFetch = apiFetchRef.current;
    try {
      const response = await requestApiFetch(
        `/v1/aipps/${encodeURIComponent(selectedSkill)}/items?${params.toString()}`,
        { signal: controller.signal },
      );
      const body = (await response.json()) as ApiResponse<AippMediaPageResponse | AippTaskActivityPageResponse>;
      if (!isCurrent()) return;
      if (!response.ok || !body.ok || !body.data) {
        throw new Error(body.error || `aipp_items_http_${response.status}`);
      }
      if (pageRequests.current.isCurrent(currentRequest)) {
        if (!activityView) {
          const complete = await completeCollectionPage(body.data as AippMediaPageResponse, async nextCursor => {
            const nextParams = new URLSearchParams(params);
            nextParams.set("cursor_sequence", String(nextCursor));
            const nextResponse = await requestApiFetch(`/v1/aipps/${encodeURIComponent(selectedSkill)}/items?${nextParams}`, { signal: controller.signal });
            const nextBody = await nextResponse.json() as ApiResponse<AippMediaPageResponse>;
            if (!nextResponse.ok || !nextBody.ok || !nextBody.data) throw new Error(nextBody.error || `aipp_items_http_${nextResponse.status}`);
            return nextBody.data;
          }, () => isCurrent() && pageRequests.current.isCurrent(currentRequest));
          if (!isCurrent() || !pageRequests.current.isCurrent(currentRequest)) return;
          setPage(complete);
          setActivityPage(null);
        } else {
          setActivityPage(body.data as AippTaskActivityPageResponse);
          setPage(null);
        }
      }
    } catch (cause) {
      if (!controller.signal.aborted && isCurrent() && !silent && pageRequests.current.isCurrent(currentRequest)) {
        setError(formatUiError(cause, translateRef.current, "Ai APP 内容读取失败。", "Could not load Ai APP content."));
      }
    } finally {
      if (pageRead.current === controller) pageRead.current = null;
      if (isCurrent() && pageRequests.current.finish(currentRequest)) setLoading(false);
    }
  }, [activityChannel, activityStatus, activityView, collectionDownloads, cursor, isCurrent, kind, platform, searchQuery, selectedApp?.installed, selectedApp?.renderer, selectedSkill, sortOrder, showGuide]);

  const fetchCurrentPage = useRef(fetchPage);
  fetchCurrentPage.current = fetchPage;

  const chooseRecordRemoval = async (count: number, previewsOnly: boolean) => {
    const choice = await choose({
      title: count === 1 ? t("删除这条记录", "Delete this record") : t("删除已选记录", "Delete selected records"),
      message: t(`是否同时删除这 ${count} 条记录的磁盘文件？`, `Also delete the disk files for these ${count} records?`),
      choices: [
        {
          value: "record_only",
          label: t("只移除记录", "Remove records only"),
          description: t("保留磁盘文件。", "Keep the files on disk."),
        },
        {
          value: "record_and_files",
          label: t("同时删除磁盘文件", "Also delete disk files"),
          description: previewsOnly
            ? t("删除对应的本地预览。其他记录共用的预览会保留。", "Delete the local previews. Previews shared with other records are kept.")
            : t("删除对应的下载文件，已有下载链接将失效。", "Delete the downloaded files. Existing download links will stop working."),
        },
      ],
      cancelLabel: t("取消", "Cancel"),
      tone: "danger",
    });
    if (choice === null) return null;
    return choice === "record_and_files";
  };

  const removeRecords = async (
    ids: { task_ids: string[] } | { global_sequences: number[] },
    deleteFiles: boolean,
  ) => {
    const response = await apiFetchRef.current(`/v1/aipps/${encodeURIComponent(selectedSkill)}/items/remove`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ...ids, delete_files: deleteFiles }),
    });
    const body = (await response.json()) as ApiResponse<unknown>;
    if (!response.ok || !body.ok) {
      throw new Error(body.error || `aipp_items_remove_http_${response.status}`);
    }
    if (deleteFiles && isCurrent()) setStorageRefresh((version) => version + 1);
  };

  const reportRemovalError = (cause: unknown) => {
    if (!isCurrentRemovalView()) return;
    const code = cause instanceof Error ? cause.message : "";
    if (code === "aipp_files_remove_task_active") {
      setError(t("还有任务正在处理。请等任务结束后再删除磁盘文件。", "Some tasks are still processing. Wait for them to finish before deleting disk files."));
    } else if (code === "aipp_files_remove_failed") {
      setError(t("磁盘文件未全部删除。你可以重试，或选择只移除记录。", "Some disk files could not be deleted. Try again or remove the records only."));
    } else {
      setError(formatUiError(cause, t, "记录删除失败。", "Could not delete the records."));
    }
  };

  const removeActivityItems = async (taskIds: string[]) => {
    const uniqueIds = [...new Set(taskIds.filter(Boolean))];
    if (!canManage || !isCurrentRemovalView() || !selectedSkill || uniqueIds.length === 0 || removingTaskIds.length > 0) return;
    setRemovingTaskIds(uniqueIds);
    try {
      const deleteFiles = await chooseRecordRemoval(uniqueIds.length, false);
      if (deleteFiles === null || !isCurrentRemovalView()) return;
      setError(null);
      await removeRecords({ task_ids: uniqueIds }, deleteFiles);
      if (!isCurrentRemovalView()) return;
      setSelectedTaskIds((current) => current.filter((taskId) => !uniqueIds.includes(taskId)));
      await fetchCurrentPage.current();
    } catch (cause) {
      reportRemovalError(cause);
    } finally {
      if (isCurrent()) setRemovingTaskIds([]);
    }
  };

  const removeCollectionItems = async (sequences: number[]) => {
    const uniqueIds = [...new Set(sequences.filter((sequence) => Number.isSafeInteger(sequence) && sequence > 0))];
    if (!canManage || !isCurrentRemovalView() || !selectedSkill || uniqueIds.length === 0 || removingCollectionSequences.length > 0) return;
    setRemovingCollectionSequences(uniqueIds);
    try {
      const deleteFiles = await chooseRecordRemoval(uniqueIds.length, true);
      if (deleteFiles === null || !isCurrentRemovalView()) return;
      setError(null);
      await removeRecords({ global_sequences: uniqueIds }, deleteFiles);
      if (!isCurrentRemovalView()) return;
      setSelectedCollectionSequences((current) => current.filter((sequence) => !uniqueIds.includes(sequence)));
      await fetchCurrentPage.current();
    } catch (cause) {
      reportRemovalError(cause);
    } finally {
      if (isCurrent()) setRemovingCollectionSequences([]);
    }
  };

  useEffect(() => {
    void fetchCatalog(initialCatalog.current.length > 0);
    return () => {
      catalogRequestSequence.current += 1;
      installAbortRef.current?.abort();
    };
  }, [fetchCatalog]);

  useEffect(() => {
    if (selectedSkill) window.localStorage.setItem(SELECTED_AIPP_STORAGE_KEY, selectedSkill);
    else window.localStorage.removeItem(SELECTED_AIPP_STORAGE_KEY);
    setSelectedTaskIds([]);
    setSelectedCollectionSequences([]);
    setDownloadSkill(null);
  }, [selectedSkill]);

  useEffect(() => {
    const timer = window.setTimeout(() => setSearchQuery(searchDraft.trim()), 300);
    return () => window.clearTimeout(timer);
  }, [searchDraft]);

  useEffect(() => {
    setCursor(null);
    setCursorHistory([]);
  }, [selectedSkill, kind, platform, activityChannel, activityStatus, searchQuery, sortOrder]);

  useEffect(() => {
    if (selectedApp?.task_channel_scope === "communication" && activityChannel === "ui") {
      setActivityChannel("all");
    }
  }, [activityChannel, selectedApp?.task_channel_scope]);

  useEffect(() => {
    void fetchPage();
    return () => {
      pageRequests.current.invalidate();
      pageRead.current?.abort();
      pageRead.current = null;
    };
  }, [fetchPage]);

  useEffect(() => {
    if (showGuide || !selectedSkill || !["collection_feed_v1", "task_activity_v1"].includes(selectedApp?.renderer || "")) return;
    const refreshVisiblePage = async () => {
      if (document.visibilityState !== "visible") return;
      await fetchPage(true);
    };
    const timer = window.setInterval(() => void refreshVisiblePage(), AIPP_AUTO_REFRESH_INTERVAL_MS);
    const handleVisibilityChange = () => {
      if (document.visibilityState === "visible") void refreshVisiblePage();
    };
    document.addEventListener("visibilitychange", handleVisibilityChange);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
  }, [fetchPage, selectedApp?.renderer, selectedSkill, showGuide]);
  const platforms = useMemo(
    () => Object.keys(page?.platform_states || {}).sort(),
    [page?.platform_states],
  );
  const activityItems = activityPage?.items || [];
  const measured = activityItems.filter(item => item.metrics?.calls != null);
  const pageSelectedCount = activityItems.filter((item) => selectedTaskIds.includes(item.task_id)).length;
  const allPageSelected = activityItems.length > 0 && pageSelectedCount === activityItems.length;
  const collectionGroups = groupCollectionItems(page?.items || []);
  const collectionPageSelectedCount = collectionGroups.filter((images) => (
    images.every((item) => selectedCollectionSequences.includes(item.global_sequence))
  )).length;
  const allCollectionPageSelected = collectionGroups.length > 0 && collectionPageSelectedCount === collectionGroups.length;

  const openNext = () => {
    const next = activityView
      ? activityPage?.next_cursor_sequence
      : page?.next_cursor_sequence;
    if (next == null) return;
    setCursorHistory((current) => [...current, cursor]);
    setCursor(next);
  };
  const openResultView = (downloads: boolean) => {
    setWorkbenchSkill(null);
    setGuideSkill(null);
    if (downloads === collectionDownloads) return;
    setDownloadSkill(downloads ? selectedSkill : null);
    setSelectedTaskIds([]);
    setSelectedCollectionSequences([]);
    setCursor(null);
    setCursorHistory([]);
    setActivityPage(null);
    setPage(null);
  };
  const openPrevious = () => {
    setCursorHistory((current) => {
      if (current.length === 0) return current;
      const previous = current[current.length - 1];
      setCursor(previous);
      return current.slice(0, -1);
    });
  };

  if (catalogLoading && catalog.length === 0) {
    return <div className="flex min-h-64 items-center justify-center"><LoaderCircle className="h-6 w-6 animate-spin text-white/55" /></div>;
  }

  if (catalog.length === 0) {
    return (
      <section className="theme-panel p-5 sm:p-6">
        <div className="flex items-start gap-3">
          <GalleryVerticalEnd className="mt-0.5 h-6 w-6 text-white/65" />
          <div className="min-w-0">
            <h1 className="text-lg font-semibold text-white">AiAPP</h1>
            <p className={`mt-2 text-sm leading-6 ${error ? "text-red-200" : "text-white/60"}`}>
              {error || t("尚未安装应用。", "No apps installed.")}
            </p>
            <button type="button" className="theme-secondary-btn mt-4 px-3 py-2 text-sm" onClick={onOpenSkillStore}>
              {t("打开 Skill Store", "Open Skill Store")}
            </button>
          </div>
        </div>
      </section>
    );
  }

  if (!selectedApp) {
    return (
      <section className="space-y-4">
        <header className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <p className="text-xs font-medium text-white/45">AiAPP</p>
            <h1 className="mt-1 text-xl font-semibold text-white">{t("应用", "Apps")}</h1>
          </div>
          {canManage && availableApps.length > 0 ? (
            <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" onClick={() => void chooseAppToInstall()} disabled={installActionSkill !== null}>
              {installActionSkill ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <PackagePlus className="h-4 w-4" />}
              {t("安装应用", "Install app")}
            </button>
          ) : null}
        </header>
        {error ? <p role="alert" className="text-sm text-red-200">{error}</p> : null}
        {installedApps.length === 0 ? <p className="text-sm text-[var(--theme-text-muted)]">{t("尚未安装应用。", "No apps installed.")}</p> : null}
        <AippCatalogGrid
          key={orderScope}
          apps={installedApps}
          orderScope={orderScope}
          leadingAction={
            <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" onClick={onOpenSkillStore}>
              {t("打开 Skill Store", "Open Skill Store")}
            </button>
          }
          lang={lang}
          onOpen={(app) => setSelectedSkill(app.skill_name)}
          onInstall={(app) => void updateAippInstallState(app, true)}
        />
      </section>
    );
  }

  return (
    <section className="space-y-4">
      <header className="flex flex-col justify-between gap-3 sm:flex-row sm:items-start">
        <div className="flex min-w-0 items-start gap-3">
          <button
            type="button"
            className="theme-icon-btn mt-0.5 h-9 w-9 shrink-0"
            onClick={() => setSelectedSkill("")}
            title={t("返回应用列表", "Back to apps")}
          >
            <ArrowLeft className="h-4 w-4" />
          </button>
          <div className="min-w-0">
            <p className="text-xs font-medium text-white/45">AiAPP</p>
            <h1 className="mt-1 text-xl font-semibold text-white">
              {localizedAippCopy(selectedApp.titles, lang, selectedApp.default_locale)}
            </h1>
            <p className="mt-1 max-w-3xl text-sm leading-6 text-white/58">
              {localizedAippCopy(selectedApp.descriptions, lang, selectedApp.default_locale)}
            </p>
            {hasDownloadStorage && !showGuide ? (
              <AippDownloadStorage key={`${requestScope}:${selectedSkill}`} skill={selectedSkill}
                refresh={storageRefresh} apiFetch={apiFetch} t={t} />
            ) : null}
          </div>
        </div>
        <div className="flex shrink-0 flex-wrap gap-2">
          <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" onClick={onOpenAgent}>
            <Bot className="h-4 w-4" />
            Agent
          </button>
          {!showGuide && ["collection_feed_v1", "task_activity_v1"].includes(selectedApp.renderer) ? (
            <button type="button" className="theme-icon-btn h-9 w-9" onClick={() => {
              void fetchPage();
              if (hasDownloadStorage) setStorageRefresh(value => value + 1);
            }} title={t("刷新内容", "Refresh content")}>
              <RefreshCw className={`h-4 w-4 ${loading ? "animate-spin" : ""}`} />
            </button>
          ) : null}
          {canManage && <button
            type="button"
            className="theme-icon-btn h-9 w-9 text-red-200"
            onClick={() => void updateAippInstallState(selectedApp, false)}
            disabled={installActionSkill === selectedApp.skill_name}
            title={t("卸载应用和技能", "Uninstall app and skill")}
          >
            {installActionSkill === selectedApp.skill_name ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
          </button>}
        </div>
      </header>

      <div role="tablist" aria-label={t("应用页面", "App pages")} className="flex gap-2 border-b border-[var(--theme-border)] pb-3">
        <button type="button" role="tab" aria-selected={!showGuide && !collectionDownloads && (!showWorkbench || standaloneWorkbench)} className={`${!showGuide && !collectionDownloads && (!showWorkbench || standaloneWorkbench) ? "theme-accent-btn" : "theme-secondary-btn"} px-3 py-2 text-sm`} onClick={() => openResultView(false)}><GalleryVerticalEnd className="h-4 w-4" />{standaloneWorkbench ? t("工作台", "Workspace") : t("查看结果", "Results")}</button>
        {selectedApp.workbench && !standaloneWorkbench ? <button type="button" role="tab"
          aria-selected={!showGuide && showWorkbench}
          className={`${!showGuide && showWorkbench ? "theme-accent-btn" : "theme-secondary-btn"} px-3 py-2 text-sm`}
          onClick={() => { setGuideSkill(null); setWorkbenchSkill(selectedSkill); }}>
          <FileText className="h-4 w-4" />{workbenchCopy(selectedApp.workbench.labels, lang)}
        </button> : null}
        {collectionApp ? <button type="button" role="tab" aria-selected={!showGuide && collectionDownloads}
          className={`${!showGuide && collectionDownloads ? "theme-accent-btn" : "theme-secondary-btn"} px-3 py-2 text-sm`}
          onClick={() => openResultView(true)}><Download className="h-4 w-4" />{t("下载结果", "Downloads")}</button> : null}
        <button type="button" role="tab" aria-selected={showGuide} className={`${showGuide ? "theme-accent-btn" : "theme-secondary-btn"} px-3 py-2 text-sm`} onClick={() => setGuideSkill(selectedSkill)}><BookOpen className="h-4 w-4" />{t("使用说明", "Usage guide")}</button>
      </div>
      {showGuide ? <AippUsageGuide key={selectedSkill} app={selectedApp}
        title={localizedAippCopy(selectedApp.titles, lang, selectedApp.default_locale)}
        description={localizedAippCopy(selectedApp.descriptions, lang, selectedApp.default_locale)}
        platforms={platforms} t={t} onOpenAgent={onOpenAgent} /> : showWorkbench ? (
        <AippWorkbench key={JSON.stringify([requestScope, selectedSkill, selectedApp.package_version])}
          app={selectedApp} scope={requestScope} apiFetch={apiFetch} lang={lang} t={t} sources={activityItems}
          renderArtifacts={(item) => <AippTaskActivityCard item={item} apiFetch={apiFetch} lang={lang} t={t} />} />
      ) : <>
      {selectedApp.renderer === "edition_list_v1" && <AippEditionList key={requestScope + selectedSkill} skill={selectedSkill} apiFetch={apiFetch} lang={lang} t={t} />}
      {selectedApp.renderer === "schedule_history_v1" && <AippScheduledHistory key={requestScope + selectedSkill} skill={selectedSkill} apiFetch={apiFetch} t={t} />}
      {selectedApp.renderer === "sandbox_bundle_v1" ? (
        selectedApp.data_contract === "owned_transcript_jobs_v1" ? (
          <AippTranscriptFrame key={`${selectedSkill}:${selectedApp.package_version}:${requestScope}`} skill={selectedSkill}
            version={selectedApp.package_version} lang={lang}
            title={localizedAippCopy(selectedApp.titles, lang, selectedApp.default_locale)} apiFetch={apiFetch} />
        ) : <SandboxedAipp app={selectedApp} lang={lang} apiFetch={apiFetch} requestScope={requestScope} />
      ) : null}

      {selectedApp.account_controls?.schema_version === 1 ? <AippAccountsPanel
        key={`${selectedSkill}:${requestScope}`} skill={selectedSkill} controls={selectedApp.account_controls}
        apiFetch={apiFetch} requestScope={requestScope} t={t} /> : null}

      {activityView ? <>
        <section className="theme-panel-soft p-3 sm:p-4">
          <div className="grid gap-2 sm:grid-cols-3 sm:gap-3">
            <div>
              <p className="text-xs text-white/45">{t("当前页记录", "Records on this page")}</p>
              <p className="mt-1 text-sm font-medium text-white/85">{activityPage?.page_item_count ?? 0}</p>
            </div>
            <div>
              <p className="text-xs text-white/45">{t("全部记录", "All records")}</p>
              <p className="mt-1 text-sm font-medium text-white/85">{activityPage?.total_item_count ?? 0}</p>
            </div>
            <div className="min-w-0">
              <p className="text-xs text-white/45">{t("最近更新", "Latest update")}</p>
              <p className="mt-1 truncate text-xs font-medium text-white/85">
                {activityPage?.updated_at_ms
                  ? formatCollectedAt(String(activityPage.updated_at_ms), lang)
                  : "-"}
              </p>
            </div>
          </div>
        </section>

        <div className="grid min-w-0 gap-2 lg:grid-cols-[minmax(240px,1fr)_auto_auto_auto] lg:items-center">
          <label className="relative min-w-0 flex-1">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-white/40" />
            <input
              className="theme-input w-full py-2 pl-9 pr-3 text-sm"
              value={searchDraft}
              onChange={(event) => setSearchDraft(event.target.value)}
              placeholder={t("搜索原始请求或处理结果", "Search requests or processed results")}
              maxLength={200}
            />
          </label>
          <select className="theme-input w-full min-w-0 py-2 text-sm lg:w-auto lg:min-w-32" value={activityChannel} onChange={(event) => setActivityChannel(event.target.value)}>
            <option value="all">{t("全部通信端", "All channels")}</option>
            {activityChannels.map((channel) => (
              <option key={channel} value={channel}>{activityChannelLabel(channel, t)}</option>
            ))}
          </select>
          <select className="theme-input w-full min-w-0 py-2 text-sm lg:w-auto lg:min-w-28" value={activityStatus} onChange={(event) => setActivityStatus(event.target.value)}>
            <option value="all">{t("全部状态", "All statuses")}</option>
            {(["succeeded", "running", "failed", "canceled", "timeout"] as const).map((status) => (
              <option key={status} value={status}>{activityStatusLabel(status, t)}</option>
            ))}
          </select>
          <select
            className="theme-input w-full min-w-0 py-2 text-sm lg:w-auto lg:min-w-36"
            value={sortOrder}
            onChange={(event) => setSortOrder(event.target.value as "newest" | "oldest")}
            aria-label={t("按处理时间排序", "Sort by processing time")}
          >
            <option value="newest">{t("最新优先", "Newest first")}</option>
            <option value="oldest">{t("最早优先", "Oldest first")}</option>
          </select>
        </div>

        {error ? <div className="rounded-lg border border-red-400/20 bg-red-500/8 px-4 py-3 text-sm text-red-100">{error}</div> : null}

        {canManage ? <div className="flex min-w-0 flex-wrap items-center gap-2">
          <label className="theme-secondary-btn gap-2 px-3 py-2 text-sm">
            <input
              type="checkbox"
              className="h-4 w-4"
              checked={allPageSelected}
              disabled={activityItems.length === 0 || removingTaskIds.length > 0}
              onChange={() => {
                setSelectedTaskIds((current) => {
                  if (allPageSelected) return current.filter((taskId) => !activityItems.some((item) => item.task_id === taskId));
                  const merged = new Set(current);
                  for (const item of activityItems) merged.add(item.task_id);
                  return [...merged];
                });
              }}
            />
            {t("本页全选", "Select this page")}
          </label>
          {selectedTaskIds.length > 0 ? (
            <button
              type="button"
              className="theme-secondary-btn px-3 py-2 text-sm text-red-200"
              disabled={removingTaskIds.length > 0}
              onClick={() => void removeActivityItems(selectedTaskIds)}
            >
              {removingTaskIds.length > 0 ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
              {t(`删除已选 ${selectedTaskIds.length} 条`, `Delete ${selectedTaskIds.length} selected`)}
            </button>
          ) : null}
        </div> : null}

        <div className={AIPP_RESULT_GRID_CLASS} aria-busy={loading}>
          {measured.length > 0 && <p className="col-span-full text-xs text-[var(--theme-text-muted)]">
            {t("本页有用量记录的任务", "Tasks with usage on this page")} {measured.length}/{activityItems.length}
            {" · "}{t("模型调用合计", "Total model calls")} {measured.reduce((sum, item) => sum + (item.metrics?.calls ?? 0), 0)}
          </p>}
          {activityItems.map((item) => (
            <AippTaskActivityCard
              key={item.task_id}
              showAccountUse={selectedApp?.account_controls?.schema_version === 1}
              item={item}
              apiFetch={apiFetch}
              t={t}
              lang={lang}
              selected={selectedTaskIds.includes(item.task_id)}
              deleting={removingTaskIds.includes(item.task_id)}
              onToggleSelected={canManage ? (taskId) => {
                setSelectedTaskIds((current) => (
                  current.includes(taskId)
                    ? current.filter((value) => value !== taskId)
                    : [...current, taskId]
                ));
              } : undefined}
              onDelete={canManage ? (taskId) => void removeActivityItems([taskId]) : undefined}
            />
          ))}
          {!loading && activityItems.length === 0 ? (
            <div className="theme-panel-soft col-span-full flex min-h-40 flex-col items-center justify-center gap-2 p-5 text-center text-sm text-white/55">
              <Download className="h-7 w-7" />
              <span>{collectionDownloads
                ? t("还没有下载记录。在 Agent 中明确要求采集并下载后，结果会显示在这里。", "No downloads yet. Ask the Agent to collect and download posts to see results here.")
                : t("还没有符合条件的媒体处理记录。", "No media processing records match these filters.")}</span>
            </div>
          ) : null}
        </div>

        <div className="flex items-center justify-between gap-3">
          <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={cursorHistory.length === 0 || loading} onClick={openPrevious}>{t("上一页", "Previous")}</button>
          {loading ? <LoaderCircle className="h-5 w-5 animate-spin text-white/45" /> : <span className="text-xs text-white/40">{t(`当前页 ${activityPage?.page_item_count ?? 0} · 全部 ${activityPage?.total_item_count ?? 0}`, `This page ${activityPage?.page_item_count ?? 0} · All ${activityPage?.total_item_count ?? 0}`)}</span>}
          <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={activityPage?.next_cursor_sequence == null || loading} onClick={openNext}>{t("下一页", "Next")}</button>
        </div>
      </> : null}

      {!collectionApp || collectionDownloads ? null : <>

      <section className="theme-panel-soft p-3 sm:p-4">
        <div className="grid gap-2 sm:grid-cols-3 sm:gap-3">
          <div><p className="text-xs text-white/45">{t("当前状态", "Current status")}</p><p className="mt-1 text-sm font-medium text-white/85">{page?.active_run ? t("正在采集", "Collecting") : t("空闲", "Idle")}</p></div>
          <div><p className="text-xs text-white/45">{t("当前结果", "Current results")}</p><p className="mt-1 text-sm font-medium text-white/85">{page?.matching_total ?? 0}</p></div>
          <div className="min-w-0"><p className="text-xs text-white/45">{t("数据更新时间", "Data updated")}</p><p className="mt-1 truncate text-xs font-medium text-white/85" title={formatCollectedAt(page?.updated_at || null, lang)}>{formatCollectedAt(page?.updated_at || null, lang)}</p></div>
        </div>
      </section>

      <div className="grid min-w-0 gap-2 lg:grid-cols-[minmax(240px,1fr)_auto_auto_auto] lg:items-center">
        <label className="relative min-w-0 flex-1">
          <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-white/40" />
          <input
            className="theme-input w-full py-2 pl-9 pr-3 text-sm"
            value={searchDraft}
            onChange={(event) => setSearchDraft(event.target.value)}
            placeholder={t("搜索标题或帖子文案", "Search titles or post captions")}
            maxLength={200}
          />
        </label>
        <div className="flex min-w-0 gap-2 overflow-x-auto pb-0.5 lg:pb-0">
          {(["all", "video", "image"] as const).map((value) => (
            <button key={value} type="button" className={kind === value ? "theme-accent-btn shrink-0 px-3 py-2 text-xs" : "theme-secondary-btn shrink-0 px-3 py-2 text-xs"} onClick={() => setKind(value)}>
              {value === "all" ? t("全部", "All") : value === "video" ? t("视频", "Videos") : t("图片", "Images")}
            </button>
          ))}
        </div>
        {platforms.length > 1 ? (
          <select aria-label={t("按平台筛选", "Filter by platform")} className="theme-input w-full min-w-0 py-2 text-sm lg:w-auto lg:min-w-36" value={platform} onChange={(event) => setPlatform(event.target.value)}>
            <option value="all">{t("全部平台", "All platforms")}</option>
            {platforms.map((name) => <option key={name} value={name}>{name}</option>)}
          </select>
        ) : null}
        <select
          className="theme-input w-full min-w-0 py-2 text-sm lg:w-auto lg:min-w-44"
          value={sortOrder}
          onChange={(event) => setSortOrder(event.target.value as "newest" | "oldest")}
          aria-label={t("按采集时间排序", "Sort by collection time")}
        >
          <option value="newest">{t("采集时间：最新优先", "Collected: newest first")}</option>
          <option value="oldest">{t("采集时间：最早优先", "Collected: oldest first")}</option>
        </select>
      </div>

      {error ? <div className="rounded-lg border border-red-400/20 bg-red-500/8 px-4 py-3 text-sm text-red-100">{error}</div> : null}

      {canManage ? <div className="flex min-w-0 flex-wrap items-center gap-2">
        <label className="theme-secondary-btn gap-2 px-3 py-2 text-sm">
          <input
            type="checkbox"
            className="h-4 w-4"
            checked={allCollectionPageSelected}
            disabled={collectionGroups.length === 0 || removingCollectionSequences.length > 0}
            onChange={() => {
              setSelectedCollectionSequences((current) => {
                const pageSequences = collectionGroups.flatMap((images) => images.map((item) => item.global_sequence));
                if (allCollectionPageSelected) return current.filter((sequence) => !pageSequences.includes(sequence));
                return [...new Set([...current, ...pageSequences])];
              });
            }}
          />
          {t("本页全选", "Select this page")}
        </label>
        {selectedCollectionSequences.length > 0 ? (
          <button
            type="button"
            className="theme-secondary-btn px-3 py-2 text-sm text-red-200"
            disabled={removingCollectionSequences.length > 0}
            onClick={() => void removeCollectionItems(selectedCollectionSequences)}
          >
            {removingCollectionSequences.length > 0 ? <LoaderCircle className="h-4 w-4 animate-spin" /> : <Trash2 className="h-4 w-4" />}
            {t(`删除已选 ${selectedCollectionSequences.length} 条`, `Delete ${selectedCollectionSequences.length} selected`)}
          </button>
        ) : null}
      </div> : null}

      <div className={AIPP_RESULT_GRID_CLASS} aria-busy={loading}>
        {collectionGroups.map((images) => (
          <AippMediaItemCard
            key={collectionGroupKey(images[0])}
            showAccountUse={selectedApp?.account_controls?.schema_version === 1}
            item={images[0]}
            images={images}
            skillName={selectedSkill}
            apiFetch={apiFetch}
            t={t}
            lang={lang}
            selected={images.every((item) => selectedCollectionSequences.includes(item.global_sequence))}
            deleting={images.some((item) => removingCollectionSequences.includes(item.global_sequence))}
            onToggleSelected={canManage ? (sequences) => {
              setSelectedCollectionSequences((current) => {
                const allSelected = sequences.every((sequence) => current.includes(sequence));
                if (allSelected) return current.filter((sequence) => !sequences.includes(sequence));
                return [...new Set([...current, ...sequences])];
              });
            } : undefined}
            onDelete={canManage ? (sequences) => void removeCollectionItems(sequences) : undefined}
          />
        ))}
        {!loading && page?.items.length === 0 ? (
          <div className="theme-panel-soft col-span-full flex min-h-40 flex-col items-center justify-center gap-2 p-5 text-center text-sm text-white/55">
            <GalleryVerticalEnd className="h-7 w-7" />
            <span>{t("还没有符合条件的采集内容。", "No collected content matches these filters.")}</span>
          </div>
        ) : null}
      </div>

      <div className="flex items-center justify-between gap-3">
        <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={cursorHistory.length === 0 || loading} onClick={openPrevious}>{t("上一页", "Previous")}</button>
        {loading ? <LoaderCircle className="h-5 w-5 animate-spin text-white/45" /> : <span className="text-xs text-white/40">{t(`第 ${cursorHistory.length + 1} 页 · ${collectionGroups.length} 篇`, `Page ${cursorHistory.length + 1} · ${collectionGroups.length} posts`)}</span>}
        <button type="button" className="theme-secondary-btn px-3 py-2 text-sm" disabled={page?.next_cursor_sequence == null || loading} onClick={openNext}>{t("下一页", "Next")}</button>
      </div>
      </>}
      </>}
    </section>
  );
}
