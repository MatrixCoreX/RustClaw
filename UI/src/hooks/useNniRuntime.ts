import { useEffect, useMemo, useState } from "react";
import { useRequestOwner } from "./useRequestOwner";

import { useUiDialog } from "../components/UiDialogProvider";
import {
  nniDeviceMessage,
  nniJoinErrorMessage,
  nniJoinRejectsDevicePublicKey,
  parseNniRemoteNodeUrls,
  shortenHex,
  type UiLanguage,
} from "../lib/nni-display";
import { formatNniApiError, formatNniErrorCause } from "../lib/nni-api-error";
import { fetchResilientRead, runCoalescedRead } from "../lib/resilient-read";
import {
  assertNniPrivateKeyOperationsAllowed,
  generateNniOwnerKeyPair as generateLocalNniOwnerKeyPair,
  NNI_PRIVATE_KEY_INSECURE_TRANSPORT_ERROR,
  normalizeNniOwnerSignature,
  signNniOwnerChallenge,
  validateNniOwnerPrivateKey,
  validateNniOwnerPublicKey,
  type NniOwnerKeyPair,
} from "../lib/nni-owner-public-key";
import type {
  ApiResponse,
  NniConfigResponse,
  NniDeviceActionResponse,
  NniDeviceStatusResponse,
  NniHeartbeatErrorRecord,
  NniHeartbeatErrorsResponse,
  NniHeartbeatRecord,
  NniHeartbeatRecordsResponse,
  NniJoinTaskResponse,
  NniJoinVerifyResponse,
  NniNetworkStatsResponse,
  NniOwnerRecoveryChallengeResponse,
  NniOwnerRecoveryResponse,
  NniOwnerUnbindTaskResponse,
  NniOwnerUnbindVerifyResponse,
  NniRewardsResponse,
} from "../types/api";

export const NNI_HEARTBEAT_RECORDS_PAGE_SIZE = 10;
export const NNI_HEARTBEAT_ERRORS_PAGE_SIZE = 10;
export const NNI_REWARDS_PAGE_SIZE = 100;

type Translate = (zh: string, en: string) => string;
type ApiFetch = (path: string, init?: RequestInit) => Promise<Response>;
type NniConfigPatch = Partial<Pick<NniConfigResponse,
  "joined" | "remote_nodes" | "selected_node_url" | "bancor_service_node_url" | "asset_service_node_url"
>>;

function nniPrivateKeyErrorMessage(cause: unknown, t: Translate): string {
  const code = cause instanceof Error ? cause.message : null;
  if (code === NNI_PRIVATE_KEY_INSECURE_TRANSPORT_ERROR) {
    return t(
      "当前页面使用非本机 HTTP 连接，已禁用私钥操作。请改用 HTTPS，或仅在本机 localhost 页面操作。",
      "Private-key operations are disabled over non-loopback HTTP. Use HTTPS or operate from localhost on this device.",
    );
  }
  if (code === "nni_private_key_secure_random_unavailable") {
    return t(
      "当前浏览器无法提供安全随机数，未生成资产密钥。请更换支持安全上下文的浏览器。",
      "This browser cannot provide secure randomness, so no asset key was generated. Use a browser with a secure context.",
    );
  }
  return formatNniApiError(code, t, t("资产私钥操作失败。", "The asset private-key operation failed."));
}

export interface NniOwnerAuthorizationChallenge {
  mode: "bind";
  startSimulatedHeartbeat?: boolean;
  taskId: string;
  nodeUrl: string;
  signingPayload: string;
  deviceSignature: string;
  targetOwnerPublicKey: string | null;
  replaceExistingOwner: boolean;
}

export interface UseNniRuntimeParams {
  apiFetch: ApiFetch;
  t: Translate;
  lang: UiLanguage;
  requestScope?: string;
}

export function useNniRuntime({ apiFetch: fetchApi, t, lang, requestScope = "local" }: UseNniRuntimeParams) {
  const isCurrent = useRequestOwner(requestScope);
  const configRequests = useMemo(() => ({
    revision: 0,
    pendingWrites: 0,
    tail: Promise.resolve(),
    confirmed: null as NniConfigResponse | null,
    serviceWrites: new Map<string, number>(),
  }), [isCurrent]);
  const apiFetch: ApiFetch = (path, init) => {
    if (!isCurrent()) return Promise.reject(new DOMException("request_owner_changed", "AbortError"));
    return fetchApi(path, init);
  };
  const { confirm: showConfirm } = useUiDialog();
  const readRequests = useMemo(() => new Map<string, Promise<unknown>>(), [isCurrent]);
  const ownerOperations = useMemo(() => ({
    revision: 0,
    challenge: null as NniOwnerAuthorizationChallenge | null,
    verifying: false,
  }), [isCurrent]);
  const deviceActions = useMemo(() => ({ revision: 0 }), [isCurrent]);
  const [nniStatus, setNniStatus] = useState<NniDeviceStatusResponse | null>(null);
  const [nniStatusLoading, setNniStatusLoading] = useState(false);
  const [nniStatusError, setNniStatusError] = useState<string | null>(null);
  const [nniActionLoading, setNniActionLoading] = useState<string | null>(null);
  const [nniActionResult, setNniActionResult] = useState<NniDeviceActionResponse | null>(null);
  const [nniActionError, setNniActionError] = useState<string | null>(null);
  const [nniActionMessage, setNniActionMessage] = useState<string | null>(null);
  const [nniDeviceAuthorizationDenied, setNniDeviceAuthorizationDenied] = useState(false);
  const [nniJoined, setNniJoined] = useState(false);
  const [nniAssetOwnerPubkey, setNniAssetOwnerPubkey] = useState<string | null>(null);
  const [nniOwnerKeyPair, setNniOwnerKeyPair] = useState<NniOwnerKeyPair | null>(null);
  const [nniOwnerActionLoading, setNniOwnerActionLoading] = useState<"generate" | "recover" | "custom" | "unbind" | null>(null);
  const [nniOwnerAuthorizationChallenge, setNniOwnerAuthorizationChallenge] =
    useState<NniOwnerAuthorizationChallenge | null>(null);
  const [nniRemoteNodes, setNniRemoteNodes] = useState("");
  const [nniSelectedNodeUrl, setNniSelectedNodeUrl] = useState("");
  const [nniActiveNodeUrl, setNniActiveNodeUrl] = useState("");
  const [nniBancorServiceNodeUrl, setNniBancorServiceNodeUrl] = useState("");
  const [nniBancorServiceNodeSaving, setNniBancorServiceNodeSaving] = useState(false);
  const [nniBancorServiceNodeError, setNniBancorServiceNodeError] = useState<string | null>(null);
  const [nniAssetServiceNodeUrl, setNniAssetServiceNodeUrl] = useState("");
  const [nniAssetServiceNodeSaving, setNniAssetServiceNodeSaving] = useState(false);
  const [nniAssetServiceNodeError, setNniAssetServiceNodeError] = useState<string | null>(null);
  const [nniHeartbeatIntervalSeconds, setNniHeartbeatIntervalSeconds] = useState<number | null>(null);
  const [nniHeartbeatRequestCount, setNniHeartbeatRequestCount] = useState(0);
  const [nniHeartbeatRetryLimit, setNniHeartbeatRetryLimit] = useState(3);
  const [nniLastHeartbeatAtTs, setNniLastHeartbeatAtTs] = useState<number | null>(null);
  const [nniLastHeartbeatNetworkFailures, setNniLastHeartbeatNetworkFailures] = useState(0);
  const [nniHeartbeatRecords, setNniHeartbeatRecords] = useState<NniHeartbeatRecord[]>([]);
  const [nniHeartbeatRecordsPage, setNniHeartbeatRecordsPage] = useState(1);
  const [nniHeartbeatRecordsTotal, setNniHeartbeatRecordsTotal] = useState(0);
  const [nniHeartbeatRecordsTotalPages, setNniHeartbeatRecordsTotalPages] = useState(1);
  const [nniHeartbeatRecordsLoading, setNniHeartbeatRecordsLoading] = useState(false);
  const [nniHeartbeatRecordsClearing, setNniHeartbeatRecordsClearing] = useState(false);
  const [nniHeartbeatRecordsError, setNniHeartbeatRecordsError] = useState<string | null>(null);
  const [nniHeartbeatRecordsMessage, setNniHeartbeatRecordsMessage] = useState<string | null>(null);
  const [nniHeartbeatErrors, setNniHeartbeatErrors] = useState<NniHeartbeatErrorRecord[]>([]);
  const [nniHeartbeatErrorsPage, setNniHeartbeatErrorsPage] = useState(1);
  const [nniHeartbeatErrorsTotal, setNniHeartbeatErrorsTotal] = useState(0);
  const [nniHeartbeatErrorsTotalPages, setNniHeartbeatErrorsTotalPages] = useState(1);
  const [nniHeartbeatErrorsLoading, setNniHeartbeatErrorsLoading] = useState(false);
  const [nniHeartbeatErrorsClearing, setNniHeartbeatErrorsClearing] = useState(false);
  const [nniHeartbeatErrorsError, setNniHeartbeatErrorsError] = useState<string | null>(null);
  const [nniHeartbeatErrorsMessage, setNniHeartbeatErrorsMessage] = useState<string | null>(null);
  const [nniRewards, setNniRewards] = useState<NniRewardsResponse | null>(null);
  const [nniRewardsLoading, setNniRewardsLoading] = useState(false);
  const [nniRewardsError, setNniRewardsError] = useState<string | null>(null);
  const [nniNetworkStats, setNniNetworkStats] = useState<NniNetworkStatsResponse | null>(null);
  const [nniNetworkStatsLoading, setNniNetworkStatsLoading] = useState(false);
  const [nniNetworkStatsError, setNniNetworkStatsError] = useState<string | null>(null);
  const [nniConfigLoading, setNniConfigLoading] = useState(false);
  const [nniConfigSaving, setNniConfigSaving] = useState(false);
  const [nniConfigError, setNniConfigError] = useState<string | null>(null);
  const [nniConfigMessage, setNniConfigMessage] = useState<string | null>(null);
  const isCurrentNode = useRequestOwner(requestScope, nniActiveNodeUrl);
  const remoteReads = useMemo(() => new Map<string, Promise<unknown>>(), [isCurrentNode]);
  const selectedReadPages = useMemo(() => new Map<string, number>(), [isCurrent]);

  useEffect(() => {
    setNniRewards(null);
    setNniRewardsLoading(false);
    setNniRewardsError(null);
    setNniNetworkStats(null);
    setNniNetworkStatsLoading(false);
    setNniNetworkStatsError(null);
  }, [isCurrentNode]);

  useEffect(() => {
    setNniStatus(null);
    setNniStatusLoading(false);
    setNniStatusError(null);
    setNniActionLoading(null);
    setNniActionResult(null);
    setNniActionError(null);
    setNniActionMessage(null);
    setNniDeviceAuthorizationDenied(false);
    setNniJoined(false);
    setNniAssetOwnerPubkey(null);
    setNniOwnerKeyPair(null);
    setNniOwnerActionLoading(null);
    setNniOwnerAuthorizationChallenge(null);
    setNniRemoteNodes("");
    setNniSelectedNodeUrl("");
    setNniActiveNodeUrl("");
    setNniBancorServiceNodeUrl("");
    setNniBancorServiceNodeSaving(false);
    setNniBancorServiceNodeError(null);
    setNniAssetServiceNodeUrl("");
    setNniAssetServiceNodeSaving(false);
    setNniAssetServiceNodeError(null);
    setNniHeartbeatIntervalSeconds(null);
    setNniHeartbeatRequestCount(0);
    setNniHeartbeatRetryLimit(3);
    setNniLastHeartbeatAtTs(null);
    setNniLastHeartbeatNetworkFailures(0);
    setNniHeartbeatRecords([]);
    setNniHeartbeatRecordsPage(1);
    setNniHeartbeatRecordsTotal(0);
    setNniHeartbeatRecordsTotalPages(1);
    setNniHeartbeatRecordsLoading(false);
    setNniHeartbeatRecordsClearing(false);
    setNniHeartbeatRecordsError(null);
    setNniHeartbeatRecordsMessage(null);
    setNniHeartbeatErrors([]);
    setNniHeartbeatErrorsPage(1);
    setNniHeartbeatErrorsTotal(0);
    setNniHeartbeatErrorsTotalPages(1);
    setNniHeartbeatErrorsLoading(false);
    setNniHeartbeatErrorsClearing(false);
    setNniHeartbeatErrorsError(null);
    setNniHeartbeatErrorsMessage(null);
    setNniRewards(null);
    setNniRewardsLoading(false);
    setNniRewardsError(null);
    setNniNetworkStats(null);
    setNniNetworkStatsLoading(false);
    setNniNetworkStatsError(null);
    setNniConfigLoading(false);
    setNniConfigSaving(false);
    setNniConfigError(null);
    setNniConfigMessage(null);
  }, [isCurrent]);

  const nniRemoteNodeUrls = () => parseNniRemoteNodeUrls(nniRemoteNodes);
  const selectedNniNodeUrl = () => {
    const nodeUrls = nniRemoteNodeUrls();
    return nodeUrls.includes(nniSelectedNodeUrl) ? nniSelectedNodeUrl : nodeUrls[0] ?? "";
  };
  const selectedNniAssetServiceNodeUrl = () => {
    const nodeUrls = nniRemoteNodeUrls();
    if (nodeUrls.includes(nniAssetServiceNodeUrl)) return nniAssetServiceNodeUrl;
    return selectedNniNodeUrl();
  };
  const selectedNniBancorServiceNodeUrl = () => {
    const nodeUrls = nniRemoteNodeUrls();
    if (nodeUrls.includes(nniBancorServiceNodeUrl)) return nniBancorServiceNodeUrl;
    return selectedNniNodeUrl();
  };

  // Compare each render's draft to its own baseline, including after long awaits.
  const confirmedConfigAtRender = configRequests.confirmed;
  const nniNodeConfigPatch = (): NniConfigPatch => {
    const draft = {
      remote_nodes: nniRemoteNodeUrls(),
      selected_node_url: selectedNniNodeUrl(),
      bancor_service_node_url: selectedNniBancorServiceNodeUrl(),
      asset_service_node_url: selectedNniAssetServiceNodeUrl(),
    };
    const confirmed = confirmedConfigAtRender;
    if (!confirmed) return draft;
    const patch: NniConfigPatch = {};
    if (draft.remote_nodes.length !== confirmed.remote_nodes.length
      || draft.remote_nodes.some((node, index) => node !== confirmed.remote_nodes[index])) {
      patch.remote_nodes = draft.remote_nodes;
    }
    for (const field of ["selected_node_url", "bancor_service_node_url", "asset_service_node_url"] as const) {
      const persisted = confirmed[field] ?? confirmed.selected_node_url ?? confirmed.remote_nodes[0] ?? "";
      if (draft[field] !== persisted) patch[field] = draft[field];
    }
    return patch;
  };

  const beginServiceNodeWrite = (service: "assets" | "bancor") => {
    const revision = (configRequests.serviceWrites.get(service) ?? 0) + 1;
    configRequests.serviceWrites.set(service, revision);
    return () => isCurrent() && configRequests.serviceWrites.get(service) === revision;
  };

  const applyNniConfigResponse = (config: NniConfigResponse) => {
    if (!isCurrent()) return;
    configRequests.confirmed = config;
    setNniActiveNodeUrl(config.selected_node_url ?? config.remote_nodes[0] ?? "");
    setNniJoined(config.joined);
    setNniAssetOwnerPubkey(config.asset_owner_pubkey ?? null);
    setNniRemoteNodes(config.remote_nodes.join("\n"));
    setNniSelectedNodeUrl(config.selected_node_url ?? config.remote_nodes[0] ?? "");
    setNniBancorServiceNodeUrl(
      config.bancor_service_node_url
      ?? config.selected_node_url
      ?? config.remote_nodes[0]
      ?? "",
    );
    setNniAssetServiceNodeUrl(
      config.asset_service_node_url
      ?? config.selected_node_url
      ?? config.remote_nodes[0]
      ?? "",
    );
    setNniHeartbeatIntervalSeconds(config.heartbeat_interval_seconds ?? null);
    setNniHeartbeatRequestCount(config.heartbeat_request_count ?? 0);
    setNniHeartbeatRetryLimit(config.heartbeat_network_retry_limit ?? 3);
    setNniLastHeartbeatAtTs(config.last_heartbeat_at_ts ?? null);
    setNniLastHeartbeatNetworkFailures(config.last_heartbeat_network_failures ?? 0);
  };

  const beginOwnerOperation = () => {
    const revision = ++ownerOperations.revision;
    ownerOperations.challenge = null;
    ownerOperations.verifying = false;
    setNniOwnerAuthorizationChallenge(null);
    setNniOwnerActionLoading(null);
    setNniActionMessage(null);
    setNniActionError(null);
    return () => isCurrent() && ownerOperations.revision === revision;
  };

  const postNniConfig = (
    patch: NniConfigPatch | (() => NniConfigPatch),
    errorCode: string,
    ownsOperation = isCurrent,
  ): Promise<NniConfigResponse | null> => {
    if (!ownsOperation()) return Promise.resolve(null);
    configRequests.revision++;
    configRequests.pendingWrites++;
    // Keep ordering through response parsing and application, not just fetch headers.
    const pending = configRequests.tail.then(async () => {
      if (!ownsOperation()) return null;
      const res = await apiFetch(`/v1/nni/config`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(typeof patch === "function" ? patch() : patch),
      });
      if (!ownsOperation()) return null;
      const body = (await res.json()) as ApiResponse<NniConfigResponse>;
      if (!ownsOperation()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `${errorCode}_${res.status}`);
      }
      applyNniConfigResponse(body.data);
      return body.data;
    }).finally(() => { configRequests.pendingWrites--; });
    configRequests.tail = pending.then(() => undefined, () => undefined);
    return pending;
  };

  const setNniJoinedPersisted = async (
    joined: boolean,
    options?: { persistRemoteNodes?: boolean; ownsOperation?: () => boolean },
  ) => {
    const ownsOperation = options?.ownsOperation ?? isCurrent;
    if (!ownsOperation()) return false;
    setNniJoined(joined);
    try {
      const payload: NniConfigPatch = {
        ...(options?.persistRemoteNodes ? nniNodeConfigPatch() : {}),
        joined,
      };
      const saved = await postNniConfig(payload, "nni_config_update_http", ownsOperation);
      if (!ownsOperation() || !saved || saved.joined !== joined) return false;
      setNniConfigError(null);
      return true;
    } catch (err) {
      if (!ownsOperation()) return false;
      const message = formatNniErrorCause(err, t, t("NNI 配置更新失败。", "NNI configuration update failed."));
      setNniConfigError(message);
      return false;
    }
  };

  const readNniDeviceStatus = (silent: boolean, forceRefresh: boolean) => runCoalescedRead(
    readRequests,
    forceRefresh ? "device-status-refresh" : "device-status",
    async () => {
    if (!isCurrent()) return null;
    if (!silent) {
      setNniStatusLoading(true);
      setNniStatusError(null);
    }
    try {
      const path = forceRefresh ? `/v1/nni/device/status?refresh=true` : `/v1/nni/device/status`;
      const res = await fetchResilientRead(apiFetch, path);
      if (!isCurrent()) return null;
      const body = (await res.json()) as ApiResponse<NniDeviceStatusResponse>;
      if (!isCurrent()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `nni_status_fetch_http_${res.status}`);
      }
      setNniStatus(body.data);
      setNniStatusError(null);
      return body.data;
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 状态暂时无法读取。", "NNI status is temporarily unavailable."));
      if (!silent) setNniStatusError(message);
      return null;
    } finally {
      if (isCurrent()) {
        if (!silent) {
          setNniStatusLoading(false);
        }
      }
    }
    },
  );

  const fetchNniDeviceStatus = (silent = false) => readNniDeviceStatus(silent, true);

  const ensureNniDeviceStatus = (silent = false) => (
    nniStatus ? Promise.resolve(nniStatus) : readNniDeviceStatus(silent, false)
  );

  const runNniDeviceAction = async (
    action: string,
    options?: { challenge?: string; ownsOperation?: () => boolean },
  ) => {
    const parentOwnsOperation = options?.ownsOperation ?? isCurrent;
    if (!parentOwnsOperation()) return null;
    const revision = ++deviceActions.revision;
    const ownsOperation = () => parentOwnsOperation() && deviceActions.revision === revision;
    setNniActionLoading(action);
    setNniActionError(null);
    setNniActionMessage(null);
    try {
      const res = await apiFetch(`/v1/nni/device/action`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ action, challenge: options?.challenge }),
      });
      if (!ownsOperation()) return null;
      const body = (await res.json()) as ApiResponse<NniDeviceActionResponse>;
      if (!ownsOperation()) return null;
      if (!res.ok || !body.ok || !body.data) {
        const actionData = body.data;
        if (actionData?.signature_chip_present === false) {
          setNniStatus((prev) =>
            prev
              ? {
                  ...prev,
                  signature_chip_present: false,
                  simulated: false,
                  device_kind: "unavailable",
                  status: "signature_chip_missing",
                  message_key: "nni.device_status.signature_chip_missing",
                  next_step_key: "nni.device_status.signature_chip_missing.next_step",
                }
              : prev,
          );
          throw new Error(
            nniDeviceMessage(actionData, lang) ||
              t(
                "未检测到 MatrixAI 芯片，无法完成本次操作。",
                "No MatrixAI chip was detected, so this action cannot be completed.",
              ),
          );
        }
        const actionMessage = nniDeviceMessage(actionData, lang);
        if (actionMessage) throw new Error(actionMessage);
        throw new Error(body.error || `nni_action_http_${res.status}`);
      }
      setNniActionResult(body.data);
      setNniActionMessage(nniDeviceMessage(body.data, lang, t("NNI 操作已完成。", "NNI action completed.")));
      if (body.data.action === "simulation_disable") {
        setNniStatus((prev) =>
          prev
            ? {
                ...prev,
                signature_chip_present: false,
                simulated: false,
                device_kind: "unavailable",
                simulation_available: true,
                status: "signature_chip_missing",
                message_key: "nni.device_status.signature_chip_missing",
                next_step_key: "nni.device_status.signature_chip_missing.next_step",
                pubkey: null,
                pubkey_preview: null,
                pubkey_fingerprint: null,
                meta: null,
              }
            : prev,
        );
      }
      if (body.data.payload?.pubkey) {
        setNniStatus((prev) =>
          prev
            ? {
                ...prev,
                signature_chip_present: true,
                simulated: body.data.simulated ?? prev.simulated,
                device_kind: body.data.device_kind ?? prev.device_kind,
                status: body.data.simulated ? "simulated" : "ready",
                pubkey: body.data.payload?.pubkey,
                pubkey_preview: shortenHex(body.data.payload?.pubkey, 12, 12),
              }
            : prev,
        );
      }
      return body.data;
    } catch (err) {
      if (!ownsOperation()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 操作未完成。", "The NNI operation did not complete."));
      setNniActionError(message);
      return null;
    } finally {
      if (isCurrent() && deviceActions.revision === revision) {
        setNniActionLoading(null);
      }
    }
  };

  const setNniDeviceSimulation = async (enabled: boolean) => {
    if (!isCurrent()) return null;
    const result = await runNniDeviceAction(enabled ? "simulation_enable" : "simulation_disable");
    if (!isCurrent()) return null;
    if (!result) return null;
    return fetchNniDeviceStatus(false);
  };

  const requestNniJoinTask = async (
    assetOwnerPubkey?: string | null,
    replaceExistingOwner = false,
    ownsOperation = isCurrent,
  ): Promise<NniJoinTaskResponse | null> => {
    if (!ownsOperation()) return null;
    const nodeUrl = selectedNniNodeUrl();
    if (!nodeUrl) {
      throw new Error(t("请先填写至少一个远程 NNI 节点地址。", "Enter at least one remote NNI node URL first."));
    }
    const res = await apiFetch(`/v1/nni/join/request`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        node_url: nodeUrl,
        asset_owner_pubkey: assetOwnerPubkey || undefined,
        replace_existing_owner: replaceExistingOwner,
      }),
    });
    if (!ownsOperation()) return null;
    const body = (await res.json()) as ApiResponse<NniJoinTaskResponse>;
    if (!ownsOperation()) return null;
    if (!res.ok || !body.ok || !body.data) {
      if (nniJoinRejectsDevicePublicKey(body.error, body.data)) {
        setNniDeviceAuthorizationDenied(true);
      }
      if (body.error === "nni_asset_device_already_bound" && body.data?.local_binding_restored) {
        setNniAssetOwnerPubkey(body.data.asset_owner_pubkey ?? null);
        setNniJoined(false);
      }
      throw new Error(nniJoinErrorMessage(body.error, body.data, t("NNI 加入请求未完成。", "The NNI join request did not complete."), lang));
    }
    return body.data;
  };

  const verifyNniJoinTask = async (
    taskId: string,
    nodeUrl: string,
    signature: string,
    options?: {
      ownerSignature?: string;
      replaceExistingOwner?: boolean;
      ownsOperation?: () => boolean;
    },
  ): Promise<NniJoinVerifyResponse | null> => {
    const ownsOperation = options?.ownsOperation ?? isCurrent;
    if (!ownsOperation()) return null;
    const res = await apiFetch(`/v1/nni/join/verify`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        task_id: taskId,
        node_url: nodeUrl,
        signature,
        owner_signature: options?.ownerSignature,
        replace_existing_owner: options?.replaceExistingOwner === true,
      }),
    });
    if (!ownsOperation()) return null;
    const body = (await res.json()) as ApiResponse<NniJoinVerifyResponse>;
    if (!ownsOperation()) return null;
    if (!res.ok || !body.ok || !body.data) {
      if (nniJoinRejectsDevicePublicKey(body.error, body.data)) {
        setNniDeviceAuthorizationDenied(true);
      }
      throw new Error(nniJoinErrorMessage(body.error, body.data, t("NNI 加入验证未完成。", "The NNI join verification did not complete."), lang));
    }
    return body.data;
  };

  const generateNniOwnerKeyPair = async () => {
    if (!isCurrent()) return null;
    const ownsOperation = beginOwnerOperation();
    setNniOwnerActionLoading("generate");
    setNniActionError(null);
    setNniActionMessage(null);
    try {
      const keyPair = generateLocalNniOwnerKeyPair();
      setNniOwnerKeyPair(keyPair);
      setNniActionMessage(t(
        "资产密钥已生成。请立即抄写私钥；页面刷新后无法找回。",
        "The asset key was generated. Copy the private key now; it cannot be recovered after refresh.",
      ));
      return keyPair;
    } catch (err) {
      if (!ownsOperation()) return null;
      setNniActionError(nniPrivateKeyErrorMessage(err, t));
      return null;
    } finally {
      if (ownsOperation()) {
        setNniOwnerActionLoading(null);
      }
    }
  };

  const clearNniOwnerKeyPair = () => { if (isCurrent()) setNniOwnerKeyPair(null); };

  const recoverNniOwner = async (ownerPrivateKey: string) => {
    if (!isCurrent()) return null;
    const ownsOperation = beginOwnerOperation();
    const nodeUrl = selectedNniNodeUrl();
    if (!nodeUrl) {
      setNniActionError(t("请先填写至少一个远程 NNI 节点地址。", "Enter at least one remote NNI node URL first."));
      return null;
    }
    setNniOwnerActionLoading("recover");
    setNniActionError(null);
    setNniActionMessage(null);
    try {
      assertNniPrivateKeyOperationsAllowed();
      const validation = validateNniOwnerPrivateKey(ownerPrivateKey);
      if (!validation.ok) {
        throw new Error("nni_owner_private_key_invalid");
      }
      const challengeResponse = await apiFetch(`/v1/nni/owner/recover`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          node_url: nodeUrl,
          asset_owner_pubkey: validation.publicKey,
        }),
      });
      if (!ownsOperation()) return null;
      const challengeBody = (await challengeResponse.json()) as ApiResponse<NniOwnerRecoveryChallengeResponse>;
      if (!ownsOperation()) return null;
      if (!challengeResponse.ok || !challengeBody.ok || !challengeBody.data) {
        throw new Error(nniJoinErrorMessage(
          challengeBody.error,
          challengeBody.data,
          `NNI recovery failed (${challengeResponse.status})`,
          lang,
        ));
      }
      const challenge = challengeBody.data;
      const signed = signNniOwnerChallenge(validation.normalized, challenge.signing_payload);
      if (signed.publicKey !== validation.publicKey || challenge.asset_owner_pubkey !== validation.publicKey) {
        throw new Error("nni_owner_recovery_identity_changed");
      }
      const verifyResponse = await apiFetch(`/v1/nni/owner/recover`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          node_url: nodeUrl,
          asset_owner_pubkey: validation.publicKey,
          task_id: challenge.task_id,
          device_signature: challenge.device_signature,
          owner_signature: signed.signature,
        }),
      });
      if (!ownsOperation()) return null;
      const body = (await verifyResponse.json()) as ApiResponse<NniOwnerRecoveryResponse>;
      if (!ownsOperation()) return null;
      if (!verifyResponse.ok || !body.ok || !body.data) {
        throw new Error(nniJoinErrorMessage(
          body.error,
          body.data,
          `NNI recovery failed (${verifyResponse.status})`,
          lang,
        ));
      }
      setNniAssetOwnerPubkey(body.data.asset_owner_pubkey);
      setNniOwnerKeyPair(null);
      await setNniJoinedPersisted(false, { persistRemoteNodes: true, ownsOperation });
      if (!ownsOperation()) return null;
      setNniActionMessage(t(
        "资产账户已恢复到当前设备，旧设备授权已撤销。心跳尚未开启，请点击加入后启动。",
        "The asset account was recovered to this device and the old device authorization was revoked. Heartbeats remain off until you select Join.",
      ));
      return body.data;
    } catch (err) {
      if (!ownsOperation()) return null;
      setNniActionError(nniPrivateKeyErrorMessage(err, t));
      return null;
    } finally {
      if (ownsOperation()) {
        setNniOwnerActionLoading(null);
      }
    }
  };

  const startNniCustomOwnerAuthorization = async (ownerPublicKey: string) => {
    if (!isCurrent()) return null;
    const ownsOperation = beginOwnerOperation();
    const validation = validateNniOwnerPublicKey(ownerPublicKey);
    if (!validation.ok) {
      setNniActionError(t("资产公钥格式无效。", "The asset public key format is invalid."));
      return null;
    }
    const replaceExistingOwner = Boolean(
      nniAssetOwnerPubkey && nniAssetOwnerPubkey !== validation.normalized,
    );
    if (nniAssetOwnerPubkey === validation.normalized) {
      setNniActionError(t("当前设备已经绑定这个资产公钥。", "This device already uses this asset public key."));
      return null;
    }
    const status = nniStatus ?? (await fetchNniDeviceStatus(false));
    if (!ownsOperation()) return null;
    if (!status?.signature_chip_present) {
      setNniActionError(t(
        "当前设备没有可用的签名芯片，不能修改资产授权。",
        "This device has no available signing chip, so asset authorization cannot be changed.",
      ));
      return null;
    }
    setNniOwnerActionLoading("custom");
    setNniActionError(null);
    setNniActionMessage(null);
    try {
      const task = await requestNniJoinTask(validation.normalized, replaceExistingOwner, ownsOperation);
      if (!ownsOperation()) return null;
      if (!task?.challenge) throw new Error("nni_join_challenge_missing");
      const signatureResult = await runNniDeviceAction("sign_challenge", {
        challenge: task.challenge,
        ownsOperation,
      });
      if (!ownsOperation()) return null;
      const deviceSignature = signatureResult?.payload?.signature;
      if (!deviceSignature) throw new Error("nni_join_signature_missing");
      if (task.owner_signature_required !== true) {
        throw new Error("nni_target_owner_signature_requirement_missing");
      }
      const challenge: NniOwnerAuthorizationChallenge = {
        mode: "bind",
        startSimulatedHeartbeat: status.simulated === true && !replaceExistingOwner,
        taskId: task.task_id,
        nodeUrl: task.node_url,
        signingPayload: task.challenge,
        deviceSignature,
        targetOwnerPublicKey: validation.normalized,
        replaceExistingOwner,
      };
      ownerOperations.challenge = challenge;
      setNniOwnerAuthorizationChallenge(challenge);
      setNniActionMessage(t(
        "设备签名已完成。请使用目标资产密钥签名下方数据。",
        "The device signature is ready. Sign the payload with the target asset key.",
      ));
      return challenge;
    } catch (err) {
      if (!ownsOperation()) return null;
      setNniActionError(formatNniErrorCause(err, t, t("资产绑定请求失败。", "Asset binding request failed.")));
      return null;
    } finally {
      if (ownsOperation()) {
        setNniOwnerActionLoading(null);
      }
    }
  };

  const startNniOwnerUnbind = async () => {
    if (!isCurrent()) return null;
    const ownsOperation = beginOwnerOperation();
    if (!nniAssetOwnerPubkey) {
      setNniActionError(t("当前设备没有已绑定的资产公钥。", "This device has no bound asset public key."));
      return null;
    }
    const status = nniStatus ?? (await fetchNniDeviceStatus(false));
    if (!ownsOperation()) return null;
    if (!status?.signature_chip_present) {
      setNniActionError(t(
        "当前设备没有可用的签名芯片，不能解绑资产密钥。",
        "This device has no available signing chip, so the asset key cannot be unbound.",
      ));
      return null;
    }
    const confirmed = await showConfirm({
      title: t("解绑资产密钥", "Unbind asset key"),
      message: t(
        "解绑只使用当前硬件设备签名，不需要资产私钥；它只撤销当前设备，不影响同一资产账户下的其他设备。能控制设备签名的人可以执行解绑，并把当前设备未来的奖励改绑到其能签名的新账户。完成后当前设备会停止 NNI 心跳，重新绑定后才能继续获得奖励。",
        "Unbinding uses only this hardware device signature and does not require the asset private key. It revokes only this device and leaves other devices on the same asset account unchanged. Anyone controlling the device signer can unbind it and redirect this device's future rewards to a new asset account they can sign for. NNI heartbeats stop until this device is bound again.",
      ),
      confirmLabel: t("继续解绑", "Continue"),
      tone: "danger",
    });
    if (!ownsOperation()) return null;
    if (!confirmed) return null;
    setNniAssetOwnerPubkey(null);
    setNniJoined(false);
    setNniOwnerAuthorizationChallenge(null);
    const nodeUrl = selectedNniNodeUrl();
    setNniOwnerActionLoading("unbind");
    setNniActionError(null);
    setNniActionMessage(null);
    try {
      const res = await apiFetch(`/v1/nni/owner/unbind/request`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ node_url: nodeUrl }),
      });
      if (!ownsOperation()) return null;
      const body = (await res.json()) as ApiResponse<NniOwnerUnbindTaskResponse>;
      if (!ownsOperation()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(nniJoinErrorMessage(body.error, body.data, t("资产解绑请求未完成。", "The asset unbind request did not complete."), lang));
      }
      const signatureResult = await runNniDeviceAction("sign_challenge", {
        challenge: body.data.signing_payload,
        ownsOperation,
      });
      if (!ownsOperation()) return null;
      const deviceSignature = signatureResult?.payload?.signature;
      if (!deviceSignature) throw new Error("nni_asset_unbind_device_signature_missing");
      const verifyRes = await apiFetch(`/v1/nni/owner/unbind/verify`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          task_id: body.data.task_id,
          node_url: body.data.node_url,
          device_signature: deviceSignature,
        }),
      });
      if (!ownsOperation()) return null;
      const verifyBody = (await verifyRes.json()) as ApiResponse<NniOwnerUnbindVerifyResponse>;
      if (!ownsOperation()) return null;
      if (!verifyRes.ok || !verifyBody.ok || !verifyBody.data) {
        throw new Error(nniJoinErrorMessage(
          verifyBody.error,
          verifyBody.data,
          `NNI unbind verify failed (${verifyRes.status})`,
          lang,
        ));
      }
      setNniAssetOwnerPubkey(null);
      setNniJoined(false);
      setNniActionMessage(t(
        "设备签名已验证，当前设备已经解绑资产密钥。",
        "The device signature was verified and the asset key was unbound from this device.",
      ));
      return verifyBody.data;
    } catch {
      if (!ownsOperation()) return null;
      setNniActionError(t(
        "本机保存的资产公钥已清除，心跳已停止；远端解绑尚未确认，请在网络恢复后重新绑定或检查远端记录。",
        "The locally stored asset public key was cleared and heartbeats stopped. Remote unbinding is not confirmed; reconnect or review the remote record after network recovery.",
      ));
      return null;
    } finally {
      if (ownsOperation()) {
        setNniOwnerActionLoading(null);
      }
    }
  };

  const verifyNniOwnerAuthorization = async (
    challenge: NniOwnerAuthorizationChallenge,
    ownerSignatureInput: string,
  ) => {
    if (!isCurrent()) return null;
    if (ownerOperations.challenge !== challenge || ownerOperations.verifying) return null;
    const revision = ownerOperations.revision;
    const ownsOperation = () => isCurrent() && ownerOperations.revision === revision;
    const ownerSignature = normalizeNniOwnerSignature(ownerSignatureInput);
    if (!ownerSignature) {
      setNniActionError(t("资产签名必须是 128 位十六进制。", "The asset signature must be 128 hexadecimal characters."));
      return null;
    }
    ownerOperations.verifying = true;
    setNniOwnerActionLoading("custom");
    setNniActionError(null);
    try {
      const verified = await verifyNniJoinTask(
        challenge.taskId,
        challenge.nodeUrl,
        challenge.deviceSignature,
        {
          ownerSignature,
          replaceExistingOwner: challenge.replaceExistingOwner,
          ownsOperation,
        },
      );
      if (!ownsOperation()) return null;
      if (!verified?.joined || !verified.compliant) throw new Error("nni_join_verify_rejected");
      const autoStart = challenge.startSimulatedHeartbeat === true;
      if (autoStart && (verified.asset_owner_pubkey !== challenge.targetOwnerPublicKey || verified.task_id !== challenge.taskId)) {
        throw new Error("nni_simulated_binding_mismatch");
      }
      const persisted = await setNniJoinedPersisted(autoStart, { persistRemoteNodes: true, ownsOperation });
      if (!ownsOperation()) return null;
      setNniAssetOwnerPubkey(verified.asset_owner_pubkey ?? challenge.targetOwnerPublicKey);
      setNniOwnerKeyPair(null);
      ownerOperations.challenge = null;
      setNniOwnerAuthorizationChallenge(null);
      if (autoStart) {
        setNniDeviceAuthorizationDenied(false);
        if (!persisted) {
          setNniJoined(false);
          setNniActionError(t("资产账户已绑定，心跳未能开启。请点击加入重试。", "Your account is bound. Select Join to retry starting heartbeats."));
        } else {
          setNniActionMessage(t("模拟芯片已加入白名单，心跳已开启。奖励按有效心跳结算。", "Your simulated chip is enrolled. Heartbeats have started. Rewards depend on accepted heartbeats."));
        }
        return verified;
      }
      setNniActionMessage(t(
        challenge.replaceExistingOwner
          ? "目标资产签名已验证，资产公钥已更换。心跳尚未开启，请点击加入后启动。"
          : "目标资产签名已验证，资产账户已绑定。心跳尚未开启，请点击加入后启动。",
        challenge.replaceExistingOwner
          ? "The target asset signature was verified and the asset public key was replaced. Heartbeats remain off until you select Join."
          : "The target asset signature was verified and the asset account was bound. Heartbeats remain off until you select Join.",
      ));
      return verified;
    } catch (err) {
      if (!ownsOperation()) return null;
      setNniActionError(formatNniErrorCause(err, t, t("资产授权失败。", "Asset authorization failed.")));
      return null;
    } finally {
      if (ownsOperation()) {
        ownerOperations.verifying = false;
        setNniOwnerActionLoading(null);
      }
    }
  };

  const completeNniOwnerAuthorization = async (ownerSignatureInput: string) => {
    if (!isCurrent()) return null;
    const challenge = ownerOperations.challenge;
    if (!challenge) {
      setNniActionError(t("当前没有待签名的资产操作。", "There is no pending asset authorization."));
      return null;
    }
    return verifyNniOwnerAuthorization(challenge, ownerSignatureInput);
  };

  const authorizeNniOwnerWithPrivateKey = async (ownerPrivateKeyInput: string) => {
    if (!isCurrent()) return null;
    try {
      assertNniPrivateKeyOperationsAllowed();
    } catch (err) {
      if (!isCurrent()) return null;
      setNniActionError(nniPrivateKeyErrorMessage(err, t));
      return null;
    }
    const validation = validateNniOwnerPrivateKey(ownerPrivateKeyInput);
    if (!validation.ok) {
      setNniActionError(t(
        "资产私钥无效。请检查 Base58 编码、K1 校验和及密钥内容。",
        "The asset private key is invalid. Check its Base58 encoding, K1 checksum, and key data.",
      ));
      return null;
    }

    const challenge = await startNniCustomOwnerAuthorization(validation.publicKey);
    if (!isCurrent()) return null;
    if (!challenge || ownerOperations.challenge !== challenge) return null;
    const revision = ownerOperations.revision;
    const ownsOperation = () => isCurrent() && ownerOperations.revision === revision;
    try {
      const signed = signNniOwnerChallenge(validation.normalized, challenge.signingPayload);
      if (signed.publicKey !== challenge.targetOwnerPublicKey) {
        throw new Error("nni_owner_private_key_target_mismatch");
      }
      return await verifyNniOwnerAuthorization(challenge, signed.signature);
    } catch (err) {
      if (!ownsOperation()) return null;
      setNniActionError(nniPrivateKeyErrorMessage(err, t));
      return null;
    }
  };

  const cancelNniOwnerAuthorization = () => {
    if (!isCurrent()) return;
    beginOwnerOperation();
  };

  const fetchNniConfig = (silent = false) => runCoalescedRead(
    readRequests,
    `config:${configRequests.revision}`,
    async () => {
    if (!isCurrent()) return null;
    if (configRequests.pendingWrites) return null;
    const revision = configRequests.revision;
    if (!silent) setNniConfigLoading(true);
    if (!silent) setNniConfigError(null);
    try {
      const res = await fetchResilientRead(apiFetch, `/v1/nni/config`);
      if (!isCurrent()) return null;
      const body = (await res.json()) as ApiResponse<NniConfigResponse>;
      if (!isCurrent()) return null;
      if (revision !== configRequests.revision) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `nni_config_load_http_${res.status}`);
      }
      applyNniConfigResponse(body.data);
      if (!silent) setNniConfigMessage(null);
    } catch (err) {
      if (!isCurrent()) return null;
      if (revision !== configRequests.revision) return null;
      const message = formatNniErrorCause(err, t, t("NNI 配置暂时无法读取。", "NNI configuration is temporarily unavailable."));
      if (!silent) setNniConfigError(message);
    } finally {
      if (isCurrent()) {
        if (!silent) setNniConfigLoading(false);
      }
    }
    },
  );

  const fetchNniHeartbeatRecords = (page = nniHeartbeatRecordsPage, silent = false) => {
    if (!isCurrent()) return Promise.resolve(null);
    const safePage = Math.max(1, Math.floor(page));
    selectedReadPages.set("fetchNniHeartbeatRecords", safePage);
    const isCurrentPage = () => isCurrent() && selectedReadPages.get("fetchNniHeartbeatRecords") === safePage;
    return runCoalescedRead(readRequests, `heartbeat-records:${safePage}`, async () => {
    if (!isCurrentPage()) return null;
    if (!silent) {
      setNniHeartbeatRecordsLoading(true);
      setNniHeartbeatRecordsError(null);
      setNniHeartbeatRecordsMessage(null);
    }
    try {
      const params = new URLSearchParams({
        page: String(safePage),
        per_page: String(NNI_HEARTBEAT_RECORDS_PAGE_SIZE),
      });
      const res = await fetchResilientRead(apiFetch, `/v1/nni/records?${params.toString()}`);
      if (!isCurrentPage()) return null;
      const body = (await res.json()) as ApiResponse<NniHeartbeatRecordsResponse>;
      if (!isCurrentPage()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `nni_request_records_load_http_${res.status}`);
      }
      setNniHeartbeatRecords(body.data.records ?? []);
      setNniHeartbeatRecordsPage(body.data.page || safePage);
      setNniHeartbeatRecordsTotal(body.data.total ?? 0);
      setNniHeartbeatRecordsTotalPages(Math.max(1, body.data.total_pages ?? 1));
      setNniHeartbeatRecordsError(null);
    } catch (err) {
      if (!isCurrentPage()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 请求记录暂时无法读取。", "NNI request history is temporarily unavailable."));
      if (!silent) setNniHeartbeatRecordsError(message);
    } finally {
      if (isCurrentPage()) {
        if (!silent) setNniHeartbeatRecordsLoading(false);
      }
    }
    });
  };

  const clearNniHeartbeatRecords = async () => {
    if (!isCurrent()) return null;
    const confirmed = await showConfirm({
      title: t("清理 NNI 请求记录", "Clear NNI request records"),
      message: t(
        "确定清理本机 NNI 请求记录吗？这只会清理本机保存的加入和心跳历史，不会修改远程 NNI 服务端记录。",
        "Clear local NNI request records? This only clears Join and Heartbeat history saved on this device and will not change remote NNI server records.",
      ),
      confirmLabel: t("清理", "Clear"),
      tone: "danger",
    });
    if (!isCurrent()) return null;
    if (!confirmed) return;
    setNniHeartbeatRecordsClearing(true);
    setNniHeartbeatRecordsError(null);
    setNniHeartbeatRecordsMessage(null);
    try {
      const res = await apiFetch(`/v1/nni/records/clear`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({}),
      });
      if (!isCurrent()) return null;
      const rawText = await res.text();
      if (!isCurrent()) return null;
      let body: ApiResponse<{ deleted_records?: number }>;
      try {
        body = JSON.parse(rawText) as ApiResponse<{ deleted_records?: number }>;
      } catch {
      if (!isCurrent()) return null;
        throw new Error(t("NNI 请求记录清理接口返回了非 JSON 内容。", "The NNI request records clear endpoint returned non-JSON content."));
      }
      if (!res.ok || !body.ok) {
        throw new Error(body.error || `nni_request_records_clear_http_${res.status}`);
      }
      const deletedRecords = body.data?.deleted_records ?? 0;
      setNniHeartbeatRecords([]);
      setNniHeartbeatRecordsPage(1);
      setNniHeartbeatRecordsTotal(0);
      setNniHeartbeatRecordsTotalPages(1);
      setNniHeartbeatRecordsMessage(
        t(
          `已清理 ${deletedRecords} 条本机 NNI 请求记录。`,
          `${deletedRecords} local NNI request records cleared.`,
        ),
      );
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 请求记录清理失败。", "NNI request history could not be cleared."));
      setNniHeartbeatRecordsError(message);
    } finally {
      if (isCurrent()) {
        setNniHeartbeatRecordsClearing(false);
      }
    }
  };

  const fetchNniHeartbeatErrors = (page = nniHeartbeatErrorsPage, silent = false) => {
    if (!isCurrent()) return Promise.resolve(null);
    const safePage = Math.max(1, Math.floor(page));
    selectedReadPages.set("fetchNniHeartbeatErrors", safePage);
    const isCurrentPage = () => isCurrent() && selectedReadPages.get("fetchNniHeartbeatErrors") === safePage;
    return runCoalescedRead(readRequests, `heartbeat-errors:${safePage}`, async () => {
    if (!isCurrentPage()) return null;
    if (!silent) {
      setNniHeartbeatErrorsLoading(true);
      setNniHeartbeatErrorsError(null);
      setNniHeartbeatErrorsMessage(null);
    }
    try {
      const params = new URLSearchParams({
        page: String(safePage),
        per_page: String(NNI_HEARTBEAT_ERRORS_PAGE_SIZE),
      });
      const res = await fetchResilientRead(apiFetch, `/v1/nni/heartbeat/errors?${params.toString()}`);
      if (!isCurrentPage()) return null;
      const rawText = await res.text();
      if (!isCurrentPage()) return null;
      let body: ApiResponse<NniHeartbeatErrorsResponse>;
      try {
        body = JSON.parse(rawText) as ApiResponse<NniHeartbeatErrorsResponse>;
      } catch {
      if (!isCurrentPage()) return null;
        const trimmed = rawText.trim().toLowerCase();
        if (trimmed.startsWith("<!doctype") || trimmed.startsWith("<html")) {
          throw new Error(
            t(
              "后端心跳错误接口还不可用，通常是 clawd 还没更新或正在重启。请等待编译重启完成后再刷新。",
              "The backend heartbeat error endpoint is not available yet. clawd is usually still updating or restarting; refresh after the build restart completes.",
            ),
          );
        }
        throw new Error(t("NNI 心跳错误接口返回了非 JSON 内容。", "The NNI heartbeat error endpoint returned non-JSON content."));
      }
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `nni_heartbeat_errors_load_http_${res.status}`);
      }
      setNniHeartbeatErrors(body.data.records ?? []);
      setNniHeartbeatErrorsPage(body.data.page || safePage);
      setNniHeartbeatErrorsTotal(body.data.total ?? 0);
      setNniHeartbeatErrorsTotalPages(Math.max(1, body.data.total_pages ?? 1));
      setNniHeartbeatErrorsError(null);
    } catch (err) {
      if (!isCurrentPage()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 心跳错误暂时无法读取。", "NNI heartbeat errors are temporarily unavailable."));
      if (!silent) setNniHeartbeatErrorsError(message);
    } finally {
      if (isCurrentPage()) {
        if (!silent) setNniHeartbeatErrorsLoading(false);
      }
    }
    });
  };

  const clearNniHeartbeatErrors = async () => {
    if (!isCurrent()) return null;
    const confirmed = await showConfirm({
      title: t("清理心跳错误", "Clear heartbeat errors"),
      message: t(
        "确定清理本机心跳错误记录吗？这只会清理本机页面里的错误历史，不会修改远程 NNI 服务端请求记录。",
        "Clear local heartbeat error history? This only clears the local error history shown here and will not change remote NNI server request records.",
      ),
      confirmLabel: t("清理", "Clear"),
      tone: "danger",
    });
    if (!isCurrent()) return null;
    if (!confirmed) return;
    setNniHeartbeatErrorsClearing(true);
    setNniHeartbeatErrorsError(null);
    setNniHeartbeatErrorsMessage(null);
    try {
      const res = await apiFetch(`/v1/nni/heartbeat/errors/clear`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({}),
      });
      if (!isCurrent()) return null;
      const rawText = await res.text();
      if (!isCurrent()) return null;
      let body: ApiResponse<{ deleted_records?: number }>;
      try {
        body = JSON.parse(rawText) as ApiResponse<{ deleted_records?: number }>;
      } catch {
      if (!isCurrent()) return null;
        throw new Error(t("NNI 心跳错误清理接口返回了非 JSON 内容。", "The NNI heartbeat error clear endpoint returned non-JSON content."));
      }
      if (!res.ok || !body.ok) {
        throw new Error(body.error || `nni_heartbeat_errors_clear_http_${res.status}`);
      }
      const deletedRecords = body.data?.deleted_records ?? 0;
      setNniHeartbeatErrors([]);
      setNniHeartbeatErrorsPage(1);
      setNniHeartbeatErrorsTotal(0);
      setNniHeartbeatErrorsTotalPages(1);
      setNniHeartbeatErrorsMessage(
        t(
          `已清理 ${deletedRecords} 条本机心跳错误记录。`,
          `${deletedRecords} local heartbeat error records cleared.`,
        ),
      );
      await fetchNniConfig(true);
      if (!isCurrent()) return null;
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 心跳错误清理失败。", "NNI heartbeat errors could not be cleared."));
      setNniHeartbeatErrorsError(message);
    } finally {
      if (isCurrent()) {
        setNniHeartbeatErrorsClearing(false);
      }
    }
  };

  const fetchNniRewards = (page = nniRewards?.page ?? 1, silent = false) => {
    if (!isCurrentNode()) return Promise.resolve(null);
    const safePage = Math.max(1, Math.floor(page));
    selectedReadPages.set("fetchNniRewards", safePage);
    const isCurrentPage = () => isCurrentNode() && selectedReadPages.get("fetchNniRewards") === safePage;
    return runCoalescedRead(remoteReads, `rewards:${safePage}`, async () => {
    if (!isCurrentPage()) return null;
    if (!silent) {
      setNniRewardsLoading(true);
      setNniRewardsError(null);
    }
    try {
      const params = new URLSearchParams({
        page: String(safePage),
        per_page: String(NNI_REWARDS_PAGE_SIZE),
      });
      const res = await fetchResilientRead(apiFetch, `/v1/nni/rewards?${params.toString()}`);
      if (!isCurrentPage()) return null;
      const body = (await res.json()) as ApiResponse<NniRewardsResponse>;
      if (!isCurrentPage()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `nni_reward_records_load_http_${res.status}`);
      }
      setNniRewards(body.data);
      setNniRewardsError(null);
    } catch (err) {
      if (!isCurrentPage()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 奖励记录暂时无法读取。", "NNI reward history is temporarily unavailable."));
      if (!silent) setNniRewardsError(message);
    } finally {
      if (isCurrentPage()) {
        if (!silent) setNniRewardsLoading(false);
      }
    }
    });
  };

  const fetchNniNetworkStats = (silent = false) => runCoalescedRead(
    remoteReads,
    "network-stats",
    async () => {
      if (!isCurrentNode()) return null;
      if (!silent) {
        setNniNetworkStatsLoading(true);
        setNniNetworkStatsError(null);
      }
      try {
        const res = await fetchResilientRead(apiFetch, "/v1/nni/network-stats");
        if (!isCurrentNode()) return null;
        const body = (await res.json()) as ApiResponse<NniNetworkStatsResponse>;
        if (!isCurrentNode()) return null;
        if (!res.ok || !body.ok || !body.data) {
          throw new Error(body.error || `nni_network_stats_load_http_${res.status}`);
        }
        setNniNetworkStats(body.data);
        setNniNetworkStatsError(null);
      } catch (err) {
        if (!isCurrentNode()) return null;
        const message = formatNniErrorCause(err, t, t("NNI 网络状态暂时无法读取。", "NNI network status is temporarily unavailable."));
        if (!silent) setNniNetworkStatsError(message);
      } finally {
        if (isCurrentNode()) {
          if (!silent) setNniNetworkStatsLoading(false);
        }
      }
    },
  );

  const saveNniConfig = async () => {
    if (!isCurrent()) return null;
    setNniConfigSaving(true);
    setNniConfigError(null);
    setNniConfigMessage(null);
    try {
      const saved = await postNniConfig(nniNodeConfigPatch(), "nni_config_save_http");
      if (!isCurrent() || !saved) return null;
      setNniConfigMessage(
        t(
          "远程 NNI 节点已保存到独立运行数据，不会修改主配置文件。",
          "Remote NNI nodes were saved to independent runtime data without changing the main config file.",
        ),
      );
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatNniErrorCause(err, t, t("NNI 配置保存失败。", "NNI configuration could not be saved."));
      setNniConfigError(message);
    } finally {
      if (isCurrent()) {
        setNniConfigSaving(false);
      }
    }
  };

  const joinNni = async () => {
    if (!isCurrent()) return null;
    setNniActionLoading("join_nni");
    setNniActionError(null);
    setNniActionMessage(null);
    setNniDeviceAuthorizationDenied(false);
    const status = nniStatus ?? (await fetchNniDeviceStatus(false));
    if (!isCurrent()) return null;
    if (!status?.signature_chip_present) {
      setNniActionError(
        nniDeviceMessage(status, lang) ||
          t(
            "未检测到芯片，暂时不能加入需要设备签名的 NNI。",
            "No chip was detected, so this device cannot join signed NNI yet.",
          ),
      );
      await setNniJoinedPersisted(false);
      if (!isCurrent()) return null;
      setNniActionLoading(null);
      return;
    }
    try {
      const ownerKeyPair = nniOwnerKeyPair;
      if (!nniAssetOwnerPubkey && !ownerKeyPair) {
        await generateNniOwnerKeyPair();
        if (!isCurrent()) return null;
        return;
      }
      if (!nniAssetOwnerPubkey && ownerKeyPair) {
        await authorizeNniOwnerWithPrivateKey(ownerKeyPair.private_key);
        if (!isCurrent()) return null;
        return;
      }
      const enabled = await setNniJoinedPersisted(true, { persistRemoteNodes: true });
      if (!isCurrent()) return null;
      if (!enabled) {
        throw new Error("nni_config_update_failed");
      }
      setNniOwnerKeyPair(null);
      setNniDeviceAuthorizationDenied(false);
      setNniActionMessage(
        t(
          "设备签名已通过服务端验证，NNI 已开始运行。",
          "The device signature was verified by the server, and NNI is now running.",
        ),
      );
      await fetchNniHeartbeatRecords(1, true);
      if (!isCurrent()) return null;
      await fetchNniRewards(1, true);
      if (!isCurrent()) return null;
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatNniErrorCause(err, t, t("加入 NNI 未完成。", "Joining NNI did not complete."));
      setNniActionError(message);
      await setNniJoinedPersisted(false);
      if (!isCurrent()) return null;
    } finally {
      if (isCurrent()) {
        setNniActionLoading(null);
      }
    }
  };

  const updateNniRemoteNodes = (value: string) => {
    if (!isCurrent()) return;
    setNniRemoteNodes(value);
    const nodeUrls = parseNniRemoteNodeUrls(value);
    if (!nodeUrls.includes(nniSelectedNodeUrl)) {
      setNniSelectedNodeUrl(nodeUrls[0] ?? "");
    }
    if (!nodeUrls.includes(nniAssetServiceNodeUrl)) {
      setNniAssetServiceNodeUrl(
        nodeUrls.includes(nniSelectedNodeUrl) ? nniSelectedNodeUrl : nodeUrls[0] ?? "",
      );
    }
    if (!nodeUrls.includes(nniBancorServiceNodeUrl)) {
      setNniBancorServiceNodeUrl(
        nodeUrls.includes(nniSelectedNodeUrl) ? nniSelectedNodeUrl : nodeUrls[0] ?? "",
      );
    }
    setNniDeviceAuthorizationDenied(false);
    setNniConfigMessage(null);
    setNniConfigError(null);
  };

  const updateNniSelectedNodeUrl = (value: string) => {
    if (!isCurrent()) return;
    if (!nniRemoteNodeUrls().includes(value)) return;
    setNniSelectedNodeUrl(value);
    setNniDeviceAuthorizationDenied(false);
    setNniConfigMessage(null);
    setNniConfigError(null);
  };

  const updateNniAssetServiceNodeUrl = async (value: string): Promise<boolean> => {
    if (!isCurrent()) return false;
    if (!nniRemoteNodeUrls().includes(value)) {
      setNniAssetServiceNodeError(t("请选择已配置的节点。", "Select a configured node."));
      return false;
    }
    if (!configRequests.pendingWrites && value === selectedNniAssetServiceNodeUrl()) return true;
    const ownsWrite = beginServiceNodeWrite("assets");
    setNniAssetServiceNodeSaving(true);
    setNniAssetServiceNodeError(null);
    try {
      const saved = await postNniConfig({ asset_service_node_url: value }, "nni_asset_service_node_update_http");
      return isCurrent() && Boolean(saved);
    } catch (err) {
      if (!ownsWrite()) return false;
      setNniAssetServiceNodeError(formatNniErrorCause(
        err,
        t,
        t("资产服务节点切换失败。", "Asset service node switch failed."),
      ));
      return false;
    } finally {
      if (ownsWrite()) {
        setNniAssetServiceNodeSaving(false);
      }
    }
  };

  const updateNniBancorServiceNodeUrl = async (value: string): Promise<boolean> => {
    if (!isCurrent()) return false;
    if (!nniRemoteNodeUrls().includes(value)) {
      setNniBancorServiceNodeError(t("请选择已配置的节点。", "Select a configured node."));
      return false;
    }
    if (!configRequests.pendingWrites && value === selectedNniBancorServiceNodeUrl()) return true;
    const ownsWrite = beginServiceNodeWrite("bancor");
    setNniBancorServiceNodeSaving(true);
    setNniBancorServiceNodeError(null);
    try {
      const saved = await postNniConfig({ bancor_service_node_url: value }, "nni_bancor_service_node_update_http");
      return isCurrent() && Boolean(saved);
    } catch (err) {
      if (!ownsWrite()) return false;
      setNniBancorServiceNodeError(formatNniErrorCause(
        err,
        t,
        t("BANCOR 节点切换失败。", "BANCOR node switch failed."),
      ));
      return false;
    } finally {
      if (ownsWrite()) {
        setNniBancorServiceNodeSaving(false);
      }
    }
  };

  const addNniFinancialServiceNodeUrl = async (
    service: "assets" | "bancor",
    value: string,
  ): Promise<boolean> => {
    if (!isCurrent()) return false;
    const currentNodes = nniRemoteNodeUrls();
    if (currentNodes.includes(value)) {
      return service === "assets"
        ? updateNniAssetServiceNodeUrl(value)
        : updateNniBancorServiceNodeUrl(value);
    }
    const ownsWrite = beginServiceNodeWrite(service);
    const setSaving = service === "assets"
      ? setNniAssetServiceNodeSaving
      : setNniBancorServiceNodeSaving;
    const setError = service === "assets"
      ? setNniAssetServiceNodeError
      : setNniBancorServiceNodeError;
    setSaving(true);
    setError(null);
    try {
      const saved = await postNniConfig(() => {
        const confirmed = configRequests.confirmed;
        return {
          remote_nodes: [...new Set([...(confirmed?.remote_nodes ?? currentNodes), value])],
          selected_node_url: confirmed?.selected_node_url ?? (selectedNniNodeUrl() || undefined),
          bancor_service_node_url: service === "bancor"
            ? value : confirmed?.bancor_service_node_url ?? selectedNniBancorServiceNodeUrl(),
          asset_service_node_url: service === "assets"
            ? value : confirmed?.asset_service_node_url ?? selectedNniAssetServiceNodeUrl(),
        };
      }, "nni_financial_service_node_update_http");
      return isCurrent() && Boolean(saved);
    } catch (err) {
      if (!ownsWrite()) return false;
      setError(formatNniErrorCause(
        err,
        t,
        t("自定义节点添加失败。", "Failed to add the custom node."),
      ));
      return false;
    } finally {
      if (ownsWrite()) {
        setSaving(false);
      }
    }
  };

  const addNniAssetServiceNodeUrl = (value: string) =>
    addNniFinancialServiceNodeUrl("assets", value);
  const addNniBancorServiceNodeUrl = (value: string) =>
    addNniFinancialServiceNodeUrl("bancor", value);

  return {
    nniStatus,
    nniStatusLoading,
    nniStatusError,
    nniActionLoading,
    nniActionResult,
    nniActionError,
    nniActionMessage,
    nniDeviceAuthorizationDenied,
    nniJoined,
    nniAssetOwnerPubkey,
    nniOwnerKeyPair,
    nniOwnerActionLoading,
    nniOwnerAuthorizationChallenge,
    nniRemoteNodes,
    nniRemoteNodeUrls: nniRemoteNodeUrls(),
    nniSelectedNodeUrl: selectedNniNodeUrl(),
    nniActiveNodeUrl,
    nniBancorServiceNodeUrl: selectedNniBancorServiceNodeUrl(),
    nniBancorServiceNodeSaving,
    nniBancorServiceNodeError,
    nniAssetServiceNodeUrl: selectedNniAssetServiceNodeUrl(),
    nniAssetServiceNodeSaving,
    nniAssetServiceNodeError,
    nniRemoteNodeCount: nniRemoteNodeUrls().length,
    nniHeartbeatIntervalSeconds,
    nniHeartbeatRequestCount,
    nniHeartbeatRetryLimit,
    nniLastHeartbeatAtTs,
    nniLastHeartbeatNetworkFailures,
    nniHeartbeatRecords,
    nniHeartbeatRecordsPage,
    nniHeartbeatRecordsTotal,
    nniHeartbeatRecordsTotalPages,
    nniHeartbeatRecordsLoading,
    nniHeartbeatRecordsClearing,
    nniHeartbeatRecordsError,
    nniHeartbeatRecordsMessage,
    nniHeartbeatErrors,
    nniHeartbeatErrorsPage,
    nniHeartbeatErrorsTotal,
    nniHeartbeatErrorsTotalPages,
    nniHeartbeatErrorsLoading,
    nniHeartbeatErrorsClearing,
    nniHeartbeatErrorsError,
    nniHeartbeatErrorsMessage,
    nniRewards,
    nniRewardsLoading,
    nniRewardsError,
    nniNetworkStats,
    nniNetworkStatsLoading,
    nniNetworkStatsError,
    nniConfigLoading,
    nniConfigSaving,
    nniConfigError,
    nniConfigMessage,
    setNniActionMessage,
    setNniActionError,
    fetchNniDeviceStatus,
    ensureNniDeviceStatus,
    setNniJoinedPersisted,
    joinNni,
    generateNniOwnerKeyPair,
    clearNniOwnerKeyPair,
    recoverNniOwner,
    startNniCustomOwnerAuthorization,
    authorizeNniOwnerWithPrivateKey,
    startNniOwnerUnbind,
    completeNniOwnerAuthorization,
    cancelNniOwnerAuthorization,
    fetchNniConfig,
    saveNniConfig,
    updateNniRemoteNodes,
    updateNniSelectedNodeUrl,
    updateNniBancorServiceNodeUrl,
    updateNniAssetServiceNodeUrl,
    addNniBancorServiceNodeUrl,
    addNniAssetServiceNodeUrl,
    fetchNniHeartbeatRecords,
    clearNniHeartbeatRecords,
    fetchNniHeartbeatErrors,
    clearNniHeartbeatErrors,
    fetchNniRewards,
    fetchNniNetworkStats,
    runNniDeviceAction,
    setNniDeviceSimulation,
  };
}
