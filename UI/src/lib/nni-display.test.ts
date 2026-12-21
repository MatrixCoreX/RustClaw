import test from "node:test";
import assert from "node:assert/strict";

import {
  NNI_RUNTIME_TILES,
  compressedNniPublicKeyBase58,
  findNniJoinErrorCode,
  nniActionLabel,
  nniDeviceMessage,
  nniDeviceNextStep,
  nniJoinErrorMessage,
  nniJoinRejectsDevicePublicKey,
  nniPayloadHexField,
  nniSimulationControlMode,
  parseNniRemoteNodeUrls,
  rawNniPublicKeyHex,
  shortenHex,
  shortNniValue,
} from "./nni-display.ts";

test("shortens long hex values with stable head and tail", () => {
  assert.equal(shortenHex("abcdef0123456789", 4, 4), "abcd...6789");
  assert.equal(shortenHex("", 4, 4), "--");
});

test("shortens NNI identifiers for compact rows", () => {
  assert.equal(shortNniValue("node-1234567890-abcdefghi"), "node-12345...bcdefghi");
  assert.equal(shortNniValue("short"), "short");
});

test("selects the first available NNI payload hex field", () => {
  assert.deepEqual(
    nniPayloadHexField({
      device_cert_hex: "device-cert",
      device_cert_hex_size: 11,
      signer_cert_hex: "signer-cert",
      root_cert_hex: "root-cert",
    }),
    { label: "device_cert_hex", value: "device-cert", size: 11 },
  );
  assert.deepEqual(nniPayloadHexField({ pubkey: "pubkey-value" }), {
    label: "pubkey",
    value: "pubkey-value",
    size: undefined,
  });
});

test("shows raw P-256 NNI public keys as lossless compressed Base58", () => {
  const rawPublicKey =
    "2b9c9d84fa15f4e178ce58d0a40a9f5e150e9c502e689a24d0c0f221337870c" +
    "726f0e463d730a75401c425bfde0db0c442e314027d83885a84c535eaa35460a0";

  assert.equal(
    compressedNniPublicKeyBase58(rawPublicKey),
    "ePsnT8z2UzBzD9aB25B6EeqjKmBossaCCkxdoDQXLp5C",
  );
  assert.equal(
    rawNniPublicKeyHex("ePsnT8z2UzBzD9aB25B6EeqjKmBossaCCkxdoDQXLp5C"),
    rawPublicKey,
  );
  assert.equal(rawNniPublicKeyHex("not-a-public-key"), null);
  assert.deepEqual(nniPayloadHexField({ pubkey: rawPublicKey }), {
    label: "pubkey",
    value: "ePsnT8z2UzBzD9aB25B6EeqjKmBossaCCkxdoDQXLp5C",
    size: 33,
  });
});

test("finds nested NNI join error codes", () => {
  assert.equal(
    findNniJoinErrorCode({
      attempts: [
        { status: "pending" },
        { attempts: [{ status: "public_key_whitelist_empty" }] },
      ],
    }),
    "public_key_whitelist_empty",
  );
});

test("formats NNI join errors from structured codes", () => {
  assert.match(
    nniJoinErrorMessage(undefined, { status: "public_key_not_allowlisted" }, "fallback", "en"),
    /not allowed/,
  );
  assert.equal(
    nniJoinErrorMessage("nni_public_key_whitelist_empty", null, "fallback", "zh"),
    "当前设备尚未获得 NNI 网络准入。请使用合法设备。",
  );
  assert.equal(nniJoinErrorMessage(undefined, null, "fallback", "en"), "fallback");
  assert.equal(
    nniJoinErrorMessage("nni_unmapped_machine_code", null, "fallback", "zh"),
    "NNI 操作未完成。请检查设备状态和网络连接后重试；如果仍然失败，请联系管理员查看任务日志。",
  );
  assert.match(
    nniJoinErrorMessage(
      "nni_remote_nodes_unavailable",
      { attempts: [{ error: "nni_pubkey_not_allowlisted" }] },
      "fallback",
      "zh",
    ),
    /尚未获远程 NNI 服务端允许/,
  );
  assert.match(
    nniJoinErrorMessage(
      "nni_asset_device_already_bound",
      { local_binding_restored: true },
      "fallback",
      "zh",
    ),
    /已恢复本机绑定显示/,
  );
});

test("detects only structured public-key authorization rejection codes", () => {
  assert.equal(
    nniJoinRejectsDevicePublicKey("nni_public_key_whitelist_empty", null),
    true,
  );
  assert.equal(
    nniJoinRejectsDevicePublicKey(
      "nni_remote_nodes_unavailable",
      { attempts: [{ data: { status: "public_key_not_allowlisted" } }] },
    ),
    true,
  );
  assert.equal(
    nniJoinRejectsDevicePublicKey("nni_remote_nodes_unavailable", { attempts: [{ status: "connection_failed" }] }),
    false,
  );
  assert.equal(nniJoinRejectsDevicePublicKey("public key is not allowed", null), false);
});

test("parses remote NNI node urls", () => {
  assert.deepEqual(parseNniRemoteNodeUrls("https://a\n https://b,https://c "), ["https://a", "https://b", "https://c"]);
});

test("formats NNI action labels", () => {
  assert.equal(nniActionLabel("pubkey", "en"), "Read Slot 0 public key");
  assert.equal(nniActionLabel("sign_timestamp", "zh"), "生成时间戳签名");
  assert.equal(nniActionLabel("custom_action", "en"), "custom_action");
});

test("renders NNI device messages from machine keys", () => {
  assert.equal(
    nniDeviceMessage(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: true,
        status: "ready",
        message_key: "nni.device_status.ready",
      },
      "en",
    ),
    "A chip was detected, and NNI device signing is available.",
  );
  assert.equal(
    nniDeviceMessage(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: true,
        simulated: true,
        status: "simulated",
        message_key: "nni.device_status.simulated",
      },
      "zh",
    ),
    "模拟芯片也可以参与心跳奖励。",
  );
  assert.equal(
    nniDeviceNextStep(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: true,
        simulated: true,
        status: "simulated",
        next_step_key: "nni.device_status.simulated.next_step",
      },
      "zh",
    ),
    "奖励权重为真实芯片的 1/100。",
  );
  assert.match(
    nniDeviceNextStep(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: true,
        simulated: true,
        status: "simulated",
        next_step_key: "nni.device_status.simulated.next_step",
      },
      "en",
    ) || "",
    /1\/100 of the reward weight of a hardware chip/,
  );
  assert.equal(
    nniDeviceNextStep(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: false,
        status: "signature_chip_missing",
        next_step_key: "nni.device_status.signature_chip_missing.next_step",
      },
      "zh",
    ),
    "检测完成后可启用模拟芯片参与心跳奖励，权重为真实芯片的 1/100。",
  );
  assert.equal(
    nniDeviceMessage(
      {
        nni_available: true,
        helper_available: true,
        signature_chip_present: false,
        status: "detection_unavailable",
        message_key: "nni.device_status.detection_unavailable",
      },
      "zh",
    ),
    "芯片检测暂时未完成，不代表设备缺少芯片。",
  );
  assert.equal(
    nniDeviceMessage(
      {
        action: "sign_timestamp",
        signature_chip_present: true,
        message_key: "nni.device_action.completed",
      },
      "zh",
    ),
    "NNI 设备签名操作完成。",
  );
});

test("offers simulation only after the real-chip detection request finishes", () => {
  const missing = {
    nni_available: true,
    helper_available: true,
    signature_chip_present: false,
    simulated: false,
    simulation_available: true,
    status: "signature_chip_missing",
  };
  assert.equal(nniSimulationControlMode(missing, true), null);
  assert.equal(nniSimulationControlMode(missing, false), "enable");
  assert.equal(nniSimulationControlMode({ ...missing, simulation_available: false }, false), null);
  assert.equal(
    nniSimulationControlMode(
      {
        ...missing,
        signature_chip_present: true,
        device_kind: "hardware",
        status: "ready",
      },
      false,
    ),
    null,
  );
  assert.equal(
    nniSimulationControlMode(
      {
        ...missing,
        signature_chip_present: true,
        simulated: true,
        device_kind: "simulated",
        status: "simulated",
      },
      false,
    ),
    "disable",
  );
});

test("keeps legacy NNI message fields as display fallback", () => {
  assert.equal(
    nniDeviceMessage(
      {
        nni_available: true,
        helper_available: false,
        signature_chip_present: false,
        status: "helper_missing",
        message: "legacy status message",
      },
      "en",
      "fallback status",
    ),
    "legacy status message",
  );
  assert.equal(
    nniDeviceNextStep(
      {
        nni_available: true,
        helper_available: false,
        signature_chip_present: false,
        status: "helper_missing",
        next_step: "legacy next step",
      },
      "en",
    ),
    "legacy next step",
  );
  assert.equal(nniDeviceMessage(null, "en", "fallback message"), "fallback message");
});

test("builds deterministic runtime tiles", () => {
  assert.equal(NNI_RUNTIME_TILES.length, 32);
  assert.ok(NNI_RUNTIME_TILES.every((tile) => tile.duration >= 1.1 && tile.duration <= 3.0));
});

test("simulated enrollment separates device creation, pending verification and admission", () => {
  const status = (key: string) => nniDeviceMessage({
    action: "simulation_enable", signature_chip_present: true, simulated: true,
    message_key: "nni.device_action.simulation_" + key,
  }, "zh") ?? "";
  assert.match(status("allowlisted"), /已加入白名单/);
  assert.match(status("pending"), /自动重试/);
  assert.match(status("no_node"), /设置远程节点/);
  assert.equal(status("unverified"), nniJoinErrorMessage("nni_agent_proof_unavailable", null, "", "zh"));
  assert.match(status("unverified"), /尚未加入白名单/);
  assert.match(status("blocked"), /已停用/);
  assert.match(nniJoinErrorMessage("nni_simulated_device_blocked", null, "", "en"), /retired/);
});
