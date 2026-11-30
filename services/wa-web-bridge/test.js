const assert = require("assert");
const fs = require("fs");
const os = require("os");
const path = require("path");

const {
  adapterDiagnosticId,
  adapterError,
  outboundFailureResponse,
  resolveOutboundLimit,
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
  resolveIdentity,
  stableUserId,
  submitTask,
  updateTaskPresence,
  updateLoginState,
  validateOutboundFile,
  shouldProcessUpsertMessage,
  taskDeliveryRetryable,
  taskDeliverySettled,
} = require("./index.js");

// libsignal's generated classes must retain wire compatibility with the patched protobuf runtime.
const { WhisperMessage } = require("libsignal/src/protobufs.js");
const signalBytes = Uint8Array.from([0x10, 0x01, 0x22, 0x02, 0xaa, 0xbb]);
const signalMessage = WhisperMessage.decode(signalBytes);
assert.strictEqual(signalMessage.counter, 1);
assert.deepStrictEqual([...signalMessage.ciphertext], [0xaa, 0xbb]);
assert.deepStrictEqual([...WhisperMessage.encode(signalMessage).finish()], [...signalBytes]);

assert.strictEqual(taskDeliverySettled({ status: "accepted", accepted: true }), true);
assert.strictEqual(taskDeliverySettled({ status: "not_required", accepted: true }), true);
assert.strictEqual(taskDeliverySettled({ status: "in_progress", accepted: false }), false);
assert.strictEqual(taskDeliveryRetryable({ status: "in_progress", retryable: false }), true);
assert.strictEqual(taskDeliveryRetryable({ status: "query_required", retryable: false }), true);
assert.strictEqual(taskDeliveryRetryable({ status: "failed", retryable: true }), true);
assert.strictEqual(taskDeliveryRetryable({ status: "failed", retryable: false }), false);

assert.strictEqual(normalizeDeliverySource(" Scheduled_Task "), "scheduled_task");
assert.strictEqual(deliverySourceAllowed("scheduled_task", false), false);
assert.strictEqual(deliverySourceAllowed("proactive_notice", false), false);
assert.strictEqual(deliverySourceAllowed("scheduled_task", true), true);
assert.strictEqual(deliverySourceAllowed("background_completion", false), true);
assert.strictEqual(deliverySourceAllowed("immediate_daemon", false), true);
assert.strictEqual(deliverySourceAllowed("unknown", false), false);
const adapterFailure = adapterError(
  "adapter_send_failed",
  "send_text",
  "private provider prose"
);
assert.strictEqual(adapterFailure.error_code, "adapter_send_failed");
assert.match(adapterFailure.diagnostic_id, /^whatsapp-web:[a-f0-9]{24}$/);
assert.strictEqual(adapterFailure.retryable, false);
assert.strictEqual(JSON.stringify(adapterFailure).includes("private provider prose"), false);
assert.strictEqual(
  adapterDiagnosticId("send_text", "same"),
  adapterDiagnosticId("send_text", "same")
);
const adapterStatus = loginStatusSnapshot();
assert.strictEqual(adapterStatus.adapter_mode, "experimental_unofficial");
assert.strictEqual(adapterStatus.official_bot_api, false);
assert.strictEqual(adapterStatus.transport, "baileys");
assert.strictEqual(adapterStatus.proactive_send_enabled, false);
assert.strictEqual(adapterStatus.local_safety_limits.image_bytes, 0);
assert.strictEqual(adapterStatus.local_safety_limits.audio_bytes, 0);
assert.strictEqual(adapterStatus.local_safety_limits.video_bytes, 100 * 1024 * 1024);
assert.strictEqual(adapterStatus.local_safety_limits.file_bytes, 2 * 1024 * 1024 * 1024);
assert.strictEqual(adapterStatus.last_error, undefined);
updateLoginState("reconnecting", {
  errorCode: "connection_closed",
  operation: "connection_update",
  diagnosticMaterial: "private disconnect prose",
});
const reconnectingStatus = loginStatusSnapshot();
assert.strictEqual(reconnectingStatus.phase, "reconnecting");
assert.strictEqual(reconnectingStatus.connected, false);
assert.strictEqual(reconnectingStatus.last_error_code, "connection_closed");
assert.match(reconnectingStatus.last_diagnostic_id, /^whatsapp-web:[a-f0-9]{24}$/);
assert.strictEqual(JSON.stringify(reconnectingStatus).includes("private disconnect prose"), false);
updateLoginState("connected", { clearQr: true });
const connectedStatus = loginStatusSnapshot();
assert.strictEqual(connectedStatus.phase, "connected");
assert.strictEqual(connectedStatus.connected, true);
assert.strictEqual(connectedStatus.last_error_code, null);

const mediaFixtureDir = fs.mkdtempSync(path.join(os.tmpdir(), "wa-web-outbound-media-"));
const videoFixture = path.join(mediaFixtureDir, "video.mp4");
fs.writeFileSync(videoFixture, "video");
assert.strictEqual(validateOutboundFile(videoFixture, "视频", 100), 5);
assert.throws(
  () => validateOutboundFile(videoFixture, "视频", 4),
  /channel_media_too_large/
);
assert.strictEqual(resolveOutboundLimit(0, 100), 0);
assert.strictEqual(resolveOutboundLimit(undefined, 100), 100);
assert.strictEqual(resolveOutboundLimit(25, 100), 25);
for (const invalid of [-1, 1.5, NaN, Infinity, "0", false, Number.MAX_SAFE_INTEGER + 1]) {
  assert.throws(() => resolveOutboundLimit(invalid, 100), /channel_media_limit_invalid/);
}
const sparseFd = fs.openSync(videoFixture, "r+");
fs.ftruncateSync(sparseFd, 127140539);
fs.closeSync(sparseFd);
assert.strictEqual(validateOutboundFile(videoFixture, "video", resolveOutboundLimit(0, 100)), 127140539);
for (const [fixture, limit, code] of [
  [videoFixture, 100, "too_large"],
  [mediaFixtureDir, 0, "not_regular_file"],
  [path.join(mediaFixtureDir, "missing"), 0, "unreadable"],
]) {
  assert.throws(() => validateOutboundFile(fixture, "file", limit), (error) => {
    const failure = outboundFailureResponse(error);
    assert.strictEqual(failure.status, 422);
    assert.strictEqual(failure.body.error_code, `channel_media_${code}`);
    assert.strictEqual(failure.body.retryable, false);
    assert.strictEqual(JSON.stringify(failure.body).includes(mediaFixtureDir), false);
    return true;
  });
}
fs.truncateSync(videoFixture, 0);
assert.throws(() => validateOutboundFile(videoFixture, "file", 0), (error) => {
  const failure = outboundFailureResponse(error);
  assert.strictEqual(failure.body.error_code, "channel_media_empty");
  assert.strictEqual(failure.body.max_bytes, null);
  assert.strictEqual(failure.body.retryable, false);
  return true;
});
assert.strictEqual(outboundFailureResponse(new Error("transport")).status, 500);
fs.rmSync(mediaFixtureDir, { recursive: true, force: true });

assert.strictEqual(extractBindKeyCandidate("/key rk-admin", false), "rk-admin");
assert.strictEqual(extractBindKeyCandidate("rk-admin", true), "rk-admin");
assert.strictEqual(extractBindKeyCandidate("hello", false), null);
assert.strictEqual(extractBindKeyCandidate("/key", true), null);
assert.strictEqual(extractTextContent({ extendedTextMessage: { text: " hello " } }), "hello");

assert.strictEqual(isGroupJid("group@g.us"), true);
assert.strictEqual(isGroupJid("user@s.whatsapp.net"), false);
assert.deepStrictEqual(parseListenAddress("127.0.0.1:8092", 1), { host: "127.0.0.1", port: 8092 });
assert.deepStrictEqual(parseListenAddress("[::1]:8092", 1), { host: "::1", port: 8092 });
assert.strictEqual(isLoopbackHost("::1"), true);
assert.strictEqual(isLoopbackHost("0.0.0.0"), false);
assert.strictEqual(normalizeInternalApiBaseUrl("http://127.0.0.1:8787/"), "http://127.0.0.1:8787");
assert.strictEqual(normalizeInternalApiBaseUrl("https://internal.example:9443"), "https://internal.example:9443");
assert.throws(() => normalizeInternalApiBaseUrl(""), /missing/);
assert.throws(() => normalizeInternalApiBaseUrl("ws://127.0.0.1:8787"), /http or https/);
assert.throws(() => normalizeInternalApiBaseUrl("http://user:pass@127.0.0.1:8787"), /credentials/);
assert.throws(() => normalizeInternalApiBaseUrl("http://127.0.0.1:8787/v1"), /must not contain a path/);
assert.strictEqual(canonicalUserJid("8613800138000:7@s.whatsapp.net"), "8613800138000@s.whatsapp.net");
assert.strictEqual(canonicalUserJid("8613800138000@s.whatsapp.net"), "8613800138000@s.whatsapp.net");
assert.strictEqual(
  isSameAccountJid("12345@lid", "8613800138000:7@s.whatsapp.net", "12345:7@lid"),
  true
);
assert.strictEqual(
  isSameAccountJid("other@lid", "8613800138000:7@s.whatsapp.net", "12345:7@lid"),
  false
);
assert.strictEqual(messageTimestampSeconds({ messageTimestamp: "123" }), 123);
assert.strictEqual(messageTimestampSeconds({ messageTimestamp: { toNumber: () => 456 } }), 456);
assert.strictEqual(messageTimestampSeconds({}), null);
const upsertStartedAtMs = 1_000_000;
const recentSelfAppend = {
  key: { fromMe: true, remoteJid: "12345@lid" },
  messageTimestamp: 1005,
};
assert.strictEqual(
  shouldProcessUpsertMessage(
    recentSelfAppend,
    "append",
    "8613800138000:7@s.whatsapp.net",
    "12345:7@lid",
    upsertStartedAtMs,
    1_006_000
  ),
  true
);
assert.strictEqual(
  shouldProcessUpsertMessage(
    { ...recentSelfAppend, messageTimestamp: 900 },
    "append",
    "8613800138000:7@s.whatsapp.net",
    "12345:7@lid",
    upsertStartedAtMs,
    1_006_000
  ),
  false
);
assert.strictEqual(
  shouldProcessUpsertMessage(
    { ...recentSelfAppend, key: { fromMe: true, remoteJid: "other@lid" } },
    "append",
    "8613800138000:7@s.whatsapp.net",
    "12345:7@lid",
    upsertStartedAtMs,
    1_006_000
  ),
  false
);
assert.strictEqual(
  shouldProcessUpsertMessage({}, "notify", "own@s.whatsapp.net", "own@lid", 0, 0),
  true
);
assert.strictEqual(stableUserId("user@s.whatsapp.net"), stableUserId("user@s.whatsapp.net"));

const body = buildSubmitTaskBody(
  "user@s.whatsapp.net",
  "group@g.us",
  "ask",
  { text: "hello" },
  { user_key: "rk-admin", user_id: 42, role: "admin" },
  "message-1"
);
assert.strictEqual(body.user_id, 42);
assert.strictEqual(body.user_key, "rk-admin");
assert.strictEqual(body.channel, "whatsapp");
assert.strictEqual(body.external_user_id, "user@s.whatsapp.net");
assert.strictEqual(body.external_chat_id, "group@g.us");
assert.strictEqual(body.payload.adapter, "whatsapp_web");
assert.strictEqual(body.payload.text, "hello");
assert.strictEqual(body.ingress.adapter, "whatsapp_web");
assert.strictEqual(body.ingress.message_id, "message-1");
assert.strictEqual(body.idempotency_key, "whatsapp_web:message-1");
const mediaBody = buildSubmitTaskBody(
  "user@s.whatsapp.net",
  "user@s.whatsapp.net",
  "ask",
  {
    text: "/run image_vision {}",
    attachments: [
      {
        kind: "image",
        path: "data/whatsapp-web/inbox/image.jpg",
        mime_type: "image/jpeg",
        size: 42,
      },
    ],
  },
  { user_key: "rk-admin", user_id: 42 },
  "message-2"
);
assert.strictEqual(mediaBody.kind, "ask");
assert.strictEqual(mediaBody.payload.text, "/run image_vision {}");
assert.deepStrictEqual(mediaBody.ingress.attachments, mediaBody.payload.attachments);
assert.throws(
  () => buildSubmitTaskBody("user", "chat", "ask", { text: "x" }, null),
  /bound user key is required/
);

(async () => {
  const presenceCalls = [];
  const fakeSocket = {
    sendPresenceUpdate: async (state, jid) => {
      presenceCalls.push({ state, jid });
    },
  };
  assert.strictEqual(
    await updateTaskPresence(fakeSocket, "user@s.whatsapp.net", "composing"),
    true
  );
  assert.deepStrictEqual(presenceCalls, [
    { state: "composing", jid: "user@s.whatsapp.net" },
  ]);
  assert.strictEqual(
    await updateTaskPresence(null, "user@s.whatsapp.net", "composing"),
    false
  );

  const calls = [];
  global.fetch = async (url, options = {}) => {
    calls.push({ url: String(url), options });
    if (String(url).endsWith("/v1/internal/channel/resolve")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({ ok: true, data: { identity: { user_key: "rk-admin", user_id: 42 } } }),
      };
    }
    if (String(url).endsWith("/v1/internal/channel/bind")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({
          ok: true,
          data: {
            identity: { user_key: "rk-admin", user_id: 42 },
            pending_resume: null,
          },
        }),
      };
    }
    if (String(url).endsWith("/v1/tasks")) {
      return {
        ok: true,
        status: 200,
        text: async () => JSON.stringify({ ok: true, data: { task_id: "task-1" } }),
      };
    }
    return {
      ok: true,
      status: 200,
      text: async () => JSON.stringify({ ok: true, data: { status: "succeeded" } }),
    };
  };

  const identity = await resolveIdentity("user@s.whatsapp.net", "group@g.us");
  assert.strictEqual(identity.user_key, "rk-admin");
  const bound = await bindIdentity("user@s.whatsapp.net", "group@g.us", "rk-admin");
  assert.strictEqual(bound.identity.user_id, 42);
  const taskId = await submitTask(
    "user@s.whatsapp.net",
    "group@g.us",
    "ask",
    { text: "hello" },
    identity,
    "message-2"
  );
  assert.strictEqual(taskId, "task-1");
  await queryTask(taskId, identity);

  const resolveBody = JSON.parse(calls[0].options.body);
  assert.strictEqual(resolveBody.external_user_id, "user@s.whatsapp.net");
  assert.strictEqual(resolveBody.external_chat_id, "group@g.us");
  const submitCall = calls.find((call) => call.url.endsWith("/v1/tasks"));
  assert.strictEqual(submitCall.options.headers["x-agent-key"], "rk-admin");
  const queryCall = calls.find((call) => call.url.endsWith("/v1/tasks/task-1"));
  assert.strictEqual(queryCall.options.headers["x-agent-key"], "rk-admin");

  console.log("WA_WEB_BRIDGE_TESTS ok");
})().catch((error) => {
  console.error(error);
  process.exit(1);
});
