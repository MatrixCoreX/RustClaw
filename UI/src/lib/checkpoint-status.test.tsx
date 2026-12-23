import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { RuntimeCheckpointPanel } from "../components/RuntimeCheckpointPanel";
const t = (_zh: string, en: string) => en;
async function show(data: unknown) {
  const apiFetch = async () => new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  let view!: ReactTestRenderer;
  await act(async () => { view = create(<RuntimeCheckpointPanel t={t} apiFetch={apiFetch} requestScope="owner" />); });
  const text = JSON.stringify(view.toJSON());
  await act(async () => { view.unmount(); });
  return text;
}
test("remote failure retains the verified local result and reports the independent failure", async () => {
  const text = await show({ status: "verified_local_remote_failed", bytes: 1000, created_at_ts: 1000 });
  assert(text.includes("passed verification"));
  assert(text.includes("remote copy did not complete"));
  assert(!text.includes("No verified checkpoint"));
});
test("quota failures explain the actual next step and cannot appear verified", async () => {
  const text = await show({ status: "failed", error_code: "checkpoint_snapshot_space_or_quota_unavailable" });
  assert(text.includes("Temporary space or quota is insufficient"));
  assert(!text.includes("passed verification"));
});
test("compression timeout identifies the budget instead of claiming a storage failure", async () => {
  const text = await show({ status: "failed", error_code: "checkpoint_read_fence_timeout" });
  assert(text.includes("Compression exceeded the checkpoint time budget"));
  assert(!text.includes("passed verification"));
  assert(!text.includes("Check destination space"));
});
test("deferred encrypted backups explain retries and disclose only included scopes", async () => {
  const text=await show({status:"verified",backup_run:{phase:"remote",next_retry_at_ts:2000},vault:{status:"verified_encrypted",encrypted:true,retained_versions:3,payload_scopes:["packages","models"]}});
  assert(text.includes("automatic retry"));
  assert(text.includes("3 versions retained"));
  assert(text.includes("Installed skill packages included"));
  assert(text.includes("Local models included"));
  assert(!text.includes("Task attachments included"));
});
test("exhausted retry budgets remain actionable without presenting a failed copy as verified",async()=>{
  const text=await show({status:"failed",backup_run:{notice_key:"backup.attention_required"}});
  assert(text.includes("Automatic retries did not complete"));
  assert(text.includes("recovery key"));
  assert(!text.includes("Incremental encrypted copy verified"));
});
test("backup notices refresh automatically and retired timers cannot use an expired owner",async(context)=>{
  globalThis.IS_REACT_ACT_ENVIRONMENT=true;
  let tick:(()=>void)|undefined;let cleared=0;let calls=0;
  context.mock.method(globalThis,"setInterval",(...args:unknown[])=>{const callback=args[0];if(typeof callback==="function")tick=()=>{callback();};return 0 as unknown as ReturnType<typeof setInterval>;});
  context.mock.method(globalThis,"clearInterval",()=>{cleared++;});
  const apiFetch=async()=>{calls++;return new Response(JSON.stringify({ok:true,data:{status:"verified",backup_run:{phase:"retry_pending",next_retry_at_ts:2000}}}));};
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<RuntimeCheckpointPanel t={t} apiFetch={apiFetch} requestScope="timer-owner"/>);});
  assert.equal(calls,1);assert(JSON.stringify(view.toJSON()).includes("current backup run has not completed"));
  await act(async()=>{tick?.();});assert.equal(calls,2);
  await act(async()=>{view.unmount();});assert.equal(cleared,1);
  await act(async()=>{tick?.();});assert.equal(calls,2);
});

test("capacity explains the measured shortfall while preserving the existing verified backup", async () => {
  const text = await show({ status: "verified_remote", backup_run: { phase: "deferred" }, capacity: { status: "insufficient", destination_available_bytes: 1024 ** 3, required_available_bytes: 3 * 1024 ** 3, destination_shortfall_bytes: 2 * 1024 ** 3, current_source_covered: false } });
  assert.match(text, /backup workspace has/);
  assert.match(text, /shortfall/);
  assert.match(text, /existing copies are retained/);
  assert.match(text, /program has been updated/);
});

test("unavailable capacity does not invent numeric availability", async () => {
  const text = await show({ status: "verified_remote", capacity: { status: "unavailable" } });
  assert.match(text, /Backup capacity is unavailable/);
  assert.doesNotMatch(text, /has 0|needs 0/);
});

test("admitted backups can still disclose their measured post-backup space warning", async () => {
  const text = await show({ status: "verified_remote", capacity: { status: "ready", projected_destination_pressure: "warning", projected_destination_available_bytes: 2 * 1024 ** 3 } });
  assert.match(text, /There is enough space for this backup/);
  assert.match(text, /expected to remain afterward/);
  assert.doesNotMatch(text, /waiting for space/);
});

test("an inactive managed service explains a pending backup even when a previous copy is verified", async () => {
  const text = await show({status:"verified_remote", capacity:{current_source_covered:false},
    backup_run:{phase:"retry_pending", error_code:"checkpoint_service_not_running", next_retry_at_ts:1}});
  assert.match(text,/managed service was inactive/);
  assert.match(text,/automatic retry is due/);
  assert.match(text,/current backup run has not completed/);
  assert.doesNotMatch(text,/program has been updated/);
  const exhausted = await show({status:"verified",backup_run:{phase:"attention",
    notice_key:"backup.attention_required",error_code:"checkpoint_service_not_running"}});
  assert.match(exhausted,/managed service was inactive/);
  assert.doesNotMatch(exhausted,/recovery key/);
});

test("completed runs never present old retry times as upcoming", async () => {
  const text = await show({status:"verified",backup_run:{phase:"complete",next_retry_at_ts:4102444800}});
  assert.doesNotMatch(text,/automatic retry/);
  const pending = await show({status:"verified",backup_run:{phase:"deferred",next_retry_at_ts:4102444800}});
  assert.match(pending,/Next automatic retry/);
});

test("low headroom prompts early review without blocking an admitted backup", async () => {
  const text = await show({status:"verified",capacity:{status:"ready",source_available_bytes:3*1024**3,reserve_bytes:2*1024**3}});
  assert(text.includes("Review build caches"));
  assert(text.includes("passed verification"));
});
