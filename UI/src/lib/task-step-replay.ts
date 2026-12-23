import { TaskSseParser } from "./task-event-stream";
import type { TaskEventEnvelope } from "../types/api";

export type StepReplayFetch = (path: string, init?: RequestInit) => Promise<Response>;
type Step = { name: string; status: string; occurrences: number };

// Read the authenticated finite replay. Keep only the last machine state per step.
// Reports can be compacted independently of events, and replay can contain gaps.
export async function readTaskSteps(fetcher: StepReplayFetch, id: string, signal: AbortSignal) {
  const response = await fetcher(`/v1/tasks/${encodeURIComponent(id)}/events?cursor=0&follow=false`, {
    signal, headers: { Accept: "text/event-stream" },
  });
  if (!response.ok || !response.body) throw new Error("step_history_unavailable");
  const steps = new Map<string, Step>();
  let partial = false;
  let cursor = 0;
  let bytes = 0;
  let terminal = false;
  const parser = new TaskSseParser((event: TaskEventEnvelope) => {
    if (event.task_id !== id || event.event_kind === "stream_error") throw new Error("step_history_invalid");
    if (event.event_kind === "cursor_expired") partial = true;
    if (event.seq != null) {
      if (!Number.isSafeInteger(event.seq) || event.seq <= cursor) return;
      if (event.seq !== cursor + 1) partial = true;
      cursor = event.seq;
    }
    if (event.event_kind === "task_final") terminal = true;
    if (event.event_kind !== "tool_step") return;
    const payload = event.payload;
    const key = payload?.step_id;
    if (typeof key !== "string" || !key) { partial = true; return; }
    const name = payload?.resolved_capability ?? payload?.requested_capability ?? payload?.skill;
    steps.set(key, {
      name: typeof name === "string" ? name.slice(0, 120) : "",
      status: typeof payload?.status === "string" ? payload.status : "",
      occurrences: (steps.get(key)?.occurrences ?? 0) + 1,
    });
  });
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  try {
    for (;;) {
      const next = await reader.read();
      if (next.done) {
        parser.push(decoder.decode());
        parser.finish();
        break;
      }
      bytes += next.value.byteLength;
      if (bytes > 16 * 1024 * 1024 || steps.size >= 2000) { partial = true; break; }
      parser.push(decoder.decode(next.value, { stream: true }));
    }
  } finally {
    await reader.cancel().catch(() => undefined);
    reader.releaseLock();
  }
  return { steps: [...steps.values()], partial: partial || !terminal };
}
