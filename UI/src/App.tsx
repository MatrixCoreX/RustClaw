import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ConsoleLayout } from "./components/ConsoleLayout";
import { RenderErrorBoundary } from "./components/RenderErrorBoundary";
import { FactoryResetModal } from "./components/FactoryResetModal";
import { SignInPage } from "./components/SignInPage";
import { StoragePressureBanner } from "./components/StoragePressureBanner";
import { BANCOR_CANDLE_AUTO_REFRESH_SECONDS } from "./lib/bancor-refresh";
import {
  formatAuthenticationError,
  maskStoredKey,
  restorePersistedAuthMode,
  responseIndicatesExpiredAuthentication,
} from "./lib/auth-keys";
import { conversationHistoryScope } from "./lib/chat-history";
import {
  DASHBOARD_SECTION_STORAGE_KEY,
  isNniNavigationPage,
  restoreNniNavigationVisible,
} from "./lib/dashboard-home";
import { formatDuration, toLocalTime } from "./lib/display-format";
import { runCoalescedResponseRead, runInvalidatingWrite } from "./lib/resilient-read";
import { runtimeApiFetch } from "./lib/runtime-api-transport";
import { withSessionArtifactStreaming } from "./lib/artifact-session-stream";
import { formatUiError } from "./lib/ui-error";
import {
  buildRuntimeRequestHeaders,
  normalizeWebdCsrfToken,
  runtimeRequestCredentials,
  WEBD_CSRF_HEADER,
} from "./lib/webd-csrf";
import {
  appStorageKey,
  AUTH_KEY_HEADER,
  productCopy,
} from "./lib/product-identity";
import {
  formatDateTimeHuman as formatDateTimeHumanValue,
  formatUnixDateTime as formatUnixDateTimeValue,
} from "./lib/date-format";
import {
  MULTIMODAL_KEYS,
  buildMultimodalMetaView,
  buildModelCatalogEntryViews,
  type MultimodalKey,
} from "./lib/model-config";
import { NNI_APR_AUTO_REFRESH_SECONDS } from "./lib/nni-apr";
import {
  buildWorkspaceUpdateView,
  formatWorkspaceUpdateStatus,
  formatWorkspaceUpdateStep,
  formatWorkspaceUpdateTime,
} from "./lib/workspace-update";
import {
  NNI_HEARTBEAT_ERRORS_PAGE_SIZE,
  NNI_HEARTBEAT_RECORDS_PAGE_SIZE,
  NNI_REWARDS_PAGE_SIZE,
  useNniRuntime,
} from "./hooks/useNniRuntime";
import { useBancorRuntime } from "./hooks/useBancorRuntime";
import { useAssetTransferRuntime } from "./hooks/useAssetTransferRuntime";
import { useAssetTransferHistoryRuntime } from "./hooks/useAssetTransferHistoryRuntime";
import { useRequestOwner } from "./hooks/useRequestOwner";
import { useMemoryRuntime } from "./hooks/useMemoryRuntime";
import { useLogsRuntime } from "./hooks/useLogsRuntime";
import { useFactoryResetRuntime } from "./hooks/useFactoryResetRuntime";
import { useHookAdminRuntime } from "./hooks/useHookAdminRuntime";
import { useModelConfigRuntime } from "./hooks/useModelConfigRuntime";
import { useMcpRuntime } from "./hooks/useMcpRuntime";
import { useSkillsRuntime } from "./hooks/useSkillsRuntime";
import { useChannelConfigRuntime } from "./hooks/useChannelConfigRuntime";
import { useAuthKeysRuntime } from "./hooks/useAuthKeysRuntime";
import { useServiceActionsRuntime } from "./hooks/useServiceActionsRuntime";
import { useWhatsappWebRuntime } from "./hooks/useWhatsappWebRuntime";
import {
  defaultBrowserApiBaseUrl,
  preferredBrowserApiBaseUrl,
  preferredWebdBaseUrl,
} from "./lib/service-origins";
import { useWechatRuntime } from "./hooks/useWechatRuntime";
import { useChannelBindRuntime, useFeishuBindRuntime } from "./hooks/useFeishuBindRuntime";
import { useChatRuntime } from "./hooks/useChatRuntime";
import { useAgentConfigRuntime } from "./hooks/useAgentConfigRuntime";
import { useTaskRuntime } from "./hooks/useTaskRuntime";
import { StorageGovernancePanel } from "./components/StorageGovernancePanel";
import { ArtifactRetentionPanel } from "./components/ArtifactRetentionPanel";
import { OperationsReport } from "./components/OperationsReport";
import { DeliveryAttentionPanel } from "./components/DeliveryAttentionPanel";
import { TaskAttentionPanel } from "./components/TaskAttentionPanel";
import { DeviceOverviewPanel } from "./components/DeviceOverviewPanel";
import { RuntimeCheckpointPanel } from "./components/RuntimeCheckpointPanel";
import { useSystemRuntime } from "./hooks/useSystemRuntime";
import { useConsoleProjections } from "./hooks/useConsoleProjections";

import type {
  ApiResponse,
  HealthResponse,
  LocalInteractionContextResponse,
  AuthIdentityResponse,
  ConsolePage,
} from "./types/api";

const AiLearningPage = lazy(() =>
  import("./components/AiLearningPage").then((module) => ({
    default: module.AiLearningPage,
  })),
);
const AippPage = lazy(() => import("./components/AippPage").then((module) => ({ default: module.AippPage })));
const AssetsPage = lazy(() => import("./components/AssetsPage").then((module) => ({ default: module.AssetsPage })));
const AuthKeysPage = lazy(() => import("./components/AuthKeysPage").then((module) => ({ default: module.AuthKeysPage })));
const BancorPage = lazy(() => import("./components/BancorPage").then((module) => ({ default: module.BancorPage })));
const ChatPage = lazy(() => import("./components/ChatPage").then((module) => ({ default: module.ChatPage })));
const CommunicationSetupPage = lazy(() => import("./components/CommunicationSetupPage").then((module) => ({ default: module.CommunicationSetupPage })));
const DashboardPage = lazy(() => import("./components/DashboardPage").then((module) => ({ default: module.DashboardPage })));
const HookAdminSection = lazy(() => import("./components/HookAdminSection").then((module) => ({ default: module.HookAdminSection })));
const LogsPage = lazy(() => import("./components/LogsPage").then((module) => ({ default: module.LogsPage })));
const McpConfigSection = lazy(() => import("./components/McpConfigSection").then((module) => ({ default: module.McpConfigSection })));
const MemoryPage = lazy(() => import("./components/MemoryPage").then((module) => ({ default: module.MemoryPage })));
const ModelConfigPage = lazy(() => import("./components/ModelConfigPage").then((module) => ({ default: module.ModelConfigPage })));
const NniAprPage = lazy(() => import("./components/NniAprPage").then((module) => ({ default: module.NniAprPage })));
const NniPage = lazy(() => import("./components/NniPage").then((module) => ({ default: module.NniPage })));
const SkillsPage = lazy(() => import("./components/SkillsPage").then((module) => ({ default: module.SkillsPage })));
const SkillStorePage = lazy(() => import("./components/SkillStorePage").then((module) => ({ default: module.SkillStorePage })));
const TasksPage = lazy(() => import("./components/TasksPage").then((module) => ({ default: module.TasksPage })));

const CONSOLE_PAGES: ConsolePage[] = ["dashboard", "chat", "ai_learning", "nni", "nni_apr", "bancor", "assets", "services", "channels", "models", "skills", "aipps", "skill_store", "memory", "logs", "tasks"];
const ADMIN_ONLY_UI_PAGES = new Set<ConsolePage>(["nni", "nni_apr", "bancor", "assets"]);

const STORAGE_KEYS = {
  baseUrl: appStorageKey("monitor.baseUrl"),
  webdBaseUrl: appStorageKey("monitor.webdBaseUrl"),
  userKey: appStorageKey("monitor.userKey"),
  authMode: appStorageKey("monitor.authMode"),
  polling: appStorageKey("monitor.pollingSeconds"),
  queueWarn: appStorageKey("monitor.queueWarn"),
  ageWarn: appStorageKey("monitor.ageWarnSeconds"),
  lang: appStorageKey("monitor.lang"),
  currentPage: appStorageKey("monitor.currentPage"),
  nniNavigationVisible: appStorageKey("monitor.nniNavigationVisible"),
  themeMode: appStorageKey("monitor.themeMode"),
} as const;

/** 根据当前页面地址推断浏览器网关地址；获取不到主机名时使用本机 webd。 */
function getDefaultBrowserApiBaseUrl(): string {
  return defaultBrowserApiBaseUrl(
    typeof window === "undefined" ? undefined : window.location,
  );
}

function readNumber(key: string, fallback: number): number {
  const raw = window.localStorage.getItem(key);
  if (!raw) return fallback;
  const parsed = Number(raw);
  return Number.isFinite(parsed) ? parsed : fallback;
}

function readPersistedAuthMode(): "webd" | null {
  if (new URLSearchParams(window.location.search).get("signin") === "feishu") return "webd";
  return restorePersistedAuthMode(
    window.localStorage,
    STORAGE_KEYS.userKey,
    STORAGE_KEYS.authMode,
  );
}

export default function App() {
  const [lang, setLang] = useState<"zh" | "en">(() => {
    const saved = window.localStorage.getItem(STORAGE_KEYS.lang);
    return saved === "en" ? "en" : "zh";
  });
  useLayoutEffect(() => {
    document.documentElement.lang = lang === "zh" ? "zh-CN" : "en";
  }, [lang]);
  const [themeMode, setThemeMode] = useState<"light" | "dark">(() =>
    window.localStorage.getItem(STORAGE_KEYS.themeMode) === "light" ? "light" : "dark",
  );
  const [baseUrl, setBaseUrl] = useState(() => {
    const saved = window.localStorage.getItem(STORAGE_KEYS.baseUrl);
    return preferredBrowserApiBaseUrl(saved, window.location);
  });
  const apiBase = baseUrl || getDefaultBrowserApiBaseUrl();
  const [uiKey, setUiKey] = useState("");
  const [authMode, setAuthMode] = useState<"key" | "webd" | null>(readPersistedAuthMode);
  const [webdCsrfToken, setWebdCsrfToken] = useState("");
  const [loginTab, setLoginTab] = useState<"key" | "webd">("webd");
  const [webdBaseUrlDraft, setWebdBaseUrlDraft] = useState(() => {
    const saved = window.localStorage.getItem(STORAGE_KEYS.webdBaseUrl);
    return preferredWebdBaseUrl(saved, window.location);
  });
  const [webdUsername, setWebdUsername] = useState("");
  const [webdPassword, setWebdPassword] = useState("");
  const [uiKeyDraft, setUiKeyDraft] = useState("");
  const [uiAuthReady, setUiAuthReady] = useState(false);
  const [uiAuthLoading, setUiAuthLoading] = useState(false);
  const [uiAuthError, setUiAuthError] = useState<string | null>(null);
  const [authIdentity, setAuthIdentity] = useState<AuthIdentityResponse | null>(null);
  const [authMeLoading, setAuthMeLoading] = useState(false);
  const [authMeError, setAuthMeError] = useState<string | null>(null);
  const authFlowEpochRef = useRef(0);
  const webdRestoreAttemptRef = useRef<string | null>(null);
  const logoutPendingRef = useRef(false);
  const [pollingSeconds, setPollingSeconds] = useState(() => {
    return readNumber(STORAGE_KEYS.polling, 5);
  });
  const [queueWarn, setQueueWarn] = useState(() => {
    return readNumber(STORAGE_KEYS.queueWarn, 20);
  });
  const [ageWarnSeconds, setAgeWarnSeconds] = useState(() => {
    return readNumber(STORAGE_KEYS.ageWarn, 600);
  });
  const [loading, setLoading] = useState(false);
  const [health, setHealth] = useState<HealthResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  const [interactionUserId, setInteractionUserId] = useState<number | null>(null);
  const [interactionChatId, setInteractionChatId] = useState<number | null>(null);
  const [interactionRole, setInteractionRole] = useState<string>("-");
  const [localContextLoading, setLocalContextLoading] = useState(false);
  const [localContextError, setLocalContextError] = useState<string | null>(null);
  const [diagnosticsRefreshing, setDiagnosticsRefreshing] = useState(false);
  const [currentPage, setCurrentPage] = useState<ConsolePage>(() => {
    if (new URLSearchParams(window.location.search).get("page") === "tasks") return "tasks";
    const saved = window.localStorage.getItem(STORAGE_KEYS.currentPage);
    return saved && CONSOLE_PAGES.includes(saved as ConsolePage) ? (saved as ConsolePage) : "dashboard";
  });
  const [nniNavigationVisible, setNniNavigationVisible] = useState(
    () => restoreNniNavigationVisible(window.localStorage.getItem(STORAGE_KEYS.nniNavigationVisible)),
  );
  const logContainerRef = useRef<HTMLPreElement | null>(null);

  const t = useCallback(
    (zh: string, en: string) => productCopy(lang === "zh" ? zh : en),
    [lang],
  );
  const isAdminIdentity = authIdentity?.role?.toLowerCase() === "admin";
  const tSlash = (mixed: string) => {
    const [zh, en] = mixed.split(" / ");
    return lang === "zh" ? zh : en ?? zh;
  };
  const dateLocale = lang === "zh" ? "zh-CN" : "en-US";
  const formatDateTimeHuman = (raw: string | null | undefined) => {
    return formatDateTimeHumanValue(raw, dateLocale);
  };
  const formatUnixDateTime = (ts: number | null | undefined) => {
    return formatUnixDateTimeValue(ts, dateLocale);
  };

  const authHeaders = authMode !== "webd" && uiKey ? { [AUTH_KEY_HEADER]: uiKey } : {};
  const normalizeFetchError = (err: unknown, targetUrl: string) => {
    const fallback = t("未知错误", "Unknown error");
    if (!(err instanceof Error)) return fallback;
    const raw = err.message || fallback;
    // Fetch rejects transport failures with TypeError across browser locales.
    // Preserve explicit application errors without parsing their prose.
    if (!(err instanceof TypeError)) return raw;

    try {
      const pageProtocol = window.location.protocol;
      const apiProtocol = new URL(targetUrl, window.location.href).protocol;
      if (pageProtocol === "https:" && apiProtocol === "http:") {
        return t(
          `无法连接到服务：当前页面是 HTTPS，但服务地址是 HTTP（${targetUrl}）。请改成 HTTPS 服务地址，或改用 HTTP 打开前端。`,
          `Cannot reach backend: current page is HTTPS but API is HTTP (${targetUrl}). Use an HTTPS API URL or open the UI over HTTP.`,
        );
      }
    } catch {
      // ignore URL parse failures and use generic network guidance
    }

    return t(
      `无法连接到服务：${targetUrl}。请检查服务是否启动、Base URL 是否正确、以及浏览器是否拦截跨域请求。`,
      `Cannot reach backend: ${targetUrl}. Check backend is running, Base URL is correct, and whether browser/CORS policy blocks the request.`,
    );
  };

  const activeConversationHistoryScope = conversationHistoryScope(
    uiAuthReady,
    authMode,
    authIdentity?.user_id,
    authIdentity?.chat_id,
    apiBase,
  );
  const activeUiRequestScope = activeConversationHistoryScope ? JSON.stringify([activeConversationHistoryScope, authFlowEpochRef.current, authIdentity?.role]) : "";
  const isCurrentChannelSetup = useRequestOwner(activeUiRequestScope);
  const isCurrentApiRequest = useRequestOwner(apiBase, JSON.stringify([authMode, uiKey, authFlowEpochRef.current]));
  const sharedApiReads = useMemo(() => new Map<string, Promise<Response>>(), [isCurrentApiRequest, activeUiRequestScope]);
  const safeFetch = async (path: string, init?: RequestInit, withAuth = true) => {
    const requestAuthEpoch = authFlowEpochRef.current;
    const targetUrl = `${apiBase.replace(/\/$/, "")}${path}`;
    const credentials = runtimeRequestCredentials(withAuth, authMode, init?.credentials);
    try {
      const response = await runtimeApiFetch(targetUrl, {
        ...init,
        credentials,
        headers: buildRuntimeRequestHeaders({
          initialHeaders: init?.headers,
          directAuthHeaders: authHeaders,
          withAuth,
          authMode,
          method: init?.method,
          csrfToken: webdCsrfToken,
        }),
      });
      if (
        withAuth &&
        authMode &&
        (await responseIndicatesExpiredAuthentication(response)) &&
        requestAuthEpoch === authFlowEpochRef.current &&
        isCurrentApiRequest()
      ) {
        authFlowEpochRef.current += 1;
        window.localStorage.removeItem(STORAGE_KEYS.userKey);
        window.localStorage.removeItem(STORAGE_KEYS.authMode);
        setAuthMode(null);
        setWebdCsrfToken("");
        setUiKey("");
        setUiKeyDraft("");
        setUiAuthReady(false);
        setUiAuthLoading(false);
        setAuthIdentity(null);
        setInteractionUserId(null);
        setInteractionChatId(null);
        setInteractionRole("-");
        setUiAuthError(
          t("登录状态已失效，请重新登录。", "Your session has expired. Please sign in again."),
        );
      }
      return response;
    } catch (err) {
      throw new Error(normalizeFetchError(err, targetUrl));
    }
  };

  const apiFetch = withSessionArtifactStreaming((path: string, init?: RequestInit) => {
    const method = (init?.method || "GET").toUpperCase();
    if (path !== "/v1/skills/config" || (method !== "GET" && method !== "POST")) {
      return safeFetch(path, init, true);
    }

    const key = `${authFlowEpochRef.current}:${authMode || "none"}:${apiBase}:${path}`;
    if (method === "POST") return runInvalidatingWrite(sharedApiReads, key, () => safeFetch(path, init, true));
    return runCoalescedResponseRead(sharedApiReads, key, () =>
      safeFetch(path, init, true),
    );
  }, { authMode: uiAuthReady ? authMode : null, apiBase, pageUrl: window.location.href, isCurrent: isCurrentApiRequest });
  const publicApiFetch = (path: string, init?: RequestInit) => safeFetch(path, init, false);
  const {
    agentConfig,
    agentConfigLoading,
    agentConfigSaving,
    agentConfigError,
    agentConfigMessage,
    fetchAgentConfig,
    saveAgentPersona,
  } = useAgentConfigRuntime({ apiFetch, t, enabled: uiAuthReady });
  const availableAgents = useMemo(
    () => (agentConfig?.agents ?? []).map((agent) => ({ id: agent.id, name: agent.name })),
    [agentConfig?.agents],
  );
  const defaultAgentId = availableAgents.some((agent) => agent.id === "main")
    ? "main"
    : availableAgents[0]?.id ?? "main";
  const {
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
    nniRemoteNodeUrls,
    nniSelectedNodeUrl,
    nniActiveNodeUrl,
    nniBancorServiceNodeUrl,
    nniBancorServiceNodeSaving,
    nniBancorServiceNodeError,
    nniAssetServiceNodeUrl,
    nniAssetServiceNodeSaving,
    nniAssetServiceNodeError,
    nniRemoteNodeCount,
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
  } = useNniRuntime({ apiFetch, t, lang, requestScope: activeUiRequestScope });
  const assetRequestScope = activeUiRequestScope && !nniAssetServiceNodeSaving
    ? JSON.stringify([activeUiRequestScope, nniAssetServiceNodeUrl, nniAssetOwnerPubkey]) : "";
  const bancorRequestScope = activeUiRequestScope && !nniBancorServiceNodeSaving
    ? JSON.stringify([activeUiRequestScope, nniBancorServiceNodeUrl, nniAssetOwnerPubkey]) : "";
  const bancorRuntime = useBancorRuntime({
    apiFetch, t, requestScope: bancorRequestScope,
    cacheScope: JSON.stringify([apiBase, nniBancorServiceNodeUrl]),
  });
  const assetOverviewRuntime = useBancorRuntime({
    apiFetch, t, requestScope: assetRequestScope,
    cacheScope: JSON.stringify([apiBase, nniAssetServiceNodeUrl, "assets"]),
    overviewRoutePrefix: "/v1/nni/assets",
  });
  const assetTransferRuntime = useAssetTransferRuntime({
    apiFetch, t, requestScope: assetRequestScope,
    onCompleted: () => assetOverviewRuntime.refreshAccountAfterMutation(),
  });
  const assetTransferHistoryRuntime = useAssetTransferHistoryRuntime({
    apiFetch, t, requestScope: assetRequestScope,
  });
  const {
    memoryOverview,
    memorySettings,
    memoryPreferences,
    memoryFacts,
    memoryRecent,
    memoryLoading,
    memoryError,
    memoryMessage,
    memoryActionLoading,
    memoryImportProgress,
    memorySettingsSaving,
    memorySettingScope,
    memoryClearScope,
    memoryPage,
    memoryFilters,
    memoryRemoteDisclosure,
    memoryVectorStatus,
    memoryUndoRevisionId,
    setMemoryClearScope,
    fetchMemoryData,
    fetchMemoryPage,
    correctMemoryItem,
    sendMemoryFeedback,
    deleteMemoryItemWithRevision,
    undoMemoryMutation,
    exportMemory,
    importMemory,
    resumeMemoryImport,
    cancelMemoryImport,
    clearMemoryScope,
    updateMemorySetting,
    updateMemoryExternalPolicy,
    selectMemorySettingScope,
    controlMemoryVector,
  } = useMemoryRuntime({ apiFetch, t, requestScope: activeUiRequestScope });
  const {
    selectedLogFile,
    setSelectedLogFile,
    logFiles,
    logFilesTotal,
    logFilesHasPrevious,
    logFilesHasNext,
    logFilesLoading,
    logFilesError,
    logTailLines,
    setLogTailLines,
    logLoading,
    logError,
    logText,
    logLastUpdated,
    logFollowTail,
    setLogFollowTail,
    openNextLogFilesPage,
    openPreviousLogFilesPage,
    refreshLogs,
  } = useLogsRuntime({
    apiFetch,
    t,
    apiBase,
    currentPage,
    pollingSeconds,
    uiAuthReady,
    logContainerRef,
  });
  const {
    authKeysList,
    sortedAuthKeysList,
    authKeysLoading,
    authKeysError,
    authKeyCreateLoading,
    authKeyCreateError,
    authKeyActionLoading,
    authKeyActionError,
    authKeyCopyingTarget,
    authKeyCopiedTarget,
    newlyCreatedKey,
    webdLoginEditorKeyId,
    webdLoginUsernameDraft,
    webdLoginPasswordDraft,
    webdSessions,
    webdSessionsLoading,
    webdSessionsError,
    webdSessionRevoking,
    setWebdLoginUsernameDraft,
    setWebdLoginPasswordDraft,
    fetchAuthKeys,
    fetchWebdSessions,
    revokeWebdSession,
    createAuthKey,
    promptCreateCustomAuthKey,
    copyAuthKey,
    dismissNewlyCreatedKey,
    updateAuthKey,
    promptUpdateAuthKeyRole,
    openWebdLoginEditor,
    closeWebdLoginEditor,
    deleteAuthKey,
    saveWebdLoginEditor,
    clearAuthKeysList,
  } = useAuthKeysRuntime({ apiFetch, t });
  const {
    confirmWord: factoryResetConfirmWord,
    dialogOpen: factoryResetDialogOpen,
    countdown: factoryResetCountdown,
    confirmText: factoryResetConfirmText,
    setConfirmText: setFactoryResetConfirmText,
    loading: factoryResetLoading,
    error: factoryResetError,
    result: factoryResetResult,
    canConfirm: factoryResetCanConfirm,
    openDialog: openFactoryResetDialog,
    closeDialog: closeFactoryResetDialog,
    runFactoryReset,
  } = useFactoryResetRuntime({
    apiFetch,
    t,
    onResetComplete: (result) => {
      authFlowEpochRef.current += 1;
      window.localStorage.removeItem(STORAGE_KEYS.userKey);
      window.localStorage.removeItem(STORAGE_KEYS.authMode);
      setAuthMode(null);
      setUiKey("");
      setUiKeyDraft(result.admin_user_key);
      setUiAuthReady(false);
      setUiAuthLoading(false);
      setAuthIdentity(null);
      setAuthMeError(null);
      setInteractionUserId(null);
      setInteractionChatId(null);
      setInteractionRole("-");
      setLoginTab("webd");
      setWebdUsername(result.webd_username || "admin");
      setWebdPassword("");
      clearAuthKeysList();
    },
  });
  const {
    llmConfigLoading,
    llmConfigError,
    llmConfigData,
    llmDraftVendor,
    llmDraftModel,
    llmConfigSaving,
    llmConfigSaveMessage,
    llmDraftBaseUrl,
    llmDraftApiFormat,
    llmDraftApiKey,
    llmTestLoading,
    llmTestMessage,
    llmTestError,
    multimodalConfigData,
    multimodalConfigLoading,
    multimodalConfigError,
    multimodalDraft,
    multimodalConfigSaving,
    multimodalConfigSaveMessage,
    multimodalSkillEnabled,
    multimodalSkillSwitchSaving,
    multimodalSkillSwitchMessage,
    modelsAdvancedOpen,
    modelCatalogData,
    modelCatalogLoading,
    modelCatalogError,
    selectedLlmVendorInfo,
    hasUnsavedLlmChanges,
    llmConfigured,
    llmStepStatus,
    hasUnsavedMultimodalChanges,
    setLlmDraftModel,
    setLlmDraftBaseUrl,
    setLlmDraftApiFormat,
    setLlmDraftApiKey,
    setModelsAdvancedOpen,
    fetchLlmConfig,
    saveLlmConfig,
    testLlmConfig,
    fetchMultimodalConfig,
    fetchModelCatalog,
    saveMultimodalConfig,
    setMultimodalSkillEnabledNow,
    setMultimodalDraftKey,
    applyLlmVendorDraft,
    applyHostedRelayDraft,
    clearLlmConfigError,
  } = useModelConfigRuntime({
    apiFetch,
    t,
    requestScope: activeUiRequestScope,
    onBeforeSaveLlm: () => {},
  });
  const {
    mcpConfig,
    mcpDraft,
    mcpLifecycle,
    mcpTools,
    mcpLoading,
    mcpSaving,
    mcpTestingServerId,
    mcpError,
    mcpSaveMessage,
    mcpProbeResults,
    hasUnsavedMcpChanges,
    refreshMcp,
    saveMcpConfig,
    testMcpServer,
    setMcpEnabled,
    updateMcpServer,
    addMcpServer,
    removeMcpServer,
  } = useMcpRuntime({ apiFetch, t });
  const {
    hookStatus,
    hookStatusLoading,
    hookStatusError,
    refreshHookStatus,
  } = useHookAdminRuntime(apiFetch, t);
  const {
    skillImportSource,
    setSkillImportSource,
    skillImportLoading,
    skillImportError,
    skillImportMessage,
    skillImportPreview,
    setSkillImportPreview,
    localImportPickerOpen,
    setLocalImportPickerOpen,
    folderImportInputRef,
    fileImportInputRef,
    skillsConfigData,
    skillsConfigLoading,
    skillsConfigError,
    skillSwitchSaving,
    skillSwitchSaveMessage,
    hasUnsavedSkillSwitchChanges,
    managedSkills,
    filteredManagedSkills,
    filteredSkillsTool,
    filteredSkillsBase,
    filteredSkillsImage,
    filteredSkillsAudio,
    filteredSkillsMultimedia,
    filteredSkillsOther,
    normalizedSkillsSearchQuery,
    skillsSearchQuery,
    setSkillsSearchQuery,
    skillItemsByName,
    configuredEnabledSkills,
    skillSwitchDraft,
    recentImportedSkillName,
    externalSkillNamesSet,
    lockedSkillNamesSet,
    toolSkillNamesSet,
    baseSkillNamesSet,
    removableSkillNamesSet,
    skillStoreData,
    skillStoreLoading,
    skillStoreError,
    skillStoreMessage,
    skillStoreActionName,
    fetchSkills,
    fetchSkillsConfig,
    fetchSkillStore,
    fetchSkillStoreDependencies,
    saveSkillSwitches,
    importExternalSkill,
    approveImportedSkillPolicy,
    reviewSkillPolicies,
    skillPolicyReviews,
    uploadImportedSkillFiles,
    installSkillFromStore,
    removeSkillFromStore,
    cancelSkillStoreOperation,
    toggleSkillEnabled,
    clearSkillsConfigError,
  } = useSkillsRuntime({ apiFetch, t, requestScope: activeUiRequestScope });
  const {
    wechatConfigLoading,
    wechatConfigSaving,
    wechatConfigError,
    wechatConfigData,
    feishuConfigLoading,
    feishuConfigError,
    feishuConfigData,
    larkConfigLoading,
    larkConfigError,
    larkConfigData,
    telegramConfigLoading,
    telegramConfigError,
    telegramConfigData,
    telegramConfigSaving,
    telegramConfigSaveMessage,
    primaryTelegramBot,
    telegramBotTokenConfigured,
    hasUnsavedTelegramConfigChanges,
    fetchWechatConfig,
    setWechatEnabled,
    fetchFeishuConfig,
    fetchLarkConfig,
    fetchTelegramConfig,
    setTelegramPrimaryBotDraftField,
    saveTelegramConfig,
  } = useChannelConfigRuntime({ apiFetch, t, requestScope: activeUiRequestScope, isAdminIdentity });
  const [dashboardTaskReportScope, setDashboardTaskReportScope] = useState<string | null>(null);
  useEffect(() => {
    if (currentPage !== "tasks") setDashboardTaskReportScope(null);
  }, [currentPage]);
  const consumeDashboardTaskReport = useCallback(() => setDashboardTaskReportScope(null), []);
  const activeUserKey = authMode === "key" && uiKey.trim() ? uiKey.trim() : "";
  const activeIdentityIds =
    activeUserKey || interactionUserId == null || interactionChatId == null
      ? {}
      : { user_id: interactionUserId, chat_id: interactionChatId };
  const {
    taskId,
    setTaskId,
    taskLoading,
    taskResult,
    taskError,
    taskLlmDebug,
    taskLlmDebugLoading,
    taskLlmDebugError,
    trackingTaskId,
    activeTasks,
    activeTasksLoading,
    activeTasksError,
    activeTasksLastUpdated,
    activeTasksTotal,
    activeTasksOffset,
    activeTasksLimit,
    taskHistory,
    taskHistoryLoading,
    taskHistoryLoaded,
    taskHistoryError,
    taskHistoryTotal,
    taskHistoryOffset,
    taskHistoryLimit,
    resumeDrafts,
    resumeSubmittingTaskId,
    resumeTaskMessage,
    resumeTaskError,
    cancelingTaskId,
    cancelTaskMessage,
    cancelTaskError,
    taskControlSubmittingId,
    taskControlMessage,
    taskControlError,
    approvalScopeGrants,
    approvalScopeGrantsLoading,
    approvalScopeGrantsError,
    approvalScopeGrantRevokingId,
    interactionKind,
    setInteractionKind,
    interactionChannel,
    setInteractionChannel,
    interactionExternalUserId,
    setInteractionExternalUserId,
    interactionExternalChatId,
    setInteractionExternalChatId,
    interactionAdapter,
    setInteractionAdapter,
    interactionAskText,
    setInteractionAskText,
    interactionIndependentWorkspace,
    setInteractionIndependentWorkspace,
    interactionSkillName,
    setInteractionSkillName,
    interactionSkillArgs,
    setInteractionSkillArgs,
    interactionLoading,
    interactionError,
    interactionSubmittedTaskId,
    fetchTaskById,
    fetchActiveTasks,
    fetchTaskHistory,
    queryTask,
    queryTaskLlmDebug,
    viewTask,
    setResumeDraftValue,
    submitResumeForTask,
    decideTaskApprovalById,
    reconcileTaskDelivery,
    fetchApprovalScopeGrants,
    revokeApprovalScopeGrant,
    cancelActiveTask,
    controlTaskById,
    controlSubagentById,
    controlTaskGoalById,
    submitInteractionTask,
    markTaskSubmitted,
    recordTaskResult,
  } = useTaskRuntime({
    apiFetch,
    t,
    apiBase,
    uiAuthReady,
    currentPage,
    interactionUserId,
    interactionChatId,
    activeUserKey,
    activeIdentityIds,
  });
  const openDashboardTask = (id: string) => {
    setDashboardTaskReportScope(activeUiRequestScope);
    setCurrentPage("tasks");
    void viewTask(id);
  };
  const taskLinkHandled = useRef(false);
  useEffect(() => {
    if (!uiAuthReady || !activeUiRequestScope || taskLinkHandled.current) return;
    const query = new URLSearchParams(window.location.search);
    const id = query.get("task") ?? "";
    if (query.get("page") !== "tasks" || !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id)) return;
    taskLinkHandled.current = true;
    setDashboardTaskReportScope(activeUiRequestScope);
    setCurrentPage("tasks");
    void viewTask(id);
  }, [uiAuthReady, activeUiRequestScope, viewTask]);
  const {
    chatMessages,
    chatThreads,
    activeChatThreadId,
    isolatedChat,
    setIsolatedChat,
    readOnlyChat,
    setReadOnlyChat,
    chatInput,
    chatAttachments,
    chatTeachingMode,
    chatTeachingTaskResult,
    chatTaskResults,
    chatTeachingLlmDebug,
    chatTeachingLlmDebugLoading,
    chatTeachingLlmDebugError,
    chatTeachingRuns,
    activeChatTeachingRunId,
    activeChatAgentId,
    activeChatCanChangeAgent,
    chatSending,
    chatCanStop,
    chatStopping,
    chatDeliveryMode,
    setChatDeliveryMode,
    failedDeferredInputs, retryDeferredInput, discardDeferredDraft,
    chatDeferredInputs,
    chatDeferredActionInputId,
    activateDeferredChatInput,
    withdrawDeferredChatInput,
    chatCompacting,
    chatWorking,
    chatActivity,
    chatRecording,
    chatVoiceRecordingSupported,
    chatVoiceRecordingAvailability,
    chatAudioInputDevices,
    chatAudioInputDeviceId,
    chatError,
    chatHistoryHasMore,
    chatHistoryLoading,
    chatBodyLoadingMessageId,
    chatAttachmentInputRef,
    setChatTeachingMode,
    selectChatTeachingRun,
    createNewChatThread,
    selectChatThread,
    setActiveChatAgentId,
    renameChatThread,
    deleteChatThread,
    loadEarlierConversationHistory,
    loadNextChatMessageBody,
    clearChatMessages,
    setChatInput,
    handleChatInputKeyDown,
    handleChatAttachmentSelection,
    removeChatAttachment,
    startChatVoiceRecording,
    stopChatVoiceRecording,
    cancelChatVoiceRecording,
    setChatAudioInputDeviceId,
    sendChatMessage,
    stopActiveChatTask,
    compactChatContext,
    queryChatTeachingLlmDebug,
  } = useChatRuntime({
    apiFetch,
    t,
    lang,
    interactionAdapter,
    interactionChannel,
    activeUserKey,
    activeIdentityIds,
    conversationHistoryScope: activeConversationHistoryScope,
    requestEpoch: authFlowEpochRef.current,
    interactionExternalUserId,
    interactionExternalChatId,
    availableAgents,
    defaultAgentId,
    fetchTaskById,
    onTaskSubmitted: markTaskSubmitted,
    onTaskResult: recordTaskResult,
  });

  const applyIdentity = (identity: AuthIdentityResponse) => {
    setAuthIdentity(identity);
    setInteractionUserId(identity.user_id);
    setInteractionChatId(identity.chat_id);
    setInteractionRole(identity.role);
  };

  const fetchAuthMe = async (silent = false) => {
    const authEpoch = authFlowEpochRef.current;
    const isCurrent = () => authEpoch === authFlowEpochRef.current && isCurrentApiRequest();
    if (!silent) {
      setAuthMeLoading(true);
      setAuthMeError(null);
    }
    try {
      const res = await apiFetch(`/v1/auth/me`);
      const body = (await res.json()) as ApiResponse<AuthIdentityResponse>;
      if (!isCurrent()) return null;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(formatAuthenticationError(body.error, res.status, t));
      }
      applyIdentity(body.data);
      if (!silent) {
        setAuthMeError(null);
      }
      return body.data;
    } catch (err) {
      if (!isCurrent()) return null;
      const message = formatUiError(err, t, "无法读取当前登录信息。", "Could not load the current sign-in information.");
      if (!silent) {
        setAuthMeError(message);
      }
      return null;
    } finally {
      if (!silent && isCurrent()) {
        setAuthMeLoading(false);
      }
    }
  };

  const verifyUiKey = async (candidate: string) => {
    if (uiAuthLoading || logoutPendingRef.current) return false;
    const normalized = candidate.trim();
    if (!normalized) {
      setUiAuthReady(false);
      setUiAuthError(t("请输入 key", "Please enter a key"));
      return false;
    }
    const authEpoch = ++authFlowEpochRef.current;
    setUiAuthLoading(true);
    setUiAuthError(null);
    try {
      const res = await publicApiFetch(`/v1/auth/ui-key/verify`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ user_key: normalized }),
      });
      const body = (await res.json()) as ApiResponse<AuthIdentityResponse>;
      if (authEpoch !== authFlowEpochRef.current) return false;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(formatAuthenticationError(body.error, res.status, t));
      }
      setUiKey(normalized);
      setUiKeyDraft("");
      setUiAuthReady(true);
      setAuthMeError(null);
      applyIdentity(body.data);
      setAuthMode("key");
      window.localStorage.removeItem(STORAGE_KEYS.userKey);
      window.localStorage.removeItem(STORAGE_KEYS.authMode);
      return true;
    } catch (err) {
      if (authEpoch !== authFlowEpochRef.current) return false;
      setUiAuthReady(false);
      setUiKey("");
      setAuthIdentity(null);
      setInteractionUserId(null);
      setInteractionChatId(null);
      setInteractionRole("-");
      const message = formatUiError(err, t, "登录未完成，请重试。", "Sign-in did not complete. Try again.");
      setUiAuthError(message);
      window.localStorage.removeItem(STORAGE_KEYS.userKey);
      setAuthMode(null);
      window.localStorage.removeItem(STORAGE_KEYS.authMode);
      return false;
    } finally {
      if (authEpoch !== authFlowEpochRef.current) return;
      setUiAuthLoading(false);
    }
  };

  const logout = async () => {
    if (logoutPendingRef.current) return;
    logoutPendingRef.current = true;
    const authEpoch = ++authFlowEpochRef.current;
    try {
      if (authMode === "webd") {
        const webdBase = apiBase.replace(/\/$/, "");
        await runtimeApiFetch(`${webdBase}/webd/logout`, {
          method: "POST",
          credentials: "include",
          headers: webdCsrfToken ? { [WEBD_CSRF_HEADER]: webdCsrfToken } : undefined,
        });
      }
    } catch {
      // Clear local sign-in state even if the gateway is unavailable.
    } finally {
      logoutPendingRef.current = false;
    }
    if (authEpoch !== authFlowEpochRef.current) return;
    window.localStorage.removeItem(STORAGE_KEYS.userKey);
    window.localStorage.removeItem(STORAGE_KEYS.authMode);
    setAuthMode(null);
    setWebdCsrfToken("");
    setUiKey("");
    setUiKeyDraft("");
    setUiAuthReady(false);
    setUiAuthLoading(false);
    setUiAuthError(null);
    setAuthIdentity(null);
    setAuthMeError(null);
    setInteractionUserId(null);
    setInteractionChatId(null);
    setInteractionRole("-");
  };

  const loginWebd = async () => {
    if (uiAuthLoading || logoutPendingRef.current) return;
    const u = webdUsername.trim();
    if (!u || !webdPassword) {
      setUiAuthError(t("请输入用户名和密码", "Please enter username and password"));
      return;
    }
    const authEpoch = ++authFlowEpochRef.current;
    setUiAuthLoading(true);
    setUiAuthError(null);
    const webdBase = (webdBaseUrlDraft.trim() || window.location.origin).replace(/\/$/, "");
    const loginUrl = `${webdBase}/webd/login`;
    let failingUrl = loginUrl;
    try {
      const res = await runtimeApiFetch(loginUrl, {
        method: "POST",
        credentials: "include",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username: u, password: webdPassword }),
      });
      if (authEpoch !== authFlowEpochRef.current) return;
      const body = (await res.json()) as {
        ok?: boolean;
        error?: string;
        error_code?: string;
        data?: {
          retry_after_seconds?: number;
          csrf_token?: string;
          nni_navigation_visible?: boolean;
        };
      };
      if (authEpoch !== authFlowEpochRef.current) return;
      if (!res.ok || !body.ok) {
        if (body.error_code === "invalid_credentials") {
          throw new Error(t("用户名或密码不正确", "Invalid username or password"));
        }
        if (body.error_code === "login_temporarily_locked") {
          const minutes = Math.max(1, Math.ceil((body.data?.retry_after_seconds ?? 900) / 60));
          throw new Error(
            t(
              `登录尝试次数过多，请在 ${minutes} 分钟后重试`,
              `Too many sign-in attempts. Try again in ${minutes} minutes.`,
            ),
          );
        }
        throw new Error(
          formatAuthenticationError(body.error_code ?? body.error, res.status, t),
        );
      }
      const csrfToken = normalizeWebdCsrfToken(body.data?.csrf_token);
      if (!csrfToken) {
        throw new Error("webd_csrf_token_missing");
      }
      setBaseUrl(webdBase);
      window.localStorage.setItem(STORAGE_KEYS.baseUrl, webdBase);
      window.localStorage.removeItem(STORAGE_KEYS.userKey);
      setUiKey("");
      setUiKeyDraft("");
      setWebdPassword("");
      setAuthMode("webd");
      setWebdCsrfToken(csrfToken);
      if (typeof body.data?.nni_navigation_visible === "boolean") {
        setNniNavigationVisible(body.data.nni_navigation_visible);
      }
      window.localStorage.setItem(STORAGE_KEYS.authMode, "webd");
      setUiAuthReady(true);
      setAuthMeError(null);
      webdRestoreAttemptRef.current = JSON.stringify([webdBase, authEpoch]);
      const meUrl = `${webdBase}/v1/auth/me`;
      failingUrl = meUrl;
      const meRes = await runtimeApiFetch(meUrl, { credentials: "include" });
      const identityExpired = await responseIndicatesExpiredAuthentication(meRes);
      if (authEpoch !== authFlowEpochRef.current) return;
      const meBody = (await meRes.json()) as ApiResponse<AuthIdentityResponse>;
      if (authEpoch !== authFlowEpochRef.current) return;
      if (!meRes.ok || !meBody.ok || !meBody.data) {
        if (identityExpired) {
          setAuthMode(null);
          window.localStorage.removeItem(STORAGE_KEYS.authMode);
        }
        throw new Error(formatAuthenticationError(meBody.error, meRes.ok ? 502 : meRes.status, t));
      }
      applyIdentity(meBody.data);
    } catch (err) {
      if (authEpoch !== authFlowEpochRef.current) return;
      setUiAuthReady(false);
      setWebdCsrfToken("");
      setAuthIdentity(null);
      setInteractionUserId(null);
      setInteractionChatId(null);
      setInteractionRole("-");
      const message =
        err instanceof Error ? normalizeFetchError(err, failingUrl) : t("未知错误", "Unknown error");
      setUiAuthError(message);
    } finally {
      if (authEpoch !== authFlowEpochRef.current) return;
      setUiAuthLoading(false);
    }
  };

  const invalidatePendingSignIn = () => {
    authFlowEpochRef.current += 1;
    window.localStorage.removeItem(STORAGE_KEYS.authMode);
    window.localStorage.removeItem(STORAGE_KEYS.userKey);
    setUiAuthLoading(false);
    setUiAuthReady(false);
    setUiAuthError(null);
    setAuthMode(null);
    setWebdCsrfToken("");
    setUiKey("");
  };

  const updateNniNavigationVisible = async (visible: boolean) => {
    if (authMode !== "webd") {
      setNniNavigationVisible(visible);
      return;
    }
    const res = await safeFetch("/webd/preferences", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ nni_navigation_visible: visible }),
    });
    const body = (await res.json()) as ApiResponse<{ nni_navigation_visible: boolean }>;
    if (!res.ok || !body.ok || typeof body.data?.nni_navigation_visible !== "boolean") {
      throw new Error(
        t(
          "NNI 导航设置未能保存，请稍后重试。",
          "The NNI navigation setting could not be saved. Try again shortly.",
        ),
      );
    }
    setNniNavigationVisible(body.data.nni_navigation_visible);
  };

  const fetchHealth = async (options?: { silent?: boolean }) => {
    if (!options?.silent) {
      setLoading(true);
      setError(null);
    }
    try {
      const res = await apiFetch(`/v1/health`);
      const body = (await res.json()) as ApiResponse<HealthResponse>;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `health_http_${res.status}`);
      }
      setHealth(body.data);
    } catch (err) {
      if (!options?.silent) {
        const message = formatUiError(err, t, "无法读取系统状态。", "Could not load system status.");
        setError(message);
      }
    } finally {
      if (!options?.silent) {
        setLoading(false);
      }
    }
  };
  const {
    systemRestarting,
    systemRestartMessage,
    hostSystemSummary,
    hostSystemLoading,
    hostSystemErrorCode,
    hostDependencies,
    hostDependenciesLoading,
    hostDependenciesErrorCode,
    dependencyInstallingId,
    systemDiagnosticsExporting,
    systemDiagnosticsExportError,
    piAppStatus,
    piAppRestarting,
    piAppRestartMessage,
    workspaceUpdateStatus,
    workspaceUpdateLoading,
    workspaceUpdateCanceling,
    workspaceUpdateMessage,
    nginxStatus,
    nginxStatusLoading,
    nginxStatusError,
    fetchNginxStatus,
    webdExposureStatus,
    webdExposureLoading,
    webdExposureUpdating,
    webdExposureError,
    webdExposureMessage,
    fetchWebdExposureStatus,
    setWebdExternalAccess,
    fetchWorkspaceUpdateStatus,
    startWorkspaceUpdate,
    cancelWorkspaceUpdate,
    restartSystem,
    restartPiApp,
    fetchHostSystemSummary,
    fetchHostDependencies,
    installHostDependency,
    exportSystemDiagnostics,
  } = useSystemRuntime({
    apiFetch,
    t,
    apiBase,
    uiAuthReady,
    isAdminIdentity,
    requestEpoch: authFlowEpochRef.current,
    currentPage,
    fetchHealth,
    setHealth,
    setError,
    clearLlmConfigError,
    clearSkillsConfigError,
    fetchLlmConfig,
    fetchMultimodalConfig,
    fetchSkillsConfig,
    fetchSkills,
  });

  const {
    serviceActionLoading,
    serviceActionMessage,
    setServiceActionMessage,
    controlService,
  } = useServiceActionsRuntime({
    apiFetch,
    t,
    requestScope: activeUiRequestScope,
    isAdminIdentity,
    onHealthRefresh: async () => {
      await fetchHealth();
    },
    onConfigRefresh: async () => {
      await Promise.all([
        fetchWechatConfig(),
        fetchFeishuConfig(),
        fetchLarkConfig(),
        fetchTelegramConfig(),
      ]);
    },
  });
  const {
    waLoginDialogOpen,
    setWaLoginDialogOpen,
    waLoginLoading,
    waLoginError,
    waLoginStatus,
    waWebBridgeReachable,
    waLogoutLoading,
    fetchWhatsappWebLoginStatus,
    logoutWhatsappWeb,
  } = useWhatsappWebRuntime({
    apiFetch,
    t,
    apiBase,
    requestScope: activeUiRequestScope,
    uiAuthReady,
    whatsappWebHealthy: health?.whatsapp_web_healthy === true,
    statusPollingEnabled: currentPage === "dashboard" || currentPage === "services",
    setServiceActionMessage,
  });
  const {
    wechatLoginLoading,
    wechatLoginError,
    wechatLoginStatus,
    wechatQrStarting,
    wechatQrPreviewRequested,
    fetchWechatLoginStatus,
    startWechatQrLogin,
  } = useWechatRuntime({
    apiFetch,
    t,
    apiBase,
    requestScope: activeUiRequestScope,
    uiAuthReady,
    enabled: wechatConfigData?.enabled === true,
    serviceHealthy: health?.wechatd_healthy === true,
    statusPollingEnabled: currentPage === "dashboard" || currentPage === "services",
  });

  const enableAndStartWechat = async () => {
    if (!isAdminIdentity || !isCurrentChannelSetup()) return;
    const enabled = await setWechatEnabled(true);
    if (!enabled || !isCurrentChannelSetup()) return;
    const started = await controlService("wechatd", "start");
    if (!isCurrentChannelSetup()) return;
    await fetchWechatConfig();
    if (started && isCurrentChannelSetup()) {
      await startWechatQrLogin(true);
    }
  };
  const {
    feishuBindLoading,
    feishuBindError,
    feishuBindSession,
    feishuBindQrDataUrl,
    feishuResetLoading,
    beginFeishuBind,
    resetFeishuSetup,
  } = useFeishuBindRuntime({
    apiFetch,
    t,
    uiAuthReady,
    requestScope: activeUiRequestScope,
    isAdminIdentity,
    onConfigRefresh: async () => {
      await fetchFeishuConfig();
    },
    onHealthRefresh: async () => {
      await fetchHealth();
    },
  });
  const {
    bindLoading: larkBindLoading,
    bindError: larkBindError,
    bindSession: larkBindSession,
    bindQrDataUrl: larkBindQrDataUrl,
    resetLoading: larkResetLoading,
    beginBind: beginLarkBind,
    resetSetup: resetLarkSetup,
  } = useChannelBindRuntime({
    apiFetch,
    t,
    uiAuthReady,
    requestScope: activeUiRequestScope,
    isAdminIdentity,
    platform: "lark",
    onConfigRefresh: async () => {
      await fetchLarkConfig();
    },
    onHealthRefresh: async () => {
      await fetchHealth();
    },
  });
  const {
    isOnline,
    queuePressureHigh,
    runningTooOld,
    wechatStatusLoading,
    telegramStatusLoading,
    feishuStatusLoading,
    larkStatusLoading,
    wechatStepStatus,
    telegramStepStatus,
    dashboardCommunicationRows,
    feishuBindStatusCopy,
    feishuCurrentKeyBound,
    feishuSetupGuidance,
    feishuStepStatus,
    canControlFeishuService,
    larkBindStatusCopy,
    larkCurrentKeyBound,
    larkSetupGuidance,
    larkStepStatus,
    canControlLarkService,
    wechatStatusSummary,
    telegramStatusSummary,
    feishuStatusSummary,
    larkStatusSummary,
    navItems,
    onboardingSteps,
    dashboardOverviewItems,
  } = useConsoleProjections({
    lang,
    t,
    health,
    error,
    queueWarn,
    ageWarnSeconds,
    llmStepStatus,
    chatMessages,
    wechatConfigLoading,
    wechatConfigData,
    wechatConfigError,
    wechatLoginStatus,
    telegramConfigLoading,
    telegramConfigData,
    telegramConfigError,
    telegramBotTokenConfigured,
    hasUnsavedTelegramConfigChanges,
    feishuConfigLoading,
    feishuConfigData,
    feishuConfigError,
    feishuBindSession,
    larkConfigLoading,
    larkConfigData,
    larkConfigError,
    larkBindSession,
  });
  const visibleNavItems = useMemo(
    () => navItems.filter((item) => {
      if (!isAdminIdentity && ADMIN_ONLY_UI_PAGES.has(item.id)) return false;
      return nniNavigationVisible || !isNniNavigationPage(item.id);
    }),
    [isAdminIdentity, navItems, nniNavigationVisible],
  );

  useEffect(() => {
    if (uiAuthReady && !isAdminIdentity && ADMIN_ONLY_UI_PAGES.has(currentPage)) {
      setCurrentPage("dashboard");
    }
  }, [currentPage, isAdminIdentity, uiAuthReady]);

  const fetchLocalInteractionContext = async () => {
    setLocalContextLoading(true);
    setLocalContextError(null);
    try {
      const res = await apiFetch(`/v1/local/interaction-context`);
      const body = (await res.json()) as ApiResponse<LocalInteractionContextResponse>;
      if (!res.ok || !body.ok || !body.data) {
        throw new Error(body.error || `interaction_context_http_${res.status}`);
      }
      setInteractionUserId(body.data.user_id);
      setInteractionChatId(body.data.chat_id);
      setInteractionRole(body.data.role);
    } catch (err) {
      const message = formatUiError(err, t, "无法读取本机交互信息。", "Could not load local interaction information.");
      setLocalContextError(message);
    } finally {
      setLocalContextLoading(false);
    }
  };

  const refreshDiagnostics = async () => {
    setDiagnosticsRefreshing(true);
    try {
      await Promise.all([
        fetchHealth(),
        fetchLocalInteractionContext(),
        fetchAuthMe(),
        fetchWhatsappWebLoginStatus(true),
      ]);
    } finally {
      setDiagnosticsRefreshing(false);
    }
  };

  const renderMultimodalModelMeta = (key: MultimodalKey) => {
    const metaView = buildMultimodalMetaView(multimodalConfigData?.[key], lang);
    if (!metaView) return null;
    return (
      <div className="flex flex-wrap items-center gap-1.5 pl-[7.5rem] text-[11px] text-white/55 max-sm:pl-0">
        {metaView.capabilityBadges.map((capability) => (
          <span key={`capability-${key}-${capability}`} className="rounded-md border border-sky-400/25 bg-sky-500/10 px-2 py-1 text-sky-100/85">
            {capability}
          </span>
        ))}
        {metaView.visibleModels.length > 0 ? (
          <span className="rounded-md border border-white/10 bg-white/5 px-2 py-1 text-white/70">
            {t("可选模型", "Models")}: {metaView.visibleModels.join(", ")}
            {metaView.hiddenModelCount > 0 ? ` +${metaView.hiddenModelCount}` : ""}
          </span>
        ) : null}
        {metaView.metaBadges.map((badge) => (
          <span key={`meta-${key}-${badge}`} className="rounded-md border border-white/10 bg-white/5 px-2 py-1 text-white/65">
            {badge}
          </span>
        ))}
      </div>
    );
  };

  useEffect(() => {
    if (authMode === "webd") {
      if (uiAuthLoading) return;
      if (uiAuthReady && authIdentity) return;
      const authEpoch = authFlowEpochRef.current;
      const restoreAttempt = JSON.stringify([apiBase, authEpoch]);
      if (webdRestoreAttemptRef.current === restoreAttempt) return;
      webdRestoreAttemptRef.current = restoreAttempt;
      void (async () => {
        setUiAuthLoading(true);
        setUiAuthError(null);
        let expired = false;
        let failingUrl = `${apiBase.replace(/\/$/, "")}/webd/session`;
        try {
          const sessionRes = await runtimeApiFetch(failingUrl, { credentials: "include" });
          const sessionExpired = await responseIndicatesExpiredAuthentication(sessionRes);
          const sessionBody = (await sessionRes.json()) as {
            ok?: boolean;
            error?: string;
            data?: {
              logged_in?: boolean;
              csrf_token?: string | null;
              nni_navigation_visible?: boolean | null;
            };
          };
          if (authEpoch !== authFlowEpochRef.current) return;
          const csrfToken = normalizeWebdCsrfToken(sessionBody.data?.csrf_token);
          if (!sessionRes.ok || !sessionBody.ok || !sessionBody.data?.logged_in || !csrfToken) {
            if (sessionExpired || (sessionRes.ok && sessionBody.ok && sessionBody.data?.logged_in === false)) {
              expired = true;
              throw new Error(t("Web 会话已失效，请重新登录", "Web session expired; please sign in again."));
            }
            throw new Error(formatAuthenticationError(sessionBody.error, sessionRes.ok ? 502 : sessionRes.status, t));
          }
          setWebdCsrfToken(csrfToken);
          if (typeof sessionBody.data?.nni_navigation_visible === "boolean") {
            setNniNavigationVisible(sessionBody.data.nni_navigation_visible);
          }
          const targetUrl = `${apiBase.replace(/\/$/, "")}/v1/auth/me`;
          failingUrl = targetUrl;
          const res = await runtimeApiFetch(targetUrl, { credentials: "include" });
          const identityExpired = await responseIndicatesExpiredAuthentication(res);
          if (authEpoch !== authFlowEpochRef.current) return;
          const body = (await res.json()) as ApiResponse<AuthIdentityResponse>;
          if (authEpoch !== authFlowEpochRef.current) return;
          if (!res.ok || !body.ok || !body.data) {
            expired = identityExpired;
            throw new Error(
              identityExpired
                ? t("Web 会话已失效，请重新登录", "Web session expired; please sign in again.")
                : formatAuthenticationError(body.error, res.ok ? 502 : res.status, t),
            );
          }
          applyIdentity(body.data);
          setUiAuthReady(true);
          setAuthMeError(null);
        } catch (err) {
          if (authEpoch !== authFlowEpochRef.current) return;
          setUiAuthReady(false);
          setAuthIdentity(null);
          setInteractionUserId(null);
          setInteractionChatId(null);
          setInteractionRole("-");
          if (expired) {
            setAuthMode(null);
            window.localStorage.removeItem(STORAGE_KEYS.authMode);
          }
          setWebdCsrfToken("");
          // Keep the cookie-session preference after transport or server failures.
          // Stop this attempt; a refresh can restore it without another password login.
          const message =
            err instanceof Error ? normalizeFetchError(err, failingUrl) : t("未知错误", "Unknown error");
          setUiAuthError(message);
        } finally {
          if (authEpoch !== authFlowEpochRef.current) return;
          setUiAuthLoading(false);
        }
      })();
      return;
    }
    if (authMode !== "key") {
      setUiAuthReady(false);
      setAuthIdentity(null);
      setInteractionUserId(null);
      setInteractionChatId(null);
      setInteractionRole("-");
      return;
    }
    if (uiAuthLoading) return;
    if (uiAuthReady && authIdentity) return;
    if (!uiKey) {
      setUiAuthReady(false);
      setAuthIdentity(null);
      setInteractionUserId(null);
      setInteractionChatId(null);
      setInteractionRole("-");
      return;
    }
    void verifyUiKey(uiKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [apiBase, authMode, uiKey, uiAuthLoading, uiAuthReady, authIdentity]);

  useEffect(() => {
    if (!uiAuthReady) return;
    void fetchHealth();
    void fetchMultimodalConfig();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [uiAuthReady]);

  useEffect(() => {
    if (!uiAuthReady || pollingSeconds <= 0) return;
    const refreshWhenVisible = () => {
      if (document.visibilityState === "visible") void fetchHealth({ silent: true });
    };
    const timer = window.setInterval(() => {
      refreshWhenVisible();
    }, pollingSeconds * 1000);
    document.addEventListener("visibilitychange", refreshWhenVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refreshWhenVisible);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [apiBase, pollingSeconds, uiAuthReady]);

  useEffect(() => {
    if (!uiAuthReady || authMode !== "webd") return;
    const authEpoch = authFlowEpochRef.current;
    let stopped = false;
    const verifyWebdSession = async () => {
      try {
        const response = await runtimeApiFetch(`${apiBase.replace(/\/$/, "")}/webd/session`, {
          credentials: "include",
        });
        const body = (await response.json()) as {
          ok?: boolean;
          data?: { logged_in?: boolean; end_reason?: string | null };
        };
        if (
          stopped
          || authEpoch !== authFlowEpochRef.current
          || !response.ok
          || !body.ok
          || body.data?.logged_in !== false
        ) {
          return;
        }
        authFlowEpochRef.current += 1;
        window.localStorage.removeItem(STORAGE_KEYS.authMode);
        setAuthMode(null);
        setWebdCsrfToken("");
        setUiAuthReady(false);
        setUiAuthLoading(false);
        setAuthIdentity(null);
        setInteractionUserId(null);
        setInteractionChatId(null);
        setInteractionRole("-");
        setUiAuthError(
          body.data?.end_reason === "signed_in_elsewhere"
            ? t(
              "同一用户名已在其他位置登录，当前会话已退出。",
              "The same username signed in elsewhere, so this session was ended.",
            )
            : t("Web 会话已失效，请重新登录。", "Web session expired; please sign in again."),
        );
      } catch {
        // A temporary network failure must not sign the user out.
      }
    };
    const verifyWhenVisible = () => {
      if (document.visibilityState === "visible") void verifyWebdSession();
    };
    const timer = window.setInterval(verifyWhenVisible, 5_000);
    document.addEventListener("visibilitychange", verifyWhenVisible);
    return () => {
      stopped = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", verifyWhenVisible);
    };
  }, [apiBase, authMode, uiAuthReady, t]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.baseUrl, baseUrl);
  }, [baseUrl]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.webdBaseUrl, webdBaseUrlDraft);
  }, [webdBaseUrlDraft]);

  useEffect(() => {
    window.localStorage.removeItem(STORAGE_KEYS.userKey);
  }, [uiKey]);

  useEffect(() => {
    if (authMode === "webd") {
      window.localStorage.setItem(STORAGE_KEYS.authMode, authMode);
    } else {
      window.localStorage.removeItem(STORAGE_KEYS.authMode);
      setWebdCsrfToken("");
    }
  }, [authMode]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.polling, String(pollingSeconds));
  }, [pollingSeconds]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.queueWarn, String(queueWarn));
  }, [queueWarn]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.ageWarn, String(ageWarnSeconds));
  }, [ageWarnSeconds]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.lang, lang);
  }, [lang]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.themeMode, themeMode);
    document.documentElement.dataset.theme = themeMode;
  }, [themeMode]);

  useEffect(() => {
    window.localStorage.setItem(STORAGE_KEYS.currentPage, currentPage);
  }, [currentPage]);

  useEffect(() => {
    window.localStorage.setItem(
      STORAGE_KEYS.nniNavigationVisible,
      String(nniNavigationVisible),
    );
  }, [nniNavigationVisible]);

  // 切换导航页时仅将主内容区滚动到顶部，不移动导航栏（不调用 scrollIntoView，避免小屏横向导航条滚动或整页抖动）
  useEffect(() => {
    window.scrollTo({ top: 0, left: 0, behavior: "instant" });
  }, [currentPage]);

  useEffect(() => {
    if (!uiAuthReady) return;
    void fetchAuthMe(true);
    void fetchSkills();
    void fetchSkillsConfig();
    void fetchWechatConfig();
    void fetchFeishuConfig();
    void fetchLarkConfig();
    void fetchTelegramConfig();
    void fetchLlmConfig();
    void fetchModelCatalog();
    if (isAdminIdentity) void fetchNniConfig();
    void fetchLocalInteractionContext();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [apiBase, uiAuthReady, isAdminIdentity, activeUiRequestScope]);

  useEffect(() => {
    if (!uiAuthReady) return;
    if (currentPage === "channels") {
      void fetchAuthKeys();
      if (isAdminIdentity) void fetchWebdSessions();
      void fetchWechatConfig();
      void fetchFeishuConfig();
      void fetchLarkConfig();
      void fetchTelegramConfig();
    }
  }, [currentPage, uiAuthReady, isAdminIdentity]);

  useEffect(() => {
    if (!uiAuthReady || (currentPage !== "skills" && currentPage !== "skill_store")) return;
    void fetchSkillStore();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady]);

  useEffect(() => {
    if (!uiAuthReady || !isAdminIdentity || currentPage !== "models") return;
    void refreshMcp();
    void refreshHookStatus();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity]);

  useEffect(() => {
    if (!uiAuthReady || !isAdminIdentity) return;
    if (currentPage !== "nni") return;
    void ensureNniDeviceStatus();
    void fetchNniConfig(true);
    void fetchNniNetworkStats();
    void fetchNniHeartbeatErrors(nniHeartbeatErrorsPage);
    void fetchNniHeartbeatRecords(nniHeartbeatRecordsPage);
    const refreshWhenVisible = () => {
      if (document.visibilityState !== "visible") return;
      void fetchNniConfig(true);
      void fetchNniNetworkStats(true);
      void fetchNniHeartbeatErrors(nniHeartbeatErrorsPage, true);
      void fetchNniHeartbeatRecords(nniHeartbeatRecordsPage, true);
    };
    const timer = window.setInterval(() => {
      refreshWhenVisible();
    }, 60_000);
    document.addEventListener("visibilitychange", refreshWhenVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refreshWhenVisible);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, nniHeartbeatErrorsPage, nniHeartbeatRecordsPage, activeUiRequestScope, nniActiveNodeUrl]);

  useEffect(() => {
    if (!uiAuthReady || !isAdminIdentity || currentPage !== "nni" || !nniJoined) return;
    void fetchNniRewards(1);
    // Reward reads require a fresh device signature, so load on page entry/join
    // and leave subsequent refreshes or pagination to an explicit user action.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, nniJoined, activeUiRequestScope, nniActiveNodeUrl]);

  useEffect(() => {
    if (!assetRequestScope || !uiAuthReady || !isAdminIdentity || currentPage !== "nni" || !nniJoined || !nniStatus?.signature_chip_present) return;
    void assetOverviewRuntime.fetchAccount(1);
    // Current holdings are private account data and require a fresh device
    // signature. Load them independently from the public reward ledger.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, nniJoined, nniStatus?.signature_chip_present, assetRequestScope]);

  useEffect(() => {
    if (!bancorRequestScope || !uiAuthReady || !isAdminIdentity || currentPage !== "nni_apr") return;
    void ensureNniDeviceStatus(true);
    void fetchNniConfig(true);

    const refreshAprInputs = (silent: boolean) => Promise.allSettled([
      bancorRuntime.fetchMarket(silent),
      ...(nniJoined ? [fetchNniRewards(1, silent)] : []),
    ]);
    void refreshAprInputs(false);
    const refreshWhenVisible = () => {
      if (document.visibilityState === "visible") void refreshAprInputs(true);
    };
    const timer = window.setInterval(() => {
      refreshWhenVisible();
    }, NNI_APR_AUTO_REFRESH_SECONDS * 1_000);
    document.addEventListener("visibilitychange", refreshWhenVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", refreshWhenVisible);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, nniJoined, bancorRequestScope]);

  useEffect(() => {
    if (!bancorRequestScope || !uiAuthReady || !isAdminIdentity || currentPage !== "bancor") return;
    void bancorRuntime.fetchMarket();
    void bancorRuntime.fetchCandles(bancorRuntime.candleIntervalSeconds);
    void bancorRuntime.fetchMarketTrades();
    void ensureNniDeviceStatus(true);
    void fetchNniConfig(true);
    let cancelled = false;
    let refreshTimer: number | null = null;
    const refreshWhileVisible = async () => {
      if (document.visibilityState !== "visible") return;
      await Promise.allSettled([
        bancorRuntime.fetchCandles(bancorRuntime.candleIntervalSeconds, true),
        bancorRuntime.fetchMarketTrades(true),
        bancorRuntime.fetchMarket(true),
      ]);
    };
    const scheduleNextRefresh = () => {
      refreshTimer = window.setTimeout(async () => {
        await refreshWhileVisible();
        if (!cancelled) scheduleNextRefresh();
      }, BANCOR_CANDLE_AUTO_REFRESH_SECONDS * 1_000);
    };
    scheduleNextRefresh();
    const handleVisibilityChange = () => {
      if (document.visibilityState !== "visible") return;
      void refreshWhileVisible();
    };
    document.addEventListener("visibilitychange", handleVisibilityChange);
    return () => {
      cancelled = true;
      if (refreshTimer !== null) window.clearTimeout(refreshTimer);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, bancorRuntime.candleIntervalSeconds, bancorRequestScope]);

  useEffect(() => {
    if (!assetRequestScope || !uiAuthReady || !isAdminIdentity || currentPage !== "assets") return;
    void ensureNniDeviceStatus(true);
    void fetchNniConfig(true);
    void assetOverviewRuntime.fetchMarket();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, assetRequestScope]);

  useEffect(() => {
    if (!activeUiRequestScope || !uiAuthReady || !isAdminIdentity || !nniStatus?.signature_chip_present) return;
    if (currentPage === "bancor") {
      void bancorRuntime.fetchAccount(1);
    } else if (currentPage === "assets") {
      void assetOverviewRuntime.fetchAccount(1);
    } else {
      return;
    }
    // Private account reads require a fresh device signature, but Bancor
    // access is independent from participation in NNI heartbeat rewards.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, isAdminIdentity, nniStatus?.signature_chip_present, assetRequestScope, bancorRequestScope]);

  useEffect(() => {
    if (!uiAuthReady) return;
    if (currentPage !== "memory") return;
    void fetchMemoryData();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [currentPage, apiBase, uiAuthReady, activeUiRequestScope]);

  const maskedSavedUiKey = useMemo(() => {
    if (authMode === "webd") return "";
    return maskStoredKey(uiKey);
  }, [uiKey, authMode]);
  const maskedIdentityKey = useMemo(() => {
    if (authIdentity?.masked_user_key) return authIdentity.masked_user_key;
    const currentKey = authIdentity?.user_key?.trim() || "";
    return currentKey ? maskStoredKey(currentKey) : "";
  }, [authIdentity?.masked_user_key, authIdentity?.user_key]);
  const workspaceUpdateView = useMemo(() => buildWorkspaceUpdateView(workspaceUpdateStatus, lang), [workspaceUpdateStatus, lang]);
  const workspaceUpdateRestarting = workspaceUpdateView.restarting;
  const workspaceUpdateRunning = workspaceUpdateView.running;
  const workspaceUpdateHasRemoteDiff = workspaceUpdateView.hasRemoteDiff;
  const workspaceUpdateDisplayStatus = workspaceUpdateView.displayStatus;
  const workspaceUpdateProgressVisible = workspaceUpdateView.progressVisible;
  const workspaceUpdateProgressPercent = workspaceUpdateView.progressPercent;
  const workspaceUpdateProgressActive = workspaceUpdateView.progressActive;
  const workspaceUpdateProgressLabel = workspaceUpdateView.progressLabel;
  const workspaceUpdateLogPreview = workspaceUpdateView.logPreview;
  const workspaceUpdateNotice = workspaceUpdateView.notice;
  const workspaceUpdateStepLabel = (step?: string) => formatWorkspaceUpdateStep(step, lang);
  const workspaceUpdateStatusLabel = (status?: string) => formatWorkspaceUpdateStatus(status, workspaceUpdateStatus?.mode, lang);
  const workspaceUpdateTimeLabel = (ts?: number | null) => formatWorkspaceUpdateTime(ts, lang);
  const factoryResetModal = factoryResetDialogOpen ? (
    <FactoryResetModal
      t={t}
      confirmWord={factoryResetConfirmWord}
      countdown={factoryResetCountdown}
      confirmText={factoryResetConfirmText}
      loading={factoryResetLoading}
      error={factoryResetError}
      result={factoryResetResult}
      canConfirm={factoryResetCanConfirm}
      onConfirmTextChange={setFactoryResetConfirmText}
      onClose={closeFactoryResetDialog}
      onRunFactoryReset={runFactoryReset}
    />
  ) : null;


  if (!uiAuthReady) {
    return (
      <SignInPage
        t={t}
        lang={lang}
        themeMode={themeMode}
        loginTab={loginTab}
        baseUrl={baseUrl}
        uiKey={uiKey}
        uiKeyDraft={uiKeyDraft}
        maskedSavedUiKey={maskedSavedUiKey}
        webdBaseUrlDraft={webdBaseUrlDraft}
        webdUsername={webdUsername}
        webdPassword={webdPassword}
        uiAuthLoading={uiAuthLoading}
        uiAuthError={uiAuthError}
        factoryResetModal={factoryResetModal}
        onBaseUrlChange={(value) => { invalidatePendingSignIn(); setBaseUrl(value); }}
        onUiKeyDraftChange={setUiKeyDraft}
        onWebdBaseUrlDraftChange={(value) => { invalidatePendingSignIn(); setWebdBaseUrlDraft(value); }}
        onWebdUsernameChange={setWebdUsername}
        onWebdPasswordChange={setWebdPassword}
        onVerifyUiKey={verifyUiKey}
        onLoginWebd={loginWebd}
        onSwitchLoginTab={(tab) => {
          setLoginTab(tab);
          setUiAuthError(null);
        }}
        onToggleLanguage={() => setLang((value) => (value === "zh" ? "en" : "zh"))}
        onToggleTheme={() => setThemeMode((value) => (value === "dark" ? "light" : "dark"))}
      />
    );
  }


  return (
    <ConsoleLayout
      t={t}
      lang={lang}
      themeMode={themeMode}
      authMode={authMode}
      authIdentity={authIdentity}
      isAdminIdentity={isAdminIdentity}
      currentPage={currentPage}
      navItems={visibleNavItems}
      maskedIdentityKey={maskedIdentityKey}
      maskedSavedUiKey={maskedSavedUiKey}
      factoryResetModal={factoryResetModal}
      onCurrentPageChange={setCurrentPage}
      onToggleLanguage={() => setLang((value) => (value === "zh" ? "en" : "zh"))}
      onToggleTheme={() => setThemeMode((value) => (value === "dark" ? "light" : "dark"))}
      onLogout={logout}
      onOpenFactoryReset={openFactoryResetDialog}
    >
      <StoragePressureBanner key={apiBase} apiBase={apiBase} pressure={health?.storage_pressure} t={t} />
      <RenderErrorBoundary key={currentPage} t={t}>
      <Suspense
        fallback={
          <div className="flex min-h-48 items-center justify-center text-sm text-white/65">
            {t("正在打开页面...", "Opening page...")}
          </div>
        }
      >
          {currentPage === "dashboard" ? (
            <DashboardPage
              apiBase={apiBase}
              t={t}
              apiFetch={safeFetch}
              onboardingSteps={onboardingSteps}
              dashboardOverviewItems={dashboardOverviewItems}
              hostSystemSummary={hostSystemSummary}
              deliveryAttentionPanel={<div className="space-y-4">
                <TaskAttentionPanel
                  tasks={activeTasks}
                  total={activeTasksTotal}
                  error={activeTasksError}
                  scope={activeUiRequestScope}
                  onRefresh={() => fetchActiveTasks(true, 0)}
                  lang={lang}
                  t={t}
                  openTask={openDashboardTask}
                  openTasks={() => setCurrentPage("tasks")}
                />
                {isAdminIdentity && activeUiRequestScope && (
                  <OperationsReport key={activeUiRequestScope} apiFetch={apiFetch} t={t} />
                )}
                <DeliveryAttentionPanel
                  key={`delivery-attention-${activeUiRequestScope}`}
                  reviewScope={activeConversationHistoryScope}
                  t={t}
                  apiFetch={apiFetch}
                  requestScope={activeUiRequestScope}
                  onViewTask={openDashboardTask}
                  onReviewBinding={() => setCurrentPage("channels")}
                />
              </div>}
              storageGovernancePanel={isAdminIdentity ? <div className="space-y-4"><DeviceOverviewPanel key={`device-overview-${activeUiRequestScope}`} t={t} apiFetch={apiFetch} requestScope={activeUiRequestScope} /><StorageGovernancePanel key={activeUiRequestScope} t={t} apiFetch={apiFetch} requestScope={activeUiRequestScope} /><ArtifactRetentionPanel key={`artifact-retention-${activeUiRequestScope}`} t={t} apiFetch={apiFetch} requestScope={activeUiRequestScope} /><RuntimeCheckpointPanel key={`checkpoint-${activeUiRequestScope}`} t={t} apiFetch={apiFetch} requestScope={activeUiRequestScope} /></div> : null}
              hostSystemLoading={hostSystemLoading}
              hostSystemErrorCode={hostSystemErrorCode}
              hostDependencies={hostDependencies}
              hostDependenciesLoading={hostDependenciesLoading}
              hostDependenciesErrorCode={hostDependenciesErrorCode}
              dependencyInstallingId={dependencyInstallingId}
              systemDiagnosticsExporting={systemDiagnosticsExporting}
              systemDiagnosticsExportError={systemDiagnosticsExportError}
              isAdminIdentity={isAdminIdentity}
              nniNavigationVisible={nniNavigationVisible}
              workspaceUpdateLoading={workspaceUpdateLoading}
              workspaceUpdateRunning={workspaceUpdateRunning}
              workspaceUpdateHasRemoteDiff={workspaceUpdateHasRemoteDiff}
              workspaceUpdateStatus={workspaceUpdateStatus}
              workspaceUpdateCanceling={workspaceUpdateCanceling}
              workspaceUpdateMessage={workspaceUpdateMessage}
              nginxStatus={nginxStatus}
              nginxStatusLoading={nginxStatusLoading}
              nginxStatusError={nginxStatusError}
              webdExposureStatus={webdExposureStatus}
              webdExposureLoading={webdExposureLoading}
              webdExposureUpdating={webdExposureUpdating}
              webdExposureError={webdExposureError}
              webdExposureMessage={webdExposureMessage}
              workspaceUpdateRestarting={workspaceUpdateRestarting}
              workspaceUpdateDisplayStatus={workspaceUpdateDisplayStatus}
              workspaceUpdateProgressVisible={workspaceUpdateProgressVisible}
              workspaceUpdateProgressPercent={workspaceUpdateProgressPercent}
              workspaceUpdateProgressActive={workspaceUpdateProgressActive}
              workspaceUpdateProgressLabel={workspaceUpdateProgressLabel}
              workspaceUpdateLogPreview={workspaceUpdateLogPreview}
              workspaceUpdateNotice={workspaceUpdateNotice}
              systemRestarting={systemRestarting}
              systemRestartMessage={systemRestartMessage}
              piAppStatus={piAppStatus}
              piAppRestarting={piAppRestarting}
              piAppRestartMessage={piAppRestartMessage}
              dashboardCommunicationRows={dashboardCommunicationRows}
              serviceActionLoading={serviceActionLoading}
              serviceActionMessage={serviceActionMessage}
              queuePressureHigh={queuePressureHigh}
              runningTooOld={runningTooOld}
              isOnline={isOnline}
              queueLength={health?.queue_length ?? 0}
              runningOldestAgeLabel={formatDuration(health?.running_oldest_age_seconds)}
              agentConfig={agentConfig}
              agentConfigLoading={agentConfigLoading}
              agentConfigSaving={agentConfigSaving}
              agentConfigError={agentConfigError}
              agentConfigMessage={agentConfigMessage}
              onSetCurrentPage={setCurrentPage}
              onFetchWorkspaceUpdateStatus={() => fetchWorkspaceUpdateStatus(false)}
              onFetchNginxStatus={() => fetchNginxStatus(false)}
              onFetchWebdExposureStatus={() => fetchWebdExposureStatus(false)}
              onSetWebdExternalAccess={setWebdExternalAccess}
              onStartWorkspaceUpdate={startWorkspaceUpdate}
              onCancelWorkspaceUpdate={cancelWorkspaceUpdate}
              onRestartSystem={restartSystem}
              onRestartPiApp={restartPiApp}
              onControlService={controlService}
              onFetchHostSystemSummary={fetchHostSystemSummary}
              onFetchHostDependencies={() => fetchHostDependencies(false)}
              onInstallHostDependency={installHostDependency}
              onExportSystemDiagnostics={exportSystemDiagnostics}
              onSetNniNavigationVisible={updateNniNavigationVisible}
              onFetchAgentConfig={fetchAgentConfig}
              onSaveAgentPersona={saveAgentPersona}
              workspaceUpdateStepLabel={workspaceUpdateStepLabel}
              workspaceUpdateStatusLabel={workspaceUpdateStatusLabel}
              workspaceUpdateTimeLabel={workspaceUpdateTimeLabel}
            />
          ) : null}

          {currentPage === "chat" ? (
            <ChatPage
              taskTemplateScope={activeConversationHistoryScope}
              lang={lang}
              t={t}
              tSlash={tSlash}
              artifactFetch={apiFetch}
              chatMessages={chatMessages}
              chatThreads={chatThreads}
              activeChatThreadId={activeChatThreadId}
              availableAgents={availableAgents}
              activeChatAgentId={activeChatAgentId}
              activeChatCanChangeAgent={activeChatCanChangeAgent}
              chatInput={chatInput}
              chatAttachments={chatAttachments}
              chatTeachingMode={chatTeachingMode}
              chatTeachingTaskResult={chatTeachingTaskResult}
              chatTaskResults={chatTaskResults}
              chatTeachingLlmDebug={chatTeachingLlmDebug}
              chatTeachingLlmDebugLoading={chatTeachingLlmDebugLoading}
              chatTeachingLlmDebugError={chatTeachingLlmDebugError}
              chatTeachingRuns={chatTeachingRuns}
              activeChatTeachingRunId={activeChatTeachingRunId}
              chatSending={chatSending}
              chatCanStop={chatCanStop}
              chatStopping={chatStopping}
              chatDeliveryMode={chatDeliveryMode}
              failedDeferredInputs={failedDeferredInputs}
              onRetryDeferredDraft={retryDeferredInput}
              onDiscardDeferredDraft={discardDeferredDraft}
              chatDeferredInputs={chatDeferredInputs}
              chatDeferredActionInputId={chatDeferredActionInputId}
              onChatDeliveryModeChange={setChatDeliveryMode}
              onActivateDeferredInput={activateDeferredChatInput}
              onWithdrawDeferredInput={withdrawDeferredChatInput}
              chatCompacting={chatCompacting}
              chatWorking={chatWorking}
              chatActivity={chatActivity}
              chatRecording={chatRecording}
              chatVoiceInputEnabled={
                multimodalSkillEnabled.audio_transcribe === true
                && multimodalConfigData?.audio_transcribe.runtime_enabled === true
              }
              chatVoiceRecordingSupported={chatVoiceRecordingSupported}
              chatVoiceRecordingAvailability={chatVoiceRecordingAvailability}
              chatAudioInputDevices={chatAudioInputDevices}
              chatAudioInputDeviceId={chatAudioInputDeviceId}
              chatError={chatError}
              chatHistoryHasMore={chatHistoryHasMore}
              chatHistoryLoading={chatHistoryLoading}
              chatBodyLoadingMessageId={chatBodyLoadingMessageId}
              chatAttachmentInputRef={chatAttachmentInputRef}
              toLocalTime={toLocalTime}
              onChatTeachingModeChange={setChatTeachingMode}
              onSelectChatTeachingRun={selectChatTeachingRun}
              onCreateNewChatThread={createNewChatThread}
              onSelectChatThread={selectChatThread}
              onActiveChatAgentChange={setActiveChatAgentId}
              onRenameChatThread={renameChatThread}
              onDeleteChatThread={deleteChatThread}
              onLoadEarlierConversationHistory={loadEarlierConversationHistory}
              onLoadNextChatMessageBody={loadNextChatMessageBody}
              onClearMessages={clearChatMessages}
              onChatInputChange={setChatInput}
              onChatInputKeyDown={handleChatInputKeyDown}
              onAttachmentSelection={handleChatAttachmentSelection}
              onRemoveAttachment={removeChatAttachment}
              onStartVoiceRecording={startChatVoiceRecording}
              onStopVoiceRecording={stopChatVoiceRecording}
              onCancelVoiceRecording={cancelChatVoiceRecording}
              onAudioInputDeviceChange={setChatAudioInputDeviceId}
              readOnlyChat={readOnlyChat}
              onReadOnlyChatChange={setReadOnlyChat}
              isolatedChat={isolatedChat}
              onIsolatedChatChange={setIsolatedChat}
              onSendMessage={sendChatMessage}
              onStopActiveTask={stopActiveChatTask}
              onCompactContext={compactChatContext}
              onQueryChatTeachingLlmDebug={queryChatTeachingLlmDebug}
            />
          ) : null}

          {currentPage === "ai_learning" ? (
            <AiLearningPage lang={lang} t={t} />
          ) : null}

          {isAdminIdentity && currentPage === "nni" ? (
            <NniPage
              key={activeUiRequestScope}
              lang={lang}
              t={t}
              backgroundWorkers={health?.worker_supervision?.background_workers}
              nniStatus={nniStatus}
              nniStatusLoading={nniStatusLoading}
              nniStatusError={nniStatusError}
              nniActionLoading={nniActionLoading}
              nniActionResult={nniActionResult}
              nniActionError={nniActionError}
              nniActionMessage={nniActionMessage}
              nniDeviceAuthorizationDenied={nniDeviceAuthorizationDenied}
              nniJoined={nniJoined}
              nniAssetOwnerPubkey={nniAssetOwnerPubkey}
              nniOwnerKeyPair={nniOwnerKeyPair}
              nniOwnerActionLoading={nniOwnerActionLoading}
              nniOwnerAuthorizationChallenge={nniOwnerAuthorizationChallenge}
              nniRemoteNodes={nniRemoteNodes}
              nniSelectedNodeUrl={nniSelectedNodeUrl}
              nniRemoteNodeCount={nniRemoteNodeCount}
              nniHeartbeatIntervalSeconds={nniHeartbeatIntervalSeconds}
              nniHeartbeatRequestCount={nniHeartbeatRequestCount}
              nniHeartbeatRetryLimit={nniHeartbeatRetryLimit}
              nniLastHeartbeatAtTs={nniLastHeartbeatAtTs}
              nniLastHeartbeatNetworkFailures={nniLastHeartbeatNetworkFailures}
              nniHeartbeatRecords={nniHeartbeatRecords}
              nniHeartbeatRecordsPage={nniHeartbeatRecordsPage}
              nniHeartbeatRecordsTotal={nniHeartbeatRecordsTotal}
              nniHeartbeatRecordsTotalPages={nniHeartbeatRecordsTotalPages}
              nniHeartbeatRecordsLoading={nniHeartbeatRecordsLoading}
              nniHeartbeatRecordsClearing={nniHeartbeatRecordsClearing}
              nniHeartbeatRecordsError={nniHeartbeatRecordsError}
              nniHeartbeatRecordsMessage={nniHeartbeatRecordsMessage}
              nniHeartbeatRecordsPageSize={NNI_HEARTBEAT_RECORDS_PAGE_SIZE}
              nniHeartbeatErrors={nniHeartbeatErrors}
              nniHeartbeatErrorsPage={nniHeartbeatErrorsPage}
              nniHeartbeatErrorsTotal={nniHeartbeatErrorsTotal}
              nniHeartbeatErrorsTotalPages={nniHeartbeatErrorsTotalPages}
              nniHeartbeatErrorsLoading={nniHeartbeatErrorsLoading}
              nniHeartbeatErrorsClearing={nniHeartbeatErrorsClearing}
              nniHeartbeatErrorsError={nniHeartbeatErrorsError}
              nniHeartbeatErrorsMessage={nniHeartbeatErrorsMessage}
              nniHeartbeatErrorsPageSize={NNI_HEARTBEAT_ERRORS_PAGE_SIZE}
              nniRewards={nniRewards}
              nniRewardsLoading={nniRewardsLoading}
              nniRewardsError={nniRewardsError}
              nniRewardsPageSize={NNI_REWARDS_PAGE_SIZE}
              nniNetworkStats={nniNetworkStats}
              nniNetworkStatsLoading={nniNetworkStatsLoading}
              nniNetworkStatsError={nniNetworkStatsError}
              nniCurrentAicBalance={assetOverviewRuntime.account?.aic_balance ?? null}
              nniCurrentAicBalanceLoading={assetOverviewRuntime.accountLoading}
              nniConfigLoading={nniConfigLoading}
              nniConfigSaving={nniConfigSaving}
              nniConfigError={nniConfigError}
              nniConfigMessage={nniConfigMessage}
              formatUnixDateTime={formatUnixDateTime}
              onFetchDeviceStatus={fetchNniDeviceStatus}
              onSetJoinedPersisted={setNniJoinedPersisted}
              onJoin={joinNni}
              onGenerateOwner={generateNniOwnerKeyPair}
              onClearGeneratedOwner={clearNniOwnerKeyPair}
              onRecoverOwner={recoverNniOwner}
              onStartCustomOwnerAuthorization={startNniCustomOwnerAuthorization}
              onAuthorizeOwnerWithPrivateKey={authorizeNniOwnerWithPrivateKey}
              onStartOwnerUnbind={startNniOwnerUnbind}
              onCompleteOwnerAuthorization={completeNniOwnerAuthorization}
              onCancelOwnerAuthorization={cancelNniOwnerAuthorization}
              onFetchConfig={fetchNniConfig}
              onSaveConfig={saveNniConfig}
              onRemoteNodesChange={updateNniRemoteNodes}
              onSelectedNodeChange={updateNniSelectedNodeUrl}
              onFetchHeartbeatRecords={fetchNniHeartbeatRecords}
              onClearHeartbeatRecords={clearNniHeartbeatRecords}
              onFetchHeartbeatErrors={fetchNniHeartbeatErrors}
              onClearHeartbeatErrors={clearNniHeartbeatErrors}
              onFetchRewards={fetchNniRewards}
              onFetchNetworkStats={fetchNniNetworkStats}
              onFetchCurrentAicBalance={() => assetOverviewRuntime.fetchAccount(1)}
              onRunDeviceAction={runNniDeviceAction}
              onSetDeviceSimulation={setNniDeviceSimulation}
              onOpenApr={() => setCurrentPage("nni_apr")}
              onOpenBancor={() => setCurrentPage("bancor")}
              onOpenHttpsSettings={() => {
                window.localStorage.setItem(DASHBOARD_SECTION_STORAGE_KEY, "web");
                setCurrentPage("dashboard");
              }}
              onActionMessageChange={setNniActionMessage}
              onActionErrorChange={setNniActionError}
            />
          ) : null}

          {isAdminIdentity && currentPage === "nni_apr" ? (
            <NniAprPage
              lang={lang}
              t={t}
              joined={nniJoined}
              rewards={nniRewards}
              market={bancorRuntime.market}
              rewardsLoading={nniRewardsLoading}
              marketLoading={bancorRuntime.marketLoading}
              rewardsError={nniRewardsError}
              marketError={bancorRuntime.error}
              formatUnixDateTime={formatUnixDateTime}
              onBack={() => setCurrentPage("nni")}
              onOpenBancor={() => setCurrentPage("bancor")}
              onRefresh={() => Promise.allSettled([
                bancorRuntime.fetchMarket(),
                ...(nniJoined ? [fetchNniRewards(1)] : []),
              ])}
            />
          ) : null}

          {isAdminIdentity && currentPage === "bancor" ? (
            <BancorPage
              key={bancorRequestScope}
              t={t}
              runtime={bancorRuntime}
              formatUnixDateTime={formatUnixDateTime}
              signingDeviceReady={nniStatus?.signature_chip_present === true}
              assetOwnerReady={Boolean(nniAssetOwnerPubkey)}
              assetOwnerPubkey={nniAssetOwnerPubkey}
              bancorServiceNodes={nniRemoteNodeUrls}
              bancorServiceNodeUrl={nniBancorServiceNodeUrl}
              bancorServiceNodeSaving={nniBancorServiceNodeSaving}
              bancorServiceNodeError={nniBancorServiceNodeError}
              onBancorServiceNodeChange={updateNniBancorServiceNodeUrl}
              onAddBancorServiceNode={addNniBancorServiceNodeUrl}
              onOpenNni={() => setCurrentPage("nni")}
              onOpenApr={() => setCurrentPage("nni_apr")}
            />
          ) : null}

          {isAdminIdentity && currentPage === "assets" ? (
            <AssetsPage
              key={assetRequestScope}
              apiFetch={apiFetch}
              t={t}
              account={nniAssetOwnerPubkey ? assetOverviewRuntime.account : null}
              market={assetOverviewRuntime.market}
              assetOwnerPubkey={nniAssetOwnerPubkey}
              signingDeviceReady={nniStatus?.signature_chip_present === true}
              accountLoading={assetOverviewRuntime.accountLoading}
              marketLoading={assetOverviewRuntime.marketLoading}
              error={assetOverviewRuntime.error}
              hardwareAccountAccessUnavailable={assetOverviewRuntime.hardwareAccountAccessUnavailable}
              transferLoading={assetTransferRuntime.loading}
              transferError={assetTransferRuntime.error}
              transferMessage={assetTransferRuntime.message}
              transferHistory={assetTransferHistoryRuntime.history}
              transferHistoryLoading={assetTransferHistoryRuntime.loading}
              transferHistoryError={assetTransferHistoryRuntime.error}
              assetServiceNodes={nniRemoteNodeUrls}
              assetServiceNodeUrl={nniAssetServiceNodeUrl}
              assetServiceNodeSaving={nniAssetServiceNodeSaving}
              assetServiceNodeError={nniAssetServiceNodeError}
              onTransfer={assetTransferRuntime.transfer}
              onLoadTransferHistory={assetTransferHistoryRuntime.load}
              onClearTransferFeedback={assetTransferRuntime.clearFeedback}
              onAssetServiceNodeChange={updateNniAssetServiceNodeUrl}
              onAddAssetServiceNode={addNniAssetServiceNodeUrl}
              onRefresh={() => Promise.allSettled([
                assetOverviewRuntime.fetchMarket(),
                assetOverviewRuntime.fetchAccount(1),
              ])}
              onOpenBancor={() => setCurrentPage("bancor")}
              onOpenNni={() => setCurrentPage("nni")}
            />
          ) : null}

          {currentPage === "services" ? (
            <CommunicationSetupPage
              lang={lang}
              t={t}
              serviceActionMessage={serviceActionMessage}
              serviceActionLoading={serviceActionLoading}
              wechatStatusLoading={wechatStatusLoading}
              wechatStepStatus={wechatStepStatus}
              wechatStatusSummary={wechatStatusSummary}
              wechatQrStarting={wechatQrStarting}
              wechatLoginStatus={wechatLoginStatus}
              wechatQrPreviewRequested={wechatQrPreviewRequested}
              wechatLoginError={wechatLoginError}
              wechatConfigError={wechatConfigError}
              wechatConfigEnabled={wechatConfigData?.enabled === true}
              wechatConfigured={
                wechatConfigData?.enabled === true
                || wechatConfigData?.bot_token_configured === true
                || wechatConfigData?.saved_session_present === true
              }
              wechatConfigSaving={wechatConfigSaving}
              wechatServiceHealthy={health?.wechatd_healthy === true}
              whatsappWebQrRequested={waLoginDialogOpen}
              whatsappWebLoginLoading={waLoginLoading}
              whatsappWebLoginStatus={waLoginStatus}
              whatsappWebBridgeReachable={waWebBridgeReachable}
              whatsappWebLoginError={waLoginError}
              whatsappWebLogoutLoading={waLogoutLoading}
              whatsappWebServiceHealthy={health?.whatsapp_web_healthy === true}
              telegramStatusLoading={telegramStatusLoading}
              telegramStepStatus={telegramStepStatus}
              telegramStatusSummary={telegramStatusSummary}
              primaryTelegramBot={primaryTelegramBot}
              telegramBotTokenConfigured={telegramBotTokenConfigured}
              telegramConfigError={telegramConfigError}
              telegramConfigSaveMessage={telegramConfigSaveMessage}
              telegramConfigSaving={telegramConfigSaving}
              telegramConfigLoading={telegramConfigLoading}
              hasUnsavedTelegramConfigChanges={hasUnsavedTelegramConfigChanges}
              telegramServiceHealthy={health?.telegramd_healthy === true}
              feishuSetup={{
                statusLoading: feishuStatusLoading,
                stepStatus: feishuStepStatus,
                statusSummary: feishuStatusSummary,
                configError: feishuConfigError,
                setupGuidance: feishuSetupGuidance,
                currentKeyBound: feishuCurrentKeyBound,
                bindQrDataUrl: feishuBindQrDataUrl,
                bindStatusCopy: feishuBindStatusCopy,
                bindSession: feishuBindSession,
                bindError: feishuBindError,
                bindLoading: feishuBindLoading,
                resetLoading: feishuResetLoading,
                serviceHealthy: health?.feishud_healthy === true,
                runtimeStatus: feishuConfigData?.runtime,
                canControlService: canControlFeishuService,
                onBeginBind: beginFeishuBind,
                onResetSetup: resetFeishuSetup,
              }}
              larkSetup={{
                statusLoading: larkStatusLoading,
                stepStatus: larkStepStatus,
                statusSummary: larkStatusSummary,
                configError: larkConfigError,
                setupGuidance: larkSetupGuidance,
                currentKeyBound: larkCurrentKeyBound,
                bindQrDataUrl: larkBindQrDataUrl,
                bindStatusCopy: larkBindStatusCopy,
                bindSession: larkBindSession,
                bindError: larkBindError,
                bindLoading: larkBindLoading,
                resetLoading: larkResetLoading,
                serviceHealthy: health?.larkd_healthy === true,
                canControlService: canControlLarkService,
                onBeginBind: beginLarkBind,
                onResetSetup: resetLarkSetup,
              }}
              isAdminIdentity={isAdminIdentity}
              onControlService={controlService}
              onEnableWechat={enableAndStartWechat}
              onStartWechatQrLogin={startWechatQrLogin}
              onShowWhatsappWebQr={() => {
                setWaLoginDialogOpen(true);
                return fetchWhatsappWebLoginStatus();
              }}
              onRefreshWhatsappWebLogin={fetchWhatsappWebLoginStatus}
              onLogoutWhatsappWeb={logoutWhatsappWeb}
              onTelegramBotTokenChange={(value) => setTelegramPrimaryBotDraftField("bot_token", value)}
              onSaveTelegramConfig={saveTelegramConfig}
            />
          ) : null}

          {currentPage === "channels" ? (
            <AuthKeysPage
              lang={lang}
              t={t}
              tSlash={tSlash}
              isAdminIdentity={isAdminIdentity}
              authKeysList={authKeysList}
              sortedAuthKeysList={sortedAuthKeysList}
              authKeysLoading={authKeysLoading}
              authKeysError={authKeysError}
              authKeyCreateLoading={authKeyCreateLoading}
              authKeyCreateError={authKeyCreateError}
              authKeyActionLoading={authKeyActionLoading}
              authKeyActionError={authKeyActionError}
              authKeyCopyingTarget={authKeyCopyingTarget}
              authKeyCopiedTarget={authKeyCopiedTarget}
              newlyCreatedKey={newlyCreatedKey}
              webdLoginEditorKeyId={webdLoginEditorKeyId}
              webdLoginUsernameDraft={webdLoginUsernameDraft}
              webdLoginPasswordDraft={webdLoginPasswordDraft}
              webdSessions={webdSessions}
              webdSessionsLoading={webdSessionsLoading}
              webdSessionsError={webdSessionsError}
              webdSessionRevoking={webdSessionRevoking}
              onFetchAuthKeys={fetchAuthKeys}
              onCreateAuthKey={createAuthKey}
              onPromptCreateCustomAuthKey={promptCreateCustomAuthKey}
              onCopyAuthKey={copyAuthKey}
              onDismissNewlyCreatedKey={dismissNewlyCreatedKey}
              onUpdateAuthKey={updateAuthKey}
              onPromptUpdateAuthKeyRole={promptUpdateAuthKeyRole}
              onOpenWebdLoginEditor={openWebdLoginEditor}
              onCloseWebdLoginEditor={closeWebdLoginEditor}
              onDeleteAuthKey={deleteAuthKey}
              onWebdLoginUsernameDraftChange={setWebdLoginUsernameDraft}
              onWebdLoginPasswordDraftChange={setWebdLoginPasswordDraft}
              onSaveWebdLoginEditor={saveWebdLoginEditor}
              onFetchWebdSessions={fetchWebdSessions}
              onRevokeWebdSession={revokeWebdSession}
            />
          ) : null}

          {currentPage === "models" ? (
            <ModelConfigPage
              t={t}
              tSlash={tSlash}
              llmConfigData={llmConfigData}
              selectedLlmVendorInfo={selectedLlmVendorInfo}
              llmConfigLoading={llmConfigLoading}
              llmConfigSaving={llmConfigSaving}
              llmTestLoading={llmTestLoading}
              llmDraftVendor={llmDraftVendor}
              llmDraftModel={llmDraftModel}
              llmDraftBaseUrl={llmDraftBaseUrl}
              llmDraftApiFormat={llmDraftApiFormat}
              llmDraftApiKey={llmDraftApiKey}
              llmConfigError={llmConfigError}
              llmConfigSaveMessage={llmConfigSaveMessage}
              llmTestMessage={llmTestMessage}
              llmTestError={llmTestError}
              hasUnsavedLlmChanges={hasUnsavedLlmChanges}
              modelsAdvancedOpen={modelsAdvancedOpen}
              modelCatalogData={modelCatalogData}
              modelCatalogLoading={modelCatalogLoading}
              modelCatalogError={modelCatalogError}
              modelCatalogEntryViews={buildModelCatalogEntryViews(modelCatalogData, lang)}
              multimodalDraft={multimodalDraft}
              multimodalConfigLoading={multimodalConfigLoading}
              multimodalConfigSaving={multimodalConfigSaving}
              multimodalConfigError={multimodalConfigError}
              multimodalConfigSaveMessage={multimodalConfigSaveMessage}
              multimodalSkillEnabled={multimodalSkillEnabled}
              multimodalSkillSwitchSaving={multimodalSkillSwitchSaving}
              multimodalSkillSwitchMessage={multimodalSkillSwitchMessage}
              canManageMultimodalSkills={isAdminIdentity}
              hasUnsavedMultimodalChanges={hasUnsavedMultimodalChanges}
              onApplyLlmVendorDraft={applyLlmVendorDraft}
              onApplyHostedRelayDraft={applyHostedRelayDraft}
              onLlmDraftModelChange={setLlmDraftModel}
              onLlmDraftBaseUrlChange={setLlmDraftBaseUrl}
              onLlmDraftApiFormatChange={setLlmDraftApiFormat}
              onLlmDraftApiKeyChange={setLlmDraftApiKey}
              onTestLlmConfig={testLlmConfig}
              onSaveLlmConfig={saveLlmConfig}
              onToggleModelsAdvanced={() => setModelsAdvancedOpen((open) => !open)}
              onFetchModelCatalog={fetchModelCatalog}
              onFetchMultimodalConfig={fetchMultimodalConfig}
              onSaveMultimodalConfig={saveMultimodalConfig}
              onMultimodalDraftChange={setMultimodalDraftKey}
              onMultimodalSkillEnabledChange={setMultimodalSkillEnabledNow}
              renderMultimodalModelMeta={renderMultimodalModelMeta}
            />
          ) : null}

          {currentPage === "models" ? (
            <McpConfigSection
              t={t}
              canManage={isAdminIdentity}
              config={mcpConfig}
              draft={mcpDraft}
              lifecycle={mcpLifecycle}
              tools={mcpTools}
              loading={mcpLoading}
              saving={mcpSaving}
              testingServerId={mcpTestingServerId}
              error={mcpError}
              saveMessage={mcpSaveMessage}
              probeResults={mcpProbeResults}
              hasUnsavedChanges={hasUnsavedMcpChanges}
              onRefresh={refreshMcp}
              onSave={saveMcpConfig}
              onTestServer={testMcpServer}
              onEnabledChange={setMcpEnabled}
              onServerChange={updateMcpServer}
              onAddServer={addMcpServer}
              onRemoveServer={removeMcpServer}
            />
          ) : null}

          {currentPage === "models" ? (
            <HookAdminSection
              t={t}
              canManage={isAdminIdentity}
              status={hookStatus}
              loading={hookStatusLoading}
              error={hookStatusError}
              onRefresh={refreshHookStatus}
            />
          ) : null}

          {currentPage === "skills" ? (
            <SkillsPage
              lang={lang}
              t={t}
              tSlash={tSlash}
              skillsConfigData={skillsConfigData}
              skillsConfigLoading={skillsConfigLoading}
              skillsConfigError={skillsConfigError}
              skillSwitchSaving={skillSwitchSaving}
              skillSwitchSaveMessage={skillSwitchSaveMessage}
              hasUnsavedSkillSwitchChanges={hasUnsavedSkillSwitchChanges}
              managedSkills={managedSkills}
              filteredManagedSkills={filteredManagedSkills}
              filteredSkillsTool={filteredSkillsTool}
              filteredSkillsBase={filteredSkillsBase}
              filteredSkillsImage={filteredSkillsImage}
              filteredSkillsAudio={filteredSkillsAudio}
              filteredSkillsMultimedia={filteredSkillsMultimedia}
              filteredSkillsOther={filteredSkillsOther}
              normalizedSkillsSearchQuery={normalizedSkillsSearchQuery}
              skillsSearchQuery={skillsSearchQuery}
              skillItemsByName={skillItemsByName}
              configuredEnabledSkills={configuredEnabledSkills}
              skillSwitchDraft={skillSwitchDraft}
              recentImportedSkillName={recentImportedSkillName}
              externalSkillNamesSet={externalSkillNamesSet}
              lockedSkillNamesSet={lockedSkillNamesSet}
              toolSkillNamesSet={toolSkillNamesSet}
              baseSkillNamesSet={baseSkillNamesSet}
              removableSkillNamesSet={removableSkillNamesSet}
              skillStoreActionName={skillStoreActionName}
              skillStoreData={skillStoreData}
              onFetchSkillsConfig={fetchSkillsConfig}
              onSaveSkillSwitches={() => saveSkillSwitches(restartSystem)}
              onSkillsSearchQueryChange={setSkillsSearchQuery}
              onToggleSkillEnabled={toggleSkillEnabled}
              onRemoveSkillFromStore={removeSkillFromStore}
            />
          ) : null}

          {currentPage === "skill_store" ? (
            <SkillStorePage
              lang={lang}
              t={t}
              data={skillStoreData}
              loading={skillStoreLoading}
              error={skillStoreError}
              message={skillStoreMessage}
              actionName={skillStoreActionName}
              onRefresh={() => fetchSkillStore(true)}
              onBrowse={(page, query) => fetchSkillStore(true, page, query)}
              onCheckDependencies={fetchSkillStoreDependencies}
              onInstall={installSkillFromStore}
              onRemove={removeSkillFromStore}
              onCancel={cancelSkillStoreOperation}
              skillImportSource={skillImportSource}
              skillImportLoading={skillImportLoading}
              skillImportError={skillImportError}
              skillImportMessage={skillImportMessage}
              systemRestartMessage={systemRestartMessage}
              skillImportPreview={skillImportPreview}
              localImportPickerOpen={localImportPickerOpen}
              folderImportInputRef={folderImportInputRef}
              fileImportInputRef={fileImportInputRef}
              onSkillImportSourceChange={setSkillImportSource}
              onImportExternalSkill={importExternalSkill}
              onApproveSkillPolicy={approveImportedSkillPolicy}
              onReviewSkillPolicies={reviewSkillPolicies}
              skillPolicyReviews={skillPolicyReviews}
              onLocalImportPickerOpenChange={setLocalImportPickerOpen}
              onUploadImportedSkillFiles={uploadImportedSkillFiles}
              onDismissSkillImportPreview={() => setSkillImportPreview(null)}
            />
          ) : null}

          {currentPage === "aipps" ? (
            <AippPage
              canManage={isAdminIdentity}
              key={activeUiRequestScope}
              requestScope={activeUiRequestScope}
              orderScope={activeConversationHistoryScope}
              lang={lang}
              t={t}
              apiFetch={apiFetch}
              onOpenAgent={() => setCurrentPage("chat")}
              onOpenSkillStore={() => setCurrentPage("skill_store")}
              onSkillsChanged={() => {
                void fetchSkills();
                void fetchSkillsConfig();
                void fetchSkillStore(true);
              }}
            />
          ) : null}

          {currentPage === "memory" ? (
            <MemoryPage
              key={activeUiRequestScope}
              requestScope={activeUiRequestScope}
              lang={lang}
              t={t}
              memoryLoading={memoryLoading}
              memoryError={memoryError}
              memoryMessage={memoryMessage}
              memoryOverview={memoryOverview}
              memorySettings={memorySettings}
              memorySettingScope={memorySettingScope}
              activeConversationId={activeChatThreadId}
              apiFetch={apiFetch}
              kbIdentity={{
                userKey: activeUserKey || undefined,
                userId: activeIdentityIds.user_id,
                chatId: activeIdentityIds.chat_id,
              }}
              kbEvaluationScope={activeConversationHistoryScope}
              memoryPreferences={memoryPreferences}
              memoryFacts={memoryFacts}
              memoryRecent={memoryRecent}
              memoryActionLoading={memoryActionLoading}
              memoryImportProgress={memoryImportProgress}
              memorySettingsSaving={memorySettingsSaving}
              memoryClearScope={memoryClearScope}
              memoryPage={memoryPage}
              memoryFilters={memoryFilters}
              memoryRemoteDisclosure={memoryRemoteDisclosure}
              memoryVectorStatus={memoryVectorStatus}
              memoryUndoRevisionId={memoryUndoRevisionId}
              onMemoryClearScopeChange={setMemoryClearScope}
              onFetchMemoryData={fetchMemoryData}
              onFetchMemoryPage={fetchMemoryPage}
              onCorrectMemoryItem={correctMemoryItem}
              onSendMemoryFeedback={sendMemoryFeedback}
              onDeleteMemoryItemWithRevision={deleteMemoryItemWithRevision}
              onUndoMemoryMutation={undoMemoryMutation}
              onExportMemory={exportMemory}
              onImportMemory={importMemory}
              onResumeMemoryImport={resumeMemoryImport}
              onCancelMemoryImport={cancelMemoryImport}
              onClearMemoryScope={clearMemoryScope}
              onUpdateMemorySetting={updateMemorySetting}
              onUpdateMemoryExternalPolicy={updateMemoryExternalPolicy}
              onSelectMemorySettingScope={selectMemorySettingScope}
              onControlMemoryVector={controlMemoryVector}
            />
          ) : null}

          {currentPage === "logs" ? (
            <LogsPage
              t={t}
              tSlash={tSlash}
              logFiles={logFiles}
              logFilesTotal={logFilesTotal}
              logFilesHasPrevious={logFilesHasPrevious}
              logFilesHasNext={logFilesHasNext}
              logFilesLoading={logFilesLoading}
              logFilesError={logFilesError}
              selectedLogFile={selectedLogFile}
              logTailLines={logTailLines}
              logFollowTail={logFollowTail}
              logLastUpdated={logLastUpdated}
              logLoading={logLoading}
              logError={logError}
              logText={logText}
              logContainerRef={logContainerRef}
              toLocalTime={toLocalTime}
              onSelectedLogFileChange={setSelectedLogFile}
              onLogTailLinesChange={setLogTailLines}
              onLogFollowTailChange={setLogFollowTail}
              onPreviousLogFilesPage={openPreviousLogFilesPage}
              onNextLogFilesPage={openNextLogFilesPage}
              onRefreshLogs={refreshLogs}
            />
          ) : null}

          {currentPage === "tasks" ? (
            <TasksPage
              openInitialReport={dashboardTaskReportScope === activeUiRequestScope}
              onInitialReportOpened={consumeDashboardTaskReport}
              scheduleApiFetch={apiFetch}
              scheduleRequestScope={activeUiRequestScope}
              lang={lang}
              t={t}
              tSlash={tSlash}
              activeTasks={activeTasks}
              activeTasksLoading={activeTasksLoading}
              activeTasksError={activeTasksError}
              activeTasksLastUpdated={activeTasksLastUpdated}
              activeTasksTotal={activeTasksTotal}
              activeTasksOffset={activeTasksOffset}
              activeTasksLimit={activeTasksLimit}
              taskHistory={taskHistory}
              taskHistoryLoading={taskHistoryLoading}
              taskHistoryLoaded={taskHistoryLoaded}
              taskHistoryError={taskHistoryError}
              taskHistoryTotal={taskHistoryTotal}
              taskHistoryOffset={taskHistoryOffset}
              taskHistoryLimit={taskHistoryLimit}
              resumeTaskError={resumeTaskError}
              resumeTaskMessage={resumeTaskMessage}
              cancelTaskError={cancelTaskError}
              cancelTaskMessage={cancelTaskMessage}
              cancelingTaskId={cancelingTaskId}
              taskControlSubmittingId={taskControlSubmittingId}
              taskControlMessage={taskControlMessage}
              taskControlError={taskControlError}
              canUseInteractionContext={
                Boolean(activeUserKey.trim()) ||
                (interactionUserId != null && interactionChatId != null)
              }
              resumeDrafts={resumeDrafts}
              resumeSubmittingTaskId={resumeSubmittingTaskId}
              toLocalTime={toLocalTime}
              onFetchActiveTasks={fetchActiveTasks}
              onFetchTaskHistory={fetchTaskHistory}
              onViewTask={viewTask}
              onCancelTask={cancelActiveTask}
              onControlTask={controlTaskById}
              onControlSubagent={controlSubagentById}
              onControlTaskGoal={controlTaskGoalById}
              onResumeDraftChange={setResumeDraftValue}
              onSubmitResume={submitResumeForTask}
              onDecideTaskApproval={decideTaskApprovalById}
              onReconcileDelivery={reconcileTaskDelivery}
              grants={approvalScopeGrants}
              loading={approvalScopeGrantsLoading}
              error={approvalScopeGrantsError}
              revokingGrantId={approvalScopeGrantRevokingId}
              onRefresh={fetchApprovalScopeGrants}
              onRevoke={revokeApprovalScopeGrant}
              interactionKind={interactionKind}
              interactionChannel={interactionChannel}
              interactionAdapter={interactionAdapter}
              interactionExternalUserId={interactionExternalUserId}
              interactionExternalChatId={interactionExternalChatId}
              interactionRole={interactionRole}
              localContextLoading={localContextLoading}
              localContextError={localContextError}
              interactionAskText={interactionAskText}
              interactionIndependentWorkspace={interactionIndependentWorkspace}
              interactionSkillName={interactionSkillName}
              interactionSkillArgs={interactionSkillArgs}
              interactionLoading={interactionLoading}
              interactionSubmittedTaskId={interactionSubmittedTaskId}
              trackingTaskId={trackingTaskId}
              interactionError={interactionError}
              onInteractionKindChange={setInteractionKind}
              onInteractionChannelChange={setInteractionChannel}
              onInteractionAdapterChange={setInteractionAdapter}
              onInteractionExternalUserIdChange={setInteractionExternalUserId}
              onInteractionExternalChatIdChange={setInteractionExternalChatId}
              onInteractionAskTextChange={setInteractionAskText}
              onInteractionIndependentWorkspaceChange={setInteractionIndependentWorkspace}
              onInteractionSkillNameChange={setInteractionSkillName}
              onInteractionSkillArgsChange={setInteractionSkillArgs}
              onSubmitInteractionTask={submitInteractionTask}
              taskId={taskId}
              taskLoading={taskLoading}
              taskError={taskError}
              taskResult={taskResult}
              taskLlmDebug={taskLlmDebug}
              taskLlmDebugLoading={taskLlmDebugLoading}
              taskLlmDebugError={taskLlmDebugError}
              onTaskIdChange={setTaskId}
              onQueryTask={queryTask}
              onQueryTaskLlmDebug={queryTaskLlmDebug}
            />
          ) : null}
      </Suspense>
      </RenderErrorBoundary>
    </ConsoleLayout>
  );
}
