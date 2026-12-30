import assert from "node:assert/strict";
import test from "node:test";
import { createChatSubmitter } from "./chat-submission";

const input = {
  schema_version: 1,
  client_message_id: "fixture-1",
  scope: { conversation_id: "thread", agent_id: "main", channel: "ui", channel_account_id: "fixture" },
  content: [{ kind: "text" as const, text: "fixture" }],
  delivery_mode: "auto" as const,
  source: { received_at_ts: 1 },
};

test("read-only preference is bound to the original request and its network retry", async () => {
  for (const safe of [true, false]) {
    const sent: RequestInit[] = [];
    const submit = createChatSubmitter(async (path, init) => {
      if (path.startsWith("/v1/conversation-inputs?")) {
        return Response.json({ ok: true, data: { items: [] } });
      }
      assert.equal(path, "/v1/conversation-inputs/client-task");
      sent.push(init!);
      if (sent.length === 1) throw new Error("offline");
      return Response.json({ ok: true, data: { input: { target_task_id: "task" } } });
    }, () => true, safe);
    assert.equal((await submit(input, {})).target_task_id, "task");
    assert.equal(sent.length, 2);
    for (const request of sent) {
      assert.equal(new Headers(request.headers).get("X-Agent-Execution-Mode"), safe ? "safe" : null);
      assert.deepEqual(JSON.parse(String(request.body)), { input, task: {} });
    }
  }
});

test("definitive restrictive handoff rejection does not retry with a looser mode", async () => {
  let requests = 0;
  const submit = createChatSubmitter(async (_path, init) => {
    requests++;
    assert.equal(new Headers(init?.headers).get("X-Agent-Execution-Mode"), "safe");
    return Response.json({ ok: false, error: "conversation_input_target_conflict" }, { status: 409 });
  }, () => true, true);
  await assert.rejects(submit({ ...input, expected_task_id: "active" }, {}), /target_conflict/);
  assert.equal(requests, 1);
});
