import { CLIENT_ORIGIN_HEADER } from "./product-identity";
import { ApiHttpError, readTaskSubmissionResponse } from "./api-response";
import type { ApiResponse, ConversationInputClientTaskReceipt, ConversationInputPage, ConversationInputReceipt } from "../types/api";

// Capture the execution policy at send time, including receipt recovery and
// idempotent resubmission after an interrupted network response.
export function createChatSubmitter(
  apiFetch: (path: string, init?: RequestInit) => Promise<Response>,
  isCurrent: () => boolean,
  readOnly: boolean,
) {
  const recoverConversationInputReceipt = async (
    scope: {
      conversation_id: string;
      agent_id: string;
      channel: string;
      channel_account_id: string;
    },
    clientMessageId: string,
    signal?: AbortSignal,
  ): Promise<ConversationInputReceipt | null> => {
    if (!isCurrent()) throw new Error("chat_scope_obsolete");
    const query = new URLSearchParams({
      conversation_id: scope.conversation_id,
      agent_id: scope.agent_id,
      channel: scope.channel,
      channel_account_id: scope.channel_account_id,
      client_message_id: clientMessageId,
    });
    const response = await apiFetch(`/v1/conversation-inputs?${query.toString()}`, { signal });
    const body = (await response.json()) as ApiResponse<ConversationInputPage>;
    if (!isCurrent()) throw new Error("chat_scope_obsolete");
    if (response.status === 404) return null;
    if (!response.ok || !body.ok || !body.data) {
      throw new Error(body.error || `conversation_input_recovery_http_${response.status}`);
    }
    return body.data.items[0]?.receipt ?? null;
  };

  const submitConversationClientTaskWithRecovery = async (
    submission: {
      schema_version: number;
      client_message_id: string;
      scope: {
        conversation_id: string;
        agent_id: string;
        channel: string;
        channel_account_id: string;
      };
      content: Array<{ kind: "text"; text: string }>;
      delivery_mode: "auto" | "defer";
      expected_task_id?: string;
      source: { received_at_ts: number };
    },
    task: Record<string, unknown>,
    signal?: AbortSignal,
  ): Promise<ConversationInputReceipt> => {
    const submit = async () => {
      if (!isCurrent()) throw new Error("chat_scope_obsolete");
      const response = await apiFetch("/v1/conversation-inputs/client-task", {
        method: "POST",
        signal,
        headers: {
          "Content-Type": "application/json",
          [CLIENT_ORIGIN_HEADER]: "ui",
          ...(readOnly ? { "X-Agent-Execution-Mode": "safe" } : {}),
        },
        body: JSON.stringify({ input: submission, task }),
      });
      const body = await readTaskSubmissionResponse<ApiResponse<ConversationInputClientTaskReceipt>>(response);
      if (!isCurrent()) throw new Error("chat_scope_obsolete");
      if (!response.ok || !body.ok || !body.data) {
        throw new Error(body.error || `conversation_input_submit_http_${response.status}`);
      }
      return body.data.input;
    };
    try {
      return await submit();
    } catch (submitError) {
      if (signal?.aborted || !isCurrent() || (submitError instanceof ApiHttpError && submitError.definitiveRejection)) throw submitError;
      try {
        const recovered = await recoverConversationInputReceipt(
          submission.scope,
          submission.client_message_id,
          signal,
        );
        if (recovered?.target_task_id || submission.delivery_mode === "defer") return recovered;
      } catch {
        // Retry the idempotent client-task handoff below.
      }
      try {
        return await submit();
      } catch (retryError) {
        if (retryError instanceof ApiHttpError && retryError.definitiveRejection) throw retryError;
        throw submitError;
      }
    }
  };

  return submitConversationClientTaskWithRecovery;
}
