const fs = require("fs");
const path = require("path");
const crypto = require("crypto");
const express = require("express");
const TOML = require("toml");
const qrcode = require("qrcode-terminal");
const QRCode = require("qrcode");
const pino = require("pino");
const { MediaPreflightError, resolveOutboundLimit, validateOutboundFile } = require("./media-preflight.js");
const {
  default: makeWASocket,
  DisconnectReason,
  useMultiFileAuthState,
  fetchLatestBaileysVersion,
  downloadMediaMessage,
} = require("@whiskeysockets/baileys");

const log = pino({ level: process.env.WA_WEB_LOG_LEVEL || "info" });
const bridgeStartedAtMs = Date.now();
const WA_WEB_ADAPTER_MODE = "experimental_unofficial";
const WA_WEB_TRANSPORT = "baileys";
const PROACTIVE_DELIVERY_SOURCES = new Set(["scheduled_task", "proactive_notice"]);

function loadConfig() {
  const workspaceRoot = path.resolve(process.env.APP_WORKSPACE_ROOT || path.join(__dirname, "..", ".."));
  const cfgPath = path.resolve(process.env.APP_CONFIG_PATH || path.join(workspaceRoot, "configs", "config.toml"));
  const raw = fs.readFileSync(cfgPath, "utf8");
  const baseCfg = TOML.parse(raw);
  const channelConfigDir = path.resolve(
    process.env.APP_CHANNEL_CONFIG_DIR || path.join(workspaceRoot, "configs", "channels")
  );
  const waSplitPath = path.join(channelConfigDir, "whatsapp-cloud.toml");
  let splitCfg = {};
  if (fs.existsSync(waSplitPath)) {
    splitCfg = TOML.parse(fs.readFileSync(waSplitPath, "utf8"));
  }
  const waWebSplitPath = path.join(channelConfigDir, "whatsapp-web.toml");
  let waWebCfg = {};
  if (fs.existsSync(waWebSplitPath)) {
    waWebCfg = TOML.parse(fs.readFileSync(waWebSplitPath, "utf8"));
  }
  const webdSplitPath = path.join(channelConfigDir, "webd.toml");
  let webdCfg = {};
  if (fs.existsSync(webdSplitPath)) {
    webdCfg = TOML.parse(fs.readFileSync(webdSplitPath, "utf8"));
  }
  const cfg = { ...baseCfg, ...webdCfg, ...splitCfg, ...waWebCfg };
  const clawdBaseUrl = normalizeInternalApiBaseUrl(
    process.env.APP_INTERNAL_API_BASE_URL || cfg?.webd?.upstream
  );
  const ww = cfg?.whatsapp_web || {};
  const waCloud = cfg?.whatsapp || {};
  const language = String(ww.language || "en-US").trim() || "en-US";
  const configuredI18nPath = String(ww.i18n_path || "").trim();
  const languageI18nPath = path.join(workspaceRoot, "configs", "i18n", `whatsapp-webd.${language}.toml`);
  const i18nPath = configuredI18nPath
    ? path.resolve(workspaceRoot, configuredI18nPath)
    : languageI18nPath;
  let i18n = {};
  if (fs.existsSync(languageI18nPath)) {
    i18n = TOML.parse(fs.readFileSync(languageI18nPath, "utf8"))?.dict || {};
  } else if (fs.existsSync(i18nPath)) {
    i18n = TOML.parse(fs.readFileSync(i18nPath, "utf8"))?.dict || {};
  }

  return {
    workspaceRoot,
    clawdBaseUrl,
    enabled: !!ww.enabled,
    bridgeListen: String(ww.bridge_listen || "127.0.0.1:8092"),
    authDir: path.join(workspaceRoot, String(ww.auth_dir || "data/wa-web-auth")),
    quickResultWaitSeconds: Number(ww.quick_result_wait_seconds || 3),
    allowProactiveSend: ww.allow_proactive_send === true,
    allowlist: new Set((ww.allowlist || []).map((v) => String(v).trim()).filter(Boolean)),
    admins: new Set((ww.admins || []).map((v) => String(v).trim()).filter(Boolean)),
    i18n,
    imageInboxDir: path.join(workspaceRoot, String(waCloud.image_inbox_dir || "image/upload")),
    audioInboxDir: path.join(workspaceRoot, String(waCloud.audio_inbox_dir || "audio/upload")),
    artifactOutboxDir: path.join(
      workspaceRoot,
      String(ww.artifact_outbox_dir || ".agent-runtime/artifacts/channel-outbox/whatsapp-web")
    ),
    maxOutboundImageBytes: resolveOutboundLimit(ww.max_outbound_image_bytes, 0),
    maxOutboundVideoBytes: resolveOutboundLimit(ww.max_outbound_video_bytes, 100 * 1024 * 1024),
    maxOutboundAudioBytes: resolveOutboundLimit(ww.max_outbound_audio_bytes, 0),
    maxOutboundFileBytes: resolveOutboundLimit(ww.max_outbound_file_bytes, 2 * 1024 * 1024 * 1024),
  };
}

function parseListenAddress(raw, defaultPort) {
  const value = String(raw || "").trim();
  const ipv6 = value.match(/^\[([^\]]+)\](?::([0-9]+))?$/);
  if (ipv6) {
    return { host: ipv6[1], port: Number(ipv6[2] || defaultPort) };
  }
  const separator = value.lastIndexOf(":");
  if (separator > 0) {
    return { host: value.slice(0, separator), port: Number(value.slice(separator + 1) || defaultPort) };
  }
  return { host: value || "127.0.0.1", port: Number(defaultPort) };
}

function normalizeInternalApiBaseUrl(raw) {
  const value = String(raw || "").trim();
  if (!value) throw new Error("internal API base URL is missing");
  const parsed = new URL(value);
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    throw new Error("internal API base URL must use http or https");
  }
  if (parsed.username || parsed.password) {
    throw new Error("internal API base URL must not contain credentials");
  }
  if ((parsed.pathname && parsed.pathname !== "/") || parsed.search || parsed.hash) {
    throw new Error("internal API base URL must not contain a path, query, or fragment");
  }
  return parsed.toString().replace(/\/$/, "");
}

function isLoopbackHost(host) {
  const normalized = String(host || "").trim().toLowerCase();
  return normalized === "127.0.0.1" || normalized === "localhost" || normalized === "::1";
}

const cfg = loadConfig();
let sock = null;
const inboundDedup = new Map();
const DEDUP_WINDOW_MS = 10 * 60 * 1000;
const outboundMessageIds = new Map();
const pendingOutboundMessages = new Map();
const OUTBOUND_DEDUP_WINDOW_MS = 10 * 60 * 1000;
const PENDING_OUTBOUND_WINDOW_MS = 30 * 1000;
const waLoginState = {
  phase: "starting",
  connected: false,
  qrRaw: null,
  qrDataUrl: null,
  lastUpdateTs: Date.now(),
  lastErrorCode: null,
  lastDiagnosticId: null,
};
const expectingKeyReply = new Set();

function adapterDiagnosticId(operation, material) {
  const digest = crypto
    .createHash("sha256")
    .update(`whatsapp_web\u0000${operation}\u0000${String(material || "unknown")}`)
    .digest("hex")
    .slice(0, 24);
  return `whatsapp-web:${digest}`;
}

function adapterError(errorCode, operation, material, retryable = false) {
  return {
    ok: false,
    error_code: String(errorCode || "adapter_error"),
    diagnostic_id: adapterDiagnosticId(operation, material),
    retryable: Boolean(retryable),
  };
}

function outboundFailureResponse(err) {
  if (err instanceof MediaPreflightError) {
    return {
      status: 422,
      body: {
        ...adapterError(err.error_code, "send_result", err.message, false),
        message_key: err.message_key,
        actual_bytes: err.actual_bytes,
        max_bytes: err.max_bytes,
      },
    };
  }
  return {
    status: 500,
    body: adapterError("adapter_send_failed", "send_result", String(err?.message || err), true),
  };
}

function updateLoginState(phase, options = {}) {
  waLoginState.phase = phase;
  waLoginState.connected = phase === "connected";
  waLoginState.lastUpdateTs = Date.now();
  if (options.clearQr === true) {
    waLoginState.qrRaw = null;
    waLoginState.qrDataUrl = null;
  }
  if (options.errorCode) {
    waLoginState.lastErrorCode = String(options.errorCode);
    waLoginState.lastDiagnosticId = adapterDiagnosticId(
      String(options.operation || "login_state"),
      String(options.diagnosticMaterial || options.errorCode)
    );
  } else {
    waLoginState.lastErrorCode = null;
    waLoginState.lastDiagnosticId = null;
  }
}

function loginStatusSnapshot() {
  return {
    ok: true,
    adapter_mode: WA_WEB_ADAPTER_MODE,
    official_bot_api: false,
    transport: WA_WEB_TRANSPORT,
    phase: waLoginState.phase,
    connected: waLoginState.connected,
    qr_ready: Boolean(waLoginState.qrDataUrl),
    qr_data_url: waLoginState.qrDataUrl,
    last_update_ts: waLoginState.lastUpdateTs,
    last_error_code: waLoginState.lastErrorCode,
    last_diagnostic_id: waLoginState.lastDiagnosticId,
    proactive_send_enabled: cfg.allowProactiveSend,
    local_safety_limits: {
      image_bytes: cfg.maxOutboundImageBytes,
      video_bytes: cfg.maxOutboundVideoBytes,
      audio_bytes: cfg.maxOutboundAudioBytes,
      file_bytes: cfg.maxOutboundFileBytes,
    },
  };
}

function normalizeDeliverySource(value) {
  return String(value || "unknown").trim().toLowerCase() || "unknown";
}

function deliverySourceAllowed(source, allowProactiveSend) {
  const normalized = normalizeDeliverySource(source);
  if (PROACTIVE_DELIVERY_SOURCES.has(normalized)) return allowProactiveSend === true;
  return normalized === "immediate_daemon" || normalized === "background_completion";
}

function tr(key, fallback, vars = {}) {
  let text = String(cfg.i18n?.[key] || fallback);
  for (const [name, value] of Object.entries(vars)) {
    text = text.split(`{${name}}`).join(String(value));
  }
  return text;
}

function cleanupDedup(now = Date.now()) {
  for (const [k, ts] of inboundDedup.entries()) {
    if (now - ts > DEDUP_WINDOW_MS) {
      inboundDedup.delete(k);
    }
  }
}

function dedupInboundKey(msg) {
  const id = String(msg?.key?.id || "").trim();
  if (id) return `wa_web_msg:${id}`;
  const jid = normalizeJid(msg?.key?.remoteJid);
  const text = extractTextContent(msg?.message || {});
  const type = Object.keys(msg?.message || {}).sort().join(",");
  return `wa_web_fallback:${jid}:${type}:${text}`;
}

function shouldProcessInbound(msg) {
  const key = dedupInboundKey(msg);
  if (!key) return true;
  const now = Date.now();
  cleanupDedup(now);
  const last = inboundDedup.get(key);
  if (typeof last === "number" && now - last <= DEDUP_WINDOW_MS) {
    return false;
  }
  inboundDedup.set(key, now);
  return true;
}

function stableUserId(input) {
  const digest = crypto.createHash("sha256").update(input).digest();
  const n = digest.readBigUInt64BE(0) & BigInt("0x7fffffffffffffff");
  const maxSafe = BigInt(Number.MAX_SAFE_INTEGER);
  return Number(n % maxSafe);
}

function isAllowed(jid) {
  if (cfg.allowlist.size === 0 && cfg.admins.size === 0) return true;
  return cfg.allowlist.has(jid) || cfg.admins.has(jid);
}

function normalizeJid(jid) {
  if (!jid) return "";
  return String(jid).trim();
}

function canonicalUserJid(jid) {
  return normalizeJid(jid).replace(/^([^:@]+):\d+@/, "$1@");
}

function isSameAccountJid(remoteJid, ownId, ownLid) {
  const remote = canonicalUserJid(remoteJid);
  if (!remote) return false;
  return [ownId, ownLid]
    .map(canonicalUserJid)
    .filter(Boolean)
    .some((candidate) => candidate === remote);
}

function messageTimestampSeconds(msg) {
  const value = msg?.messageTimestamp;
  if (typeof value === "number") return Number.isFinite(value) ? Math.floor(value) : null;
  if (typeof value === "bigint") return Number(value);
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? Math.floor(parsed) : null;
  }
  if (value && typeof value.toNumber === "function") {
    const parsed = value.toNumber();
    return Number.isFinite(parsed) ? Math.floor(parsed) : null;
  }
  return null;
}

function shouldProcessUpsertMessage(msg, type, ownId, ownLid, startedAtMs, nowMs = Date.now()) {
  if (type === "notify") return true;
  if (type !== "append" || !msg?.key?.fromMe) return false;
  if (!isSameAccountJid(msg.key.remoteJid, ownId, ownLid)) return false;
  const timestampSeconds = messageTimestampSeconds(msg);
  if (timestampSeconds === null) return false;
  const earliestSeconds = Math.floor(startedAtMs / 1000) - 10;
  const latestSeconds = Math.floor(nowMs / 1000) + 300;
  return timestampSeconds >= earliestSeconds && timestampSeconds <= latestSeconds;
}

function outboundContentKey(jid, content) {
  const target = canonicalUserJid(jid);
  if (typeof content?.text === "string") return `${target}:text:${content.text}`;
  if (content?.image) return `${target}:image`;
  if (content?.audio) return `${target}:audio`;
  if (content?.document) return `${target}:document`;
  return "";
}

function inboundContentKey(msg) {
  const target = canonicalUserJid(msg?.key?.remoteJid);
  const message = msg?.message || {};
  const text = extractTextContent(message);
  if (text) return `${target}:text:${text}`;
  if (message.imageMessage) return `${target}:image`;
  if (message.audioMessage) return `${target}:audio`;
  if (message.documentMessage) return `${target}:document`;
  return "";
}

function cleanupOutboundTracking(now = Date.now()) {
  for (const [id, ts] of outboundMessageIds.entries()) {
    if (now - ts > OUTBOUND_DEDUP_WINDOW_MS) outboundMessageIds.delete(id);
  }
  for (const [key, timestamps] of pendingOutboundMessages.entries()) {
    const fresh = timestamps.filter((ts) => now - ts <= PENDING_OUTBOUND_WINDOW_MS);
    if (fresh.length > 0) pendingOutboundMessages.set(key, fresh);
    else pendingOutboundMessages.delete(key);
  }
}

function rememberPendingOutbound(key, now = Date.now()) {
  if (!key) return;
  cleanupOutboundTracking(now);
  const timestamps = pendingOutboundMessages.get(key) || [];
  timestamps.push(now);
  pendingOutboundMessages.set(key, timestamps);
}

function consumePendingOutbound(key, now = Date.now()) {
  if (!key) return false;
  cleanupOutboundTracking(now);
  const timestamps = pendingOutboundMessages.get(key);
  if (!timestamps?.length) return false;
  timestamps.shift();
  if (timestamps.length === 0) pendingOutboundMessages.delete(key);
  return true;
}

function isBridgeOutboundMessage(msg) {
  const now = Date.now();
  cleanupOutboundTracking(now);
  const id = String(msg?.key?.id || "").trim();
  if (id && outboundMessageIds.has(id)) {
    outboundMessageIds.delete(id);
    consumePendingOutbound(inboundContentKey(msg), now);
    return true;
  }
  return consumePendingOutbound(inboundContentKey(msg), now);
}

function isSelfChatMessage(msg) {
  if (!msg?.key?.fromMe || !sock?.user?.id) return false;
  return isSameAccountJid(msg.key.remoteJid, sock.user.id, sock.user.lid);
}

async function sendWaMessage(jid, content) {
  if (!sock) throw new Error("wa socket not ready");
  const pendingKey = outboundContentKey(jid, content);
  rememberPendingOutbound(pendingKey);
  try {
    const sent = await sock.sendMessage(jid, content);
    const id = String(sent?.key?.id || "").trim();
    if (id) outboundMessageIds.set(id, Date.now());
    return sent;
  } catch (error) {
    consumePendingOutbound(pendingKey);
    throw error;
  }
}

function isGroupJid(jid) {
  return normalizeJid(jid).endsWith("@g.us");
}

function extractTextContent(message) {
  if (!message) return "";
  return (
    message.conversation ||
    message.extendedTextMessage?.text ||
    message.imageMessage?.caption ||
    message.videoMessage?.caption ||
    ""
  ).trim();
}

function extractBindKeyCandidate(text, expectReply) {
  const trimmed = String(text || "").trim();
  if (trimmed.toLowerCase().startsWith("/key")) {
    const candidate = trimmed.slice(4).trim();
    return candidate || null;
  }
  if (expectReply && trimmed && !trimmed.startsWith("/")) return trimmed;
  return null;
}

function fetchCore(apiPath, options = {}) {
  const url = new URL(`${cfg.clawdBaseUrl}${apiPath}`);
  const headers = { ...options.headers };
  if (apiPath.startsWith("/v1/internal/channel/") &&
      ["http:", "https:"].includes(url.protocol) &&
      ["127.0.0.1", "[::1]", "localhost"].includes(url.hostname) &&
      !url.username && !url.password) {
    try {
      const keyPath = path.join(cfg.workspaceRoot, ".pids", "channel-access.key");
      const descriptor = fs.openSync(keyPath, fs.constants.O_RDONLY | fs.constants.O_NOFOLLOW | fs.constants.O_NONBLOCK);
      try {
        const metadata = fs.fstatSync(descriptor);
        if (metadata.isFile() && metadata.size === 64 && (metadata.mode & 0o077) === 0) {
          const key = fs.readFileSync(descriptor, "utf8");
          if (/^[a-f0-9]{64}$/.test(key)) headers["x-agent-channel-access"] = key;
        }
      } finally {
        fs.closeSync(descriptor);
      }
    } catch {
      // The core denies requests without the host credential.
    }
  }
  return fetch(url.href, { ...options, headers, redirect: "manual" });
}

async function resolveIdentity(externalUserId, externalChatId) {
  const resp = await fetchCore("/v1/internal/channel/resolve", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      channel: "whatsapp",
      external_user_id: externalUserId,
      external_chat_id: externalChatId,
    }),
  });
  const body = await resp.json();
  if (!resp.ok || !body.ok) {
    throw new Error(`resolve channel identity failed: ${body.error || resp.status}`);
  }
  return body.data?.identity || null;
}

async function bindIdentity(externalUserId, externalChatId, userKey) {
  const resp = await fetchCore("/v1/internal/channel/bind", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      channel: "whatsapp",
      external_user_id: externalUserId,
      external_chat_id: externalChatId,
      user_key: String(userKey || "").trim(),
    }),
  });
  const body = await resp.json();
  if (resp.status === 401) return null;
  if (!resp.ok) {
    throw new Error(`bind channel identity failed: ${body.error || resp.status}`);
  }
  if (!body.ok || !body.data?.identity?.user_key) return null;
  return body.data;
}

function buildRelPath(absPath) {
  return path.relative(cfg.workspaceRoot, absPath).split(path.sep).join("/");
}

function ensureParentDir(filePath) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
}

function resetWaLoginState() {
  updateLoginState("logged_out", { clearQr: true });
}

function buildSubmitTaskBody(
  externalUserId,
  externalChatId,
  kind,
  payload,
  identity,
  messageId = null,
  idempotencyKey = null
) {
  const userId = Number(identity?.user_id || stableUserId(externalUserId));
  const userKey = String(identity?.user_key || "").trim();
  if (!userKey) throw new Error("bound user key is required");
  const stableMessageId = String(messageId || "").trim();
  const attachments = Array.isArray(payload?.attachments)
    ? payload.attachments
    : [];
  return {
    user_id: userId,
    chat_id: userId,
    user_key: userKey,
    channel: "whatsapp",
    external_user_id: externalUserId,
    external_chat_id: externalChatId,
    ingress: {
      schema_version: 1,
      channel: "whatsapp",
      adapter: "whatsapp_web",
      external_user_id: externalUserId,
      external_chat_id: externalChatId,
      ...(stableMessageId ? { message_id: stableMessageId } : {}),
      reply_target: { kind: "chat", external_id: externalChatId },
      locale: cfg.language,
      ...(attachments.length ? { attachments } : {}),
    },
    idempotency_key:
      idempotencyKey ||
      (stableMessageId ? `whatsapp_web:${stableMessageId}` : null),
    kind,
    payload: {
      adapter: "whatsapp_web",
      ...(payload || {}),
    },
  };
}

async function submitTask(
  externalUserId,
  externalChatId,
  kind,
  payload,
  identity,
  messageId = null
) {
  const body = buildSubmitTaskBody(
    externalUserId,
    externalChatId,
    kind,
    payload,
    identity,
    messageId
  );
  const userKey = body.user_key;
  const resp = await fetchCore("/v1/tasks", {
    method: "POST",
    headers: { "content-type": "application/json", "x-agent-key": userKey },
    body: JSON.stringify(body),
  });
  const text = await resp.text();
  if (!resp.ok) {
    throw new Error(`submit task http ${resp.status}: ${text}`);
  }
  const parsed = JSON.parse(text);
  if (!parsed.ok || !parsed.data?.task_id) {
    throw new Error(`submit task rejected: ${parsed.error || "unknown"}`);
  }
  return String(parsed.data.task_id);
}

async function storePendingRequest(
  externalUserId,
  externalChatId,
  messageId,
  text,
  mediaType = null
) {
  const prompt = String(text || "").trim();
  const stableMessageId = String(messageId || "").trim();
  const stableMediaType = String(mediaType || "").trim();
  if ((!prompt && !stableMediaType) || !stableMessageId) return null;
  const idempotencyKey = `pending:whatsapp_web:${stableMessageId}`;
  const request = {
    user_id: null,
    chat_id: null,
    user_key: null,
    channel: "whatsapp",
    external_user_id: externalUserId,
    external_chat_id: externalChatId,
    ingress: {
      schema_version: 1,
      channel: "whatsapp",
      adapter: "whatsapp_web",
      external_user_id: externalUserId,
      external_chat_id: externalChatId,
      message_id: stableMessageId,
      reply_target: { kind: "chat", external_id: externalChatId },
      locale: cfg.language,
      attachments: stableMediaType
        ? [
            {
              kind: stableMediaType,
              path: `provider://whatsapp_web/${stableMessageId}`,
            },
          ]
        : [],
    },
    idempotency_key: idempotencyKey,
    kind: "ask",
    payload: { text: prompt, adapter: "whatsapp_web" },
  };
  const resp = await fetchCore("/v1/internal/channel/pending-request", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      idempotency_key: idempotencyKey,
      request,
    }),
  });
  const body = await resp.json();
  if (!resp.ok || !body.ok) {
    throw new Error(`store pending request failed: ${body.error || resp.status}`);
  }
  return body.data || null;
}

async function queryTask(taskId, identity) {
  const userKey = String(identity?.user_key || "").trim();
  const headers = userKey ? { "x-agent-key": userKey } : {};
  const resp = await fetchCore(`/v1/tasks/${taskId}`, { headers });
  const text = await resp.text();
  if (!resp.ok) {
    throw new Error(`query task http ${resp.status}: ${text}`);
  }
  const parsed = JSON.parse(text);
  if (!parsed.ok || !parsed.data) {
    throw new Error(`query task failed: ${parsed.error || "unknown"}`);
  }
  return parsed.data;
}

async function pollTaskResult(taskId, waitSeconds, identity) {
  const pollMs = 500;
  const rounds = Math.max(1, Math.floor((waitSeconds * 1000) / pollMs));
  for (let i = 0; i < rounds; i += 1) {
    const task = await queryTask(taskId, identity);
    if (task.status === "queued" || task.status === "running") {
      await new Promise((r) => setTimeout(r, pollMs));
      continue;
    }
    return task;
  }
  throw new Error("task_result_wait_timeout");
}

async function requestTaskDelivery(taskId, identity, background = false) {
  const userKey = String(identity?.user_key || "").trim();
  if (!userKey) throw new Error("channel_task_delivery_bound_key_missing");
  const resp = await fetchCore(`/v1/tasks/${taskId}/delivery`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-agent-key": userKey },
    body: JSON.stringify({
      schema_version: 1,
      source: background ? "background_completion" : "immediate_daemon",
    }),
  });
  const body = await resp.json();
  if (!resp.ok) {
    throw new Error(`channel_task_delivery_http_${resp.status}`);
  }
  if (!body.ok || !body.data) {
    throw new Error(body.data?.error_code || body.error || "channel_task_delivery_request_failed");
  }
  return body.data;
}

function taskDeliverySettled(result) {
  return Boolean(result?.accepted) || ["accepted", "delivered", "read", "not_required"].includes(
    String(result?.status || "")
  );
}

function taskDeliveryRetryable(result) {
  const status = String(result?.status || "");
  return status === "in_progress" || status === "query_required" ||
    (status === "failed" && result?.retryable === true);
}

async function waitForTerminalTask(taskId, identity) {
  let retryAttempt = 0;
  for (;;) {
    try {
      const task = await queryTask(taskId, identity);
      if (task.status !== "queued" && task.status !== "running") return task;
      retryAttempt = 0;
    } catch (err) {
      retryAttempt += 1;
      console.error("background task polling will retry", {
        error_code: "channel_task_query_retrying",
        task_id: taskId,
      });
    }
    const delayMs = retryAttempt > 0
      ? Math.min(30000, 1000 * (2 ** Math.min(retryAttempt - 1, 5)))
      : 500;
    await new Promise((resolve) => setTimeout(resolve, delayMs));
  }
}

async function requestTaskDeliveryUntilSettled(taskId, identity, background) {
  let retryAttempt = 0;
  for (;;) {
    try {
      const result = await requestTaskDelivery(taskId, identity, background);
      if (taskDeliverySettled(result)) return result;
      if (!taskDeliveryRetryable(result)) {
        throw new Error(result?.error_code || "channel_task_delivery_rejected");
      }
    } catch (err) {
      const message = String(err?.message || err);
      if (/http_(400|401|403|404|422)\b/.test(message) || message === "channel_task_delivery_rejected") {
        throw err;
      }
    }
    retryAttempt += 1;
    const delayMs = Math.min(30000, 1000 * (2 ** Math.min(retryAttempt - 1, 5)));
    await new Promise((resolve) => setTimeout(resolve, delayMs));
  }
}

async function sendStructuredResult(jid, text, media) {
  const messageIds = [];
  const recordMessage = (sent) => {
    const messageId = String(sent?.key?.id || "").trim();
    if (messageId) messageIds.push(messageId);
  };
  if (text) {
    recordMessage(await sendWaMessage(jid, { text }));
  }
  for (const item of media) {
    const kind = String(item?.kind || "").trim();
    const filePath = String(item?.path || "").trim();
    if (kind === "image") {
      validateOutboundFile(filePath, "图片", cfg.maxOutboundImageBytes);
      recordMessage(await sendWaMessage(jid, { image: { url: filePath } }));
    } else if (kind === "video") {
      validateOutboundFile(filePath, "视频", cfg.maxOutboundVideoBytes);
      recordMessage(await sendWaMessage(jid, { video: { url: filePath } }));
    } else if (kind === "file") {
      validateOutboundFile(filePath, "文件", cfg.maxOutboundFileBytes);
      recordMessage(await sendWaMessage(jid, {
        document: { url: filePath },
        fileName: path.basename(filePath),
      }));
    } else if (kind === "audio") {
      validateOutboundFile(filePath, "音频", cfg.maxOutboundAudioBytes);
      recordMessage(await sendWaMessage(jid, {
        audio: { url: filePath },
        ptt: true,
        mimetype: "audio/ogg; codecs=opus",
      }));
    } else {
      throw new Error("structured_result_media_kind_invalid");
    }
  }
  return messageIds;
}

async function runTaskFlow(
  jid,
  externalUserId,
  kind,
  payload,
  identity,
  quickWait = cfg.quickResultWaitSeconds,
  messageId = null
) {
  const taskId = await submitTask(
    externalUserId,
    jid,
    kind,
    payload,
    identity,
    messageId
  );
  let presenceStarted = false;
  try {
    presenceStarted = await updateTaskPresence(sock, jid, "composing");
  } catch {
    console.error("queued task presence failed", {
      error_code: "channel_task_presence_failed",
    });
  }
  try {
    await runExistingTaskFlow(jid, taskId, identity, quickWait);
  } finally {
    if (presenceStarted) {
      try {
        await updateTaskPresence(sock, jid, "paused");
      } catch {
        console.error("clear task presence failed", {
          error_code: "channel_task_presence_failed",
        });
      }
    }
  }
}

async function updateTaskPresence(socket, jid, state) {
  if (!socket || typeof socket.sendPresenceUpdate !== "function") return false;
  await socket.sendPresenceUpdate(state, jid);
  return true;
}

async function runExistingTaskFlow(
  jid,
  taskId,
  identity,
  quickWait = cfg.quickResultWaitSeconds
) {
  try {
    await pollTaskResult(taskId, quickWait, identity);
    await requestTaskDeliveryUntilSettled(taskId, identity, false);
  } catch (err) {
    console.error("quick task delivery deferred to background", {
      error_code: "channel_task_delivery_deferred",
      task_id: taskId,
    });
    setTimeout(async () => {
      try {
        await waitForTerminalTask(taskId, identity);
        await requestTaskDeliveryUntilSettled(taskId, identity, true);
      } catch (backgroundError) {
        console.error("background task delivery stopped after non-retryable failure", {
          error_code: "channel_task_delivery_failed",
          task_id: taskId,
        });
      }
    }, 200);
  }
}

function getMediaType(message) {
  if (message?.imageMessage) return "image";
  if (message?.audioMessage) return "audio";
  if (message?.documentMessage && String(message.documentMessage?.mimetype || "").startsWith("image/")) {
    return "image";
  }
  return "";
}

function pickExtFromMime(mime, fallback) {
  const m = String(mime || "").toLowerCase();
  if (m.includes("jpeg")) return "jpg";
  if (m.includes("png")) return "png";
  if (m.includes("webp")) return "webp";
  if (m.includes("ogg")) return "ogg";
  if (m.includes("mp3") || m.includes("mpeg")) return "mp3";
  if (m.includes("wav")) return "wav";
  return fallback;
}

async function saveInboundMedia(message, jid, userId) {
  const mediaType = getMediaType(message);
  if (!mediaType) return null;
  const ts = Math.floor(Date.now() / 1000);
  const baseDir = mediaType === "image" ? cfg.imageInboxDir : cfg.audioInboxDir;
  const mime =
    message?.imageMessage?.mimetype ||
    message?.audioMessage?.mimetype ||
    message?.documentMessage?.mimetype ||
    "";
  const ext = pickExtFromMime(mime, mediaType === "image" ? "jpg" : "ogg");
  const safe = jid.replace(/[^a-zA-Z0-9]/g, "");
  const absPath = path.join(baseDir, `waweb_${safe}_${userId}_${ts}.${ext}`);
  ensureParentDir(absPath);

  const buffer = await downloadMediaMessage(
    { message },
    "buffer",
    {},
    { logger: log, reuploadRequest: sock.updateMediaMessage }
  );
  fs.writeFileSync(absPath, buffer);
  return {
    mediaType,
    absPath,
    relPath: buildRelPath(absPath),
    mimeType: mime || undefined,
    size: buffer.length,
  };
}

async function handleInboundMessage(msg, upsertType = "notify") {
  if (!msg?.key) return;
  if (
    !shouldProcessUpsertMessage(
      msg,
      upsertType,
      sock?.user?.id,
      sock?.user?.lid,
      bridgeStartedAtMs
    )
  ) return;
  if (msg.key.fromMe && isBridgeOutboundMessage(msg)) return;
  if (msg.key.fromMe && !isSelfChatMessage(msg)) return;
  if (!shouldProcessInbound(msg)) {
    log.info({ id: msg?.key?.id, jid: msg?.key?.remoteJid }, "skip duplicated inbound message");
    return;
  }
  const jid = normalizeJid(msg.key.remoteJid);
  if (!jid) return;
  const externalUserId = normalizeJid(msg.key.participant || jid);
  const bindingScope = `${externalUserId}\u0000${jid}`;
  if (!isAllowed(externalUserId) && !isAllowed(jid)) {
    await sendWaMessage(jid, {
      text: tr("whatsapp_web.msg.access_denied", "This account is not allowed to use this channel."),
    });
    return;
  }

  const text = extractTextContent(msg.message);
  const explicitBindCandidate = extractBindKeyCandidate(text, false);
  let identity = explicitBindCandidate
    ? null
    : await resolveIdentity(externalUserId, jid);
  if (!identity && isGroupJid(jid)) {
    identity = await resolveIdentity(externalUserId, externalUserId);
  }
  if (!identity) {
    if (isGroupJid(jid)) {
      if (!expectingKeyReply.has(bindingScope)) {
        try {
          await storePendingRequest(
            externalUserId,
            jid,
            msg.key.id,
            text,
            getMediaType(msg.message)
          );
        } catch (err) {
          log.warn({ err: String(err.message || err), jid }, "pending request persistence failed");
        }
      }
      expectingKeyReply.add(bindingScope);
      await sendWaMessage(jid, {
        text: tr(
          "whatsapp_web.msg.bind_private",
          "For security, bind your key in a private chat with this account before using it in a group."
        ),
      });
      return;
    }
    const candidate =
      explicitBindCandidate ||
      extractBindKeyCandidate(text, expectingKeyReply.has(bindingScope));
    if (candidate) {
      const bindResult = await bindIdentity(externalUserId, jid, candidate);
      if (bindResult) {
        identity = bindResult.identity;
        expectingKeyReply.delete(bindingScope);
        await sendWaMessage(jid, {
          text: tr(
            "whatsapp_web.msg.bind_success",
            "Key bound successfully."
          ),
        });
        const resume = bindResult.pending_resume;
        if (resume?.task_id) {
          const targetJid = normalizeJid(resume.external_chat_id || jid) || jid;
          await runExistingTaskFlow(targetJid, String(resume.task_id), identity);
        } else if (resume?.error_code) {
          await sendWaMessage(jid, {
            text: tr(
              "whatsapp_web.msg.pending_resume_stopped",
              "The pending request expired, lost an attachment, or no longer has permission. Please send the original request again."
            ),
          });
        }
      } else {
        expectingKeyReply.add(bindingScope);
        await sendWaMessage(jid, {
          text: tr("whatsapp_web.msg.bind_invalid", "Invalid key. Please try again."),
        });
      }
      return;
    }
    try {
      await storePendingRequest(
        externalUserId,
        jid,
        msg.key.id,
        text,
        getMediaType(msg.message)
      );
    } catch (err) {
      log.warn({ err: String(err.message || err), jid }, "pending request persistence failed");
    }
    expectingKeyReply.add(bindingScope);
    await sendWaMessage(jid, {
      text: tr(
        "whatsapp_web.msg.bind_help",
        "Please send /key <your_key> first to bind this account before chatting or using features."
      ),
    });
    return;
  }
  expectingKeyReply.delete(bindingScope);

  const userId = Number(identity.user_id || stableUserId(externalUserId));
  const media = await saveInboundMedia(msg.message, jid, userId);
  if (text || media) {
    const attachments = media
      ? [
          {
            kind: media.mediaType,
            path: media.relPath,
            ...(media.mimeType ? { mime_type: media.mimeType } : {}),
            size: media.size,
          },
        ]
      : [];
    await runTaskFlow(
      jid,
      externalUserId,
      "ask",
      { text, attachments },
      identity,
      media?.mediaType === "audio" ? 120 : cfg.quickResultWaitSeconds,
      msg.key.id
    );
  }
}

async function connectWhatsApp() {
  fs.mkdirSync(cfg.authDir, { recursive: true });
  const { state, saveCreds } = await useMultiFileAuthState(cfg.authDir);
  const { version } = await fetchLatestBaileysVersion();
  sock = makeWASocket({
    auth: state,
    version,
    logger: pino({ level: "silent" }),
    printQRInTerminal: false,
    syncFullHistory: false,
  });

  sock.ev.on("creds.update", saveCreds);
  sock.ev.on("connection.update", async (update) => {
    const { connection, lastDisconnect, qr } = update;
    if (qr) {
      updateLoginState("qr_ready", { clearQr: true });
      waLoginState.qrRaw = qr;
      try {
        waLoginState.qrDataUrl = await QRCode.toDataURL(qr, {
          width: 320,
          margin: 1,
          errorCorrectionLevel: "M",
        });
      } catch (err) {
        waLoginState.qrDataUrl = null;
        updateLoginState("error", {
          errorCode: "qr_render_failed",
          operation: "render_qr",
          diagnosticMaterial: String(err?.message || err),
        });
      }
      console.log("\n[wa-web-bridge] 请扫码登录 WhatsApp:");
      qrcode.generate(qr, { small: true });
    }
    if (connection === "open") {
      log.info("wa-web connected");
      updateLoginState("connected", { clearQr: true });
    }
    if (connection === "close") {
      const statusCode = lastDisconnect?.error?.output?.statusCode;
      const shouldReconnect = statusCode !== DisconnectReason.loggedOut;
      updateLoginState(shouldReconnect ? "reconnecting" : "logged_out", {
        clearQr: true,
        errorCode: shouldReconnect ? "connection_closed" : "logged_out",
        operation: "connection_update",
        diagnosticMaterial: String(statusCode || "unknown"),
      });
      log.warn({ statusCode, shouldReconnect }, "wa-web connection closed");
      if (shouldReconnect) {
        setTimeout(connectWhatsApp, 2000);
      } else {
        log.error("wa-web logged out, remove auth dir and login again");
      }
    }
  });

  sock.ev.on("messages.upsert", async ({ messages, type }) => {
    if (!Array.isArray(messages)) return;
    const ownMessages = messages.filter((message) => message?.key?.fromMe);
    if (ownMessages.length > 0) {
      const acceptedSelfMessages = ownMessages.filter((message) =>
        shouldProcessUpsertMessage(
          message,
          type,
          sock?.user?.id,
          sock?.user?.lid,
          bridgeStartedAtMs
        )
      ).length;
      log.info(
        { type, own_message_count: ownMessages.length, accepted_self_message_count: acceptedSelfMessages },
        "wa-web own message upsert"
      );
    }
    for (const m of messages) {
      try {
        await handleInboundMessage(m, type);
      } catch (err) {
        log.error({ err: String(err?.stack || err) }, "handle inbound failed");
      }
    }
  });
}

function startHttpServer() {
  const app = express();
  app.use(express.json({ limit: "1mb" }));

  app.get("/health", (_req, res) => {
    res.json({ ok: true, connected: waLoginState.connected, socket_ready: !!sock });
  });

  app.get("/v1/login-status", (_req, res) => {
    res.json(loginStatusSnapshot());
  });

  app.post("/v1/send-text", async (req, res) => {
    try {
      const to = String(req.body?.to || "").trim();
      const text = String(req.body?.text || "").trim();
      const deliverySource = normalizeDeliverySource(req.body?.delivery_source);
      if (!to || !text) {
        return res.status(400).json(adapterError("invalid_request", "send_text", "missing_to_or_text"));
      }
      if (!deliverySourceAllowed(deliverySource, cfg.allowProactiveSend)) {
        return res
          .status(403)
          .json(adapterError("proactive_send_disabled", "send_text", deliverySource));
      }
      if (!sock) {
        return res.status(503).json(adapterError("socket_not_ready", "send_text", "socket_not_ready", true));
      }
      const sent = await sendWaMessage(to, { text });
      const messageId = String(sent?.key?.id || "").trim();
      return res.json({ ok: true, message_ids: messageId ? [messageId] : [] });
    } catch (err) {
      const material = String(err?.message || err);
      log.error({ diagnostic_id: adapterDiagnosticId("send_text", material) }, "wa-web send failed");
      return res.status(500).json(adapterError("adapter_send_failed", "send_text", material, true));
    }
  });

  app.post("/v1/send-result", async (req, res) => {
    try {
      const schemaVersion = Number(req.body?.schema_version || 0);
      const to = String(req.body?.to || "").trim();
      const text = String(req.body?.text || "").trim();
      const media = Array.isArray(req.body?.media) ? req.body.media : [];
      const deliverySource = normalizeDeliverySource(req.body?.delivery_source);
      if (schemaVersion !== 1 || !to || (!text && media.length === 0)) {
        return res.status(400).json(adapterError("invalid_request", "send_result", "invalid_structured_result"));
      }
      if (!deliverySourceAllowed(deliverySource, cfg.allowProactiveSend)) {
        return res
          .status(403)
          .json(adapterError("proactive_send_disabled", "send_result", deliverySource));
      }
      if (!sock) {
        return res.status(503).json(adapterError("socket_not_ready", "send_result", "socket_not_ready", true));
      }
      const messageIds = await sendStructuredResult(to, text, media);
      return res.json({ ok: true, message_ids: messageIds });
    } catch (err) {
      const material = String(err?.message || err);
      log.error({ diagnostic_id: adapterDiagnosticId("send_result", material) }, "wa-web result send failed");
      const failure = outboundFailureResponse(err);
      return res.status(failure.status).json(failure.body);
    }
  });

  app.post("/v1/logout", async (_req, res) => {
    try {
      if (sock) {
        try {
          await sock.logout();
        } catch (err) {
          log.warn({ err: String(err?.message || err) }, "wa-web logout error");
        }
      }
      sock = null;
      resetWaLoginState();
      // Force next login to require QR by removing local auth cache.
      try {
        fs.rmSync(cfg.authDir, { recursive: true, force: true });
      } catch (err) {
        log.warn({ err: String(err?.message || err) }, "remove auth dir failed");
      }
      fs.mkdirSync(cfg.authDir, { recursive: true });
      setTimeout(() => {
        updateLoginState("starting");
        connectWhatsApp().catch((err) => {
          updateLoginState("error", {
            errorCode: "reconnect_failed",
            operation: "reconnect_after_logout",
            diagnosticMaterial: String(err?.message || err),
          });
          log.error({ err: String(err?.stack || err) }, "reconnect after logout failed");
        });
      }, 500);
      return res.json({ ok: true });
    } catch (err) {
      const material = String(err?.message || err);
      return res.status(500).json(adapterError("logout_failed", "logout", material));
    }
  });

  const { host, port } = parseListenAddress(cfg.bridgeListen, 8092);
  if (!isLoopbackHost(host)) {
    throw new Error("WhatsApp Web bridge_listen must use a loopback host");
  }
  app.listen(port, host, () => {
    log.info(`wa-web bridge listening on ${host}:${port}`);
  });
}

async function main() {
  if (!cfg.enabled) {
    log.warn("whatsapp_web.enabled=false, bridge exits");
    process.exit(0);
  }
  startHttpServer();
  await connectWhatsApp();
}

if (require.main === module) {
  main().catch((err) => {
    log.error({ err: String(err?.stack || err) }, "wa-web bridge fatal");
    process.exit(1);
  });
}

module.exports = {
  outboundFailureResponse,
  resolveOutboundLimit,
  adapterDiagnosticId,
  adapterError,
  bindIdentity,
  buildSubmitTaskBody,
  canonicalUserJid,
  extractBindKeyCandidate,
  extractTextContent,
  isGroupJid,
  isLoopbackHost,
  isSameAccountJid,
  deliverySourceAllowed,
  loginStatusSnapshot,
  messageTimestampSeconds,
  normalizeDeliverySource,
  normalizeInternalApiBaseUrl,
  parseListenAddress,
  queryTask,
  requestTaskDelivery,
  resolveIdentity,
  stableUserId,
  submitTask,
  updateTaskPresence,
  updateLoginState,
  validateOutboundFile,
  shouldProcessUpsertMessage,
  taskDeliveryRetryable,
  taskDeliverySettled,
};
