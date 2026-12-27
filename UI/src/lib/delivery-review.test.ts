import assert from "node:assert/strict";
import test from "node:test";
import { recoveryHint, readReviews, reviewKey, reviewVersion, updateReviews } from "./delivery-review";
import { nniWorkerNotices } from "./nni-worker-notices";

test("local delivery reviews are bounded, reversible and reopened after an update", () => {
  const item = {task_id: "example", channel: "wechat", updated_at: 10, action: "review_result" as const};
  assert.equal(reviewKey(""), "");
  assert.notEqual(reviewKey("a"), reviewKey("b"));
  const version = reviewVersion(item);
  const archived = updateReviews([], version, true);
  assert.deepEqual(readReviews(JSON.stringify(archived)), [version]);
  assert.ok(!archived.includes(reviewVersion({...item, updated_at: 11})));
  assert.ok(!archived.includes(reviewVersion({...item, provider_rejected: true})));
  assert.deepEqual(updateReviews(archived, version, false), []);
  assert.deepEqual(readReviews("invalid"), []);
  assert.equal(updateReviews(Array.from({length: 256}, (_,i)=>String(i)), version, true).length, 256);
});

test("background notices distinguish failed checks from recent recovery", () => {
  const worker = { name: "nni_work_poll", alive: true, stalled: false, last_failure_age_seconds: 50, last_success_age_seconds: 3, failure_count: 4 };
  const en = (_zh:string, text:string) => text;
  assert.match(nniWorkerNotices([worker], en)[0].text, /recovered/);
  assert.match(nniWorkerNotices([{...worker, consecutive_failures: 2}], en)[0].text, /failed 2/);
  assert.deepEqual(nniWorkerNotices([{...worker, last_failure_age_seconds: 900}], en), []);
  assert.deepEqual(nniWorkerNotices([{...worker, name:"scheduler"}], en), []);
});

test("retry advice is scoped to an explicitly rejected WeChat task", () => {
  const row = {task_id:"a", channel:"wechat", action:"review_result", updated_at:3, provider_rejected:true, recovery_hint:"review_retry"} as const;
  assert.equal(recoveryHint(row),"review_retry");
  assert.equal(recoveryHint({...row,recovery_hint:"refresh_context"}),"refresh_context");
  assert.equal(recoveryHint({...row,action:"verify_receipt"}),null);
  assert.equal(recoveryHint({...row,provider_rejected:false}),null);
  assert.equal(recoveryHint({...row,channel:"telegram"}),null);
  assert.equal(recoveryHint({...row,recovery_hint:undefined}),null);
  assert.equal(reviewVersion({...row,recovery_hint:undefined}),reviewVersion(row));
});

test("an unavailable retry is distinct from refreshing a conversation", () => {
  const row = {task_id:"a", channel:"wechat", action:"review_result", updated_at:3, provider_rejected:true, recovery_hint:"result_only"} as const;
  assert.equal(recoveryHint(row), "result_only");
  assert.equal(recoveryHint({...row, provider_rejected:false}), null);
  assert.equal(recoveryHint({...row, action:"verify_receipt"}), null);
  assert.equal(reviewVersion(row), reviewVersion({...row, recovery_hint:"review_retry"}));
});
