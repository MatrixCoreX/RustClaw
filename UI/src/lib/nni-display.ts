import type { NniDeviceActionResponse, NniDevicePayload, NniDeviceStatusResponse } from "../types/api";
import { productCopy } from "./product-identity";

export type UiLanguage = "zh" | "en";

export interface NniPayloadHexField {
  label: string;
  value: string;
  size?: number;
}

export interface NniRuntimeTile {
  delay: number;
  duration: number;
  idleOpacity: number;
}

const NNI_RAW_P256_PUBLIC_KEY_HEX_LENGTH = 128;
const BASE58_ALPHABET = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
const P256_FIELD_PRIME = BigInt("0xffffffff00000001000000000000000000000000ffffffffffffffffffffffff");
const P256_CURVE_B = BigInt("0x5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b");

export interface NniPublicKeyFormats {
  compact: string;
  raw: string;
}

function encodeBase58(bytes: number[]): string {
  const digits: number[] = [];
  for (const byte of bytes) {
    let carry = byte;
    for (let index = 0; index < digits.length; index += 1) {
      const value = digits[index] * 256 + carry;
      digits[index] = value % 58;
      carry = Math.floor(value / 58);
    }
    while (carry > 0) {
      digits.push(carry % 58);
      carry = Math.floor(carry / 58);
    }
  }

  let leadingZeroes = 0;
  while (leadingZeroes < bytes.length && bytes[leadingZeroes] === 0) {
    leadingZeroes += 1;
  }
  let encoded = "1".repeat(leadingZeroes);
  for (let index = digits.length - 1; index >= 0; index -= 1) {
    encoded += BASE58_ALPHABET[digits[index]];
  }
  return encoded;
}

function decodeBase58(value: string): number[] | null {
  if (!value) return null;
  let decoded = 0n;
  for (const character of value) {
    const digit = BASE58_ALPHABET.indexOf(character);
    if (digit < 0) return null;
    decoded = decoded * 58n + BigInt(digit);
  }

  const bytes: number[] = [];
  while (decoded > 0n) {
    bytes.unshift(Number(decoded & 0xffn));
    decoded >>= 8n;
  }
  for (let index = 0; index < value.length && value[index] === "1"; index += 1) {
    bytes.unshift(0);
  }
  return bytes;
}

function modulo(value: bigint, modulus: bigint): bigint {
  const remainder = value % modulus;
  return remainder >= 0n ? remainder : remainder + modulus;
}

function modularPower(base: bigint, exponent: bigint, modulus: bigint): bigint {
  let result = 1n;
  let factor = modulo(base, modulus);
  let remaining = exponent;
  while (remaining > 0n) {
    if ((remaining & 1n) === 1n) result = (result * factor) % modulus;
    factor = (factor * factor) % modulus;
    remaining >>= 1n;
  }
  return result;
}

export function compressedNniPublicKeyBase58(value?: string | null): string | null {
  const normalized = value?.trim().toLowerCase() ?? "";
  if (
    normalized.length !== NNI_RAW_P256_PUBLIC_KEY_HEX_LENGTH ||
    !/^[0-9a-f]+$/.test(normalized)
  ) {
    return null;
  }

  const yIsOdd = Number.parseInt(normalized.slice(-2), 16) % 2 === 1;
  const compressedHex = `${yIsOdd ? "03" : "02"}${normalized.slice(0, 64)}`;
  const bytes = compressedHex.match(/.{2}/g)?.map((pair) => Number.parseInt(pair, 16)) ?? [];
  return encodeBase58(bytes);
}

export function rawNniPublicKeyHex(value?: string | null): string | null {
  const compact = value?.trim() ?? "";
  const bytes = decodeBase58(compact);
  if (!bytes || bytes.length !== 33 || (bytes[0] !== 0x02 && bytes[0] !== 0x03)) return null;

  const xHex = bytes.slice(1).map((byte) => byte.toString(16).padStart(2, "0")).join("");
  const x = BigInt(`0x${xHex}`);
  if (x >= P256_FIELD_PRIME) return null;

  const rhs = modulo(x * x * x - 3n * x + P256_CURVE_B, P256_FIELD_PRIME);
  let y = modularPower(rhs, (P256_FIELD_PRIME + 1n) / 4n, P256_FIELD_PRIME);
  if ((y * y) % P256_FIELD_PRIME !== rhs) return null;

  const expectedOdd = bytes[0] === 0x03;
  if (((y & 1n) === 1n) !== expectedOdd) y = P256_FIELD_PRIME - y;
  if (((y & 1n) === 1n) !== expectedOdd) return null;

  const raw = `${xHex}${y.toString(16).padStart(64, "0")}`;
  return compressedNniPublicKeyBase58(raw) === compact ? raw : null;
}

export function nniPublicKeyFormats(value?: string | null): NniPublicKeyFormats | null {
  const normalized = value?.trim() ?? "";
  if (!normalized) return null;

  if (/^[0-9a-fA-F]{128}$/.test(normalized)) {
    const raw = normalized.toLowerCase();
    const compact = compressedNniPublicKeyBase58(raw);
    if (!compact || rawNniPublicKeyHex(compact) !== raw) return null;
    return { compact, raw };
  }

  const raw = rawNniPublicKeyHex(normalized);
  return raw ? { compact: normalized, raw } : null;
}

export type NniSimulationControlMode = "enable" | "disable" | null;

function copy(lang: UiLanguage, zh: string, en: string): string {
  return productCopy(lang === "zh" ? zh : en);
}

export function shortenHex(value?: string | null, head = 16, tail = 16): string {
  const trimmed = value?.trim() ?? "";
  if (!trimmed) return "--";
  if (trimmed.length <= head + tail + 3) return trimmed;
  return `${trimmed.slice(0, head)}...${trimmed.slice(-tail)}`;
}

export function shortNniValue(value?: string | null): string {
  const trimmed = value?.trim() ?? "";
  if (!trimmed) return "--";
  if (trimmed.length <= 22) return trimmed;
  return `${trimmed.slice(0, 10)}...${trimmed.slice(-8)}`;
}

export function nniPayloadHexField(payload?: NniDevicePayload | null): NniPayloadHexField | null {
  if (!payload) return null;
  if (payload.signature) return { label: "signature", value: payload.signature };
  if (payload.pubkey) {
    const compressed = compressedNniPublicKeyBase58(payload.pubkey);
    return { label: "pubkey", value: compressed ?? payload.pubkey, size: compressed ? 33 : undefined };
  }
  if (payload.device_cert_hex) {
    return { label: "device_cert_hex", value: payload.device_cert_hex, size: payload.device_cert_hex_size };
  }
  if (payload.signer_cert_hex) {
    return { label: "signer_cert_hex", value: payload.signer_cert_hex, size: payload.signer_cert_hex_size };
  }
  if (payload.root_cert_hex) {
    return { label: "root_cert_hex", value: payload.root_cert_hex, size: payload.root_cert_hex_size };
  }
  return null;
}

export function nniDeviceMessage(
  value: NniDeviceStatusResponse | NniDeviceActionResponse | null | undefined,
  lang: UiLanguage,
  fallback?: string,
): string | null {
  const message = messageForNniKey(value?.message_key, lang);
  return message ?? value?.message ?? fallback ?? null;
}

export function nniDeviceNextStep(
  value: NniDeviceStatusResponse | null | undefined,
  lang: UiLanguage,
): string | null {
  const message = messageForNniKey(value?.next_step_key, lang);
  return message ?? value?.next_step ?? null;
}

export function nniSimulationControlMode(
  status: NniDeviceStatusResponse | null | undefined,
  statusLoading: boolean,
): NniSimulationControlMode {
  if (statusLoading || !status) return null;
  if (status.simulated === true) return "disable";
  if (
    status.signature_chip_present === false &&
    status.status === "signature_chip_missing" &&
    status.simulation_available === true
  ) {
    return "enable";
  }
  return null;
}

function messageForNniKey(key: string | null | undefined, lang: UiLanguage): string | null {
  switch (key) {
    case "nni.device_status.helper_missing":
      return copy(lang, "设备签名 helper 未安装，无法检测芯片。", "The device-signing helper is not installed, so the chip cannot be checked.");
    case "nni.device_status.helper_missing.next_step":
      return copy(
        lang,
        "如果本设备需要 NNI 设备签名，请确认 pi_app/signature.py 已随 {product_name} 一起部署。",
        "If this device needs NNI device signing, confirm pi_app/signature.py was deployed with {product_name}.",
      );
    case "nni.device_status.ready":
      return copy(lang, "已检测到芯片，NNI 设备签名可用。", "A chip was detected, and NNI device signing is available.");
    case "nni.device_status.simulated":
      return copy(lang, "模拟芯片也可以参与心跳奖励。", "Simulated chips can also earn heartbeat rewards.");
    case "nni.device_status.simulated.next_step":
      return copy(
        lang,
        "奖励权重为真实芯片的 1/100。",
        "A simulated chip has 1/100 of the reward weight of a hardware chip.",
      );
    case "nni.device_status.signature_chip_missing":
      return copy(
        lang,
        "未检测到 MatrixAI 芯片。此设备仍可使用 {product_name} 的其他功能。",
        "No MatrixAI chip was detected. This device can still use other {product_name} features.",
      );
    case "nni.device_status.signature_chip_missing.next_step":
      return copy(
        lang,
        "检测完成后可启用模拟芯片参与心跳奖励，权重为真实芯片的 1/100。",
        "Once detection finishes, you can enable a simulated chip to earn heartbeat rewards at 1/100 of the weight of a hardware chip.",
      );
    case "nni.device_status.detection_unavailable":
      return copy(
        lang,
        "芯片检测暂时未完成，不代表设备缺少芯片。",
        "Chip detection is temporarily unavailable. This does not mean the chip is missing.",
      );
    case "nni.device_status.detection_unavailable.next_step":
      return copy(
        lang,
        "请等待设备负载降低后刷新状态；后台心跳会继续使用已验证的设备身份。",
        "Refresh after the device load decreases. Background heartbeats continue using the verified device identity.",
      );
    case "nni.device_action.completed":
      return copy(lang, "NNI 设备签名操作完成。", "NNI device signing action completed.");
    case "nni.device_action.simulation_enabled":
      return copy(lang, "模拟芯片已启动。", "The simulated chip is now running.");
    case "nni.device_action.simulation_allowlisted":
      return copy(lang, "模拟芯片已加入白名单。加入网络后，保持 Agent 运行即可参与心跳奖励。", "Your simulated chip is allowlisted. Join the network and keep the agent running to earn heartbeat rewards.");
    case "nni.device_action.simulation_no_node":
      return copy(lang, "模拟芯片已生成。请先设置远程节点，加入网络时会自动申请白名单。", "Your simulated chip is ready. Set a remote node to apply automatically when you join.");
    case "nni.device_action.simulation_unverified":
      return copy(lang, "暂时无法验证 Agent 正在运行，尚未加入白名单。请检查运行验证服务后重新加入网络。", "Agent verification is unavailable. Check the runtime verification service and rejoin to apply again.");
    case "nni.device_action.simulation_pending":
      return copy(lang, "模拟芯片已生成，尚未确认加入白名单。加入网络时会自动重试。", "Your simulated chip is ready. Enrollment is unconfirmed and will retry when you join.");
    case "nni.device_action.simulation_blocked":
      return copy(lang, "设备已停用或已绑定其他模拟芯片。请联系管理员核对。", "This device was retired or is bound to another simulated chip. Contact the administrator.");
    case "nni.device_action.simulation_disabled":
      return copy(lang, "模拟芯片已停止。", "The simulated chip has stopped.");
    case "nni.device_action.simulation_failed":
      return copy(
        lang,
        "无法启动模拟芯片。请确认 {product_name} 的 data 目录可写，然后重试。",
        "The simulated chip could not start. Confirm that {product_name} can write to its data directory, then try again.",
      );
    case "nni.device_action.simulation_not_needed":
      return copy(lang, "已检测到真实芯片，无需启用模拟。", "A real chip was detected, so simulation is not needed.");
    case "nni.device_action.signature_chip_missing":
      return copy(lang, "未检测到芯片，无法完成本次 NNI 签名操作。", "No chip was detected, so this NNI signing action cannot be completed.");
    default:
      return null;
  }
}

export function findNniJoinErrorCode(data?: unknown): string | null {
  if (!data || typeof data !== "object") return null;
  const record = data as Record<string, unknown>;
  const directError = typeof record.error === "string" ? record.error : null;
  if (directError) return directError;
  const status = typeof record.status === "string" ? record.status : null;
  if (status === "public_key_not_allowlisted" || status === "public_key_whitelist_empty") return status;
  const nestedDataCode = findNniJoinErrorCode(record.data);
  if (nestedDataCode) return nestedDataCode;
  if (Array.isArray(record.attempts)) {
    for (const attempt of record.attempts) {
      const attemptCode = findNniJoinErrorCode(attempt);
      if (attemptCode) return attemptCode;
    }
  }
  return null;
}

function isNniPublicKeyNotAllowlistedCode(code: string | null | undefined): boolean {
  return (
    code === "nni_pubkey_not_allowlisted" ||
    code === "nni_public_key_not_allowlisted" ||
    code === "public_key_not_allowlisted"
  );
}

function isNniPublicKeyWhitelistEmptyCode(code: string | null | undefined): boolean {
  return code === "nni_public_key_whitelist_empty" || code === "public_key_whitelist_empty";
}

function isNniAssetDeviceAlreadyBoundCode(code: string | null | undefined): boolean {
  return code === "nni_asset_device_already_bound" || code === "asset_device_already_bound";
}

export function nniJoinRejectsDevicePublicKey(error: string | undefined, data: unknown): boolean {
  const detailCode = findNniJoinErrorCode(data);
  return (
    isNniPublicKeyNotAllowlistedCode(error) ||
    isNniPublicKeyWhitelistEmptyCode(error) ||
    isNniPublicKeyNotAllowlistedCode(detailCode) ||
    isNniPublicKeyWhitelistEmptyCode(detailCode)
  );
}

export function parseNniRemoteNodeUrls(value: string): string[] {
  return value
    .split(/[\n,]+/)
    .map((item) => item.trim())
    .filter(Boolean);
}

export function nniJoinErrorMessage(
  error: string | undefined,
  data: unknown,
  fallback: string,
  lang: UiLanguage,
): string {
  const detailCode = findNniJoinErrorCode(data);
  const code =
    [error, detailCode].find(isNniPublicKeyNotAllowlistedCode) ??
    [error, detailCode].find(isNniPublicKeyWhitelistEmptyCode) ??
    [error, detailCode].find(isNniAssetDeviceAlreadyBoundCode) ??
    error ??
    detailCode;
  if (code === "nni_agent_proof_unavailable" || code === "nni_agent_proof_rejected") {
    return messageForNniKey("nni.device_action.simulation_unverified", lang) ?? fallback;
  }
  if (code === "nni_simulated_device_blocked") {
    return messageForNniKey("nni.device_action.simulation_blocked", lang) ?? fallback;
  }
  if (code === "nni_simulated_enrollment_pending") {
    return messageForNniKey("nni.device_action.simulation_pending", lang) ?? fallback;
  }
  if (isNniPublicKeyNotAllowlistedCode(code)) {
    return copy(
      lang,
      "这台设备尚未获远程 NNI 服务端允许。请联系管理员添加设备后再重试。",
      "This device is not allowed by the remote NNI server yet. Ask an administrator to add it, then retry.",
    );
  }
  if (isNniPublicKeyWhitelistEmptyCode(code)) {
    return copy(
      lang,
      "当前设备尚未获得 NNI 网络准入。请使用合法设备。",
      "This device has not been admitted to the NNI network. Use an authorized device.",
    );
  }
  if (isNniAssetDeviceAlreadyBoundCode(code)) {
    const restored = Boolean(
      data && typeof data === "object" && (data as Record<string, unknown>).local_binding_restored === true,
    );
    return restored
      ? copy(
        lang,
        "远端已有这台设备的资产绑定，已恢复本机绑定显示。若要使用新账户，请再次选择更换资产账户。",
        "The remote service already has an asset binding for this device. The local binding display was restored. To use a new account, choose Replace asset account again.",
      )
      : copy(
        lang,
        "这台设备已经绑定其他资产账户。请先恢复原绑定，或明确选择更换资产账户。",
        "This device is already bound to another asset account. Restore the existing binding or explicitly replace the asset account.",
      );
  }
  if (code) {
    return copy(
      lang,
      "NNI 操作未完成。请检查设备状态和网络连接后重试；如果仍然失败，请联系管理员查看任务日志。",
      "The NNI operation did not complete. Check the device status and network connection, then retry. If it still fails, ask an administrator to review the task logs.",
    );
  }
  return fallback;
}

export function nniActionLabel(action: string, lang: UiLanguage): string {
  const labels: Record<string, string> = {
    pubkey: copy(lang, "读取 slot 0 公钥", "Read Slot 0 public key"),
    sign_timestamp: copy(lang, "生成时间戳签名", "Sign current timestamp"),
    sign_challenge: copy(lang, "生成挑战签名", "Sign challenge"),
    tng_device_pubkey: copy(lang, "读取 TNG 设备公钥", "Read TNG device public key"),
    tng_device_cert: copy(lang, "读取设备证书", "Read device certificate"),
    tng_signer_cert: copy(lang, "读取 signer 证书", "Read signer certificate"),
    tng_root_cert: copy(lang, "读取根证书", "Read root certificate"),
  };
  return labels[action] || action;
}

export const NNI_RUNTIME_TILES: NniRuntimeTile[] = Array.from({ length: 32 }, (_, index) => {
  const random = (salt: number) => {
    const value = Math.sin((index + 1) * (salt + 12.9898)) * 43758.5453;
    return value - Math.floor(value);
  };
  return {
    delay: -(random(1) * 2.8),
    duration: 1.1 + random(2) * 1.9,
    idleOpacity: 0.55 + random(3) * 0.25,
  };
});
