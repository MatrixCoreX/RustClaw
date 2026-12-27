import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { AippScheduledHistory } from "../components/AippScheduledHistory";
import { AippEditionList } from "../components/AippEditionList";

const t = (_zh: string, en: string) => en;
for (const status of ["query_required", "failed", "accepted"]) {
  test("schedule history and editions separate task success from " + status + " delivery", async () => {
    const entry = {task_id:"1", job_id:"2", run_id:"3", started_at:"100", created_at:"100",
      trigger:"scheduled", channel:"wechat", sources:[], task_status:"succeeded", status:"succeeded",
      delivery_status:status, result_summary:{notification:{delivery_status:status}}};
    const apiFetch = async () => new Response(JSON.stringify({ok:true,data:{items:[entry],next_cursor:null}}));
    for (const view of [
      <AippScheduledHistory skill="history" t={t} apiFetch={apiFetch}/>,
      <AippEditionList skill="news" t={t} apiFetch={apiFetch} lang="en"/>,
    ]) {
      let renderer!: ReactTestRenderer;
      await act(async () => { renderer = create(view); });
      const body = JSON.stringify(renderer.toJSON());
      assert.equal(body.includes("Delivery is unconfirmed"),status==="query_required");
      assert.equal(body.includes("Needs confirmation"),status==="query_required");
      await act(async () => renderer.unmount());
    }
  });
}

test("refused schedule shows a recovery path without sending", async () => {
  const entry = {task_id:"1",job_id:"2",run_id:"3",started_at:"100",task_status:"succeeded",
    result_summary:{notification:{delivery_status:"failed",error_code:"channel.provider.not_accepted"}}};
  let reads=0;
  const apiFetch = async () => { reads++; return new Response(JSON.stringify({ok:true,data:{items:[entry],next_cursor:null}})); };
  let renderer!: ReactTestRenderer;
  await act(async () => { renderer=create(<AippScheduledHistory skill="history" t={t} apiFetch={apiFetch}/>); });
  assert.match(JSON.stringify(renderer.toJSON()), /original chat/);
  assert.equal(reads,1);
  await act(async () => renderer.unmount());
});
