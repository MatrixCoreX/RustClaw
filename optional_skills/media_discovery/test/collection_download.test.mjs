import assert from "node:assert/strict";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { collectionDownloadPolicy } from "../src/collection_download.mjs";

const owner = "9223372036854775701";
const share = "https://www.tiktok.com/@fixture/video/7384380012345678901";
const runId = "run_00000000-0000-4000-8000-000000000001";

test("download policy includes only owned saved posts and deduplicates a gallery", () => {
  const record = { platform: "tiktok", source_page_url: share, run_id: runId, owner_user_id: owner };
  const policy = collectionDownloadPolicy([
    { ...record, owner_user_id: "321" },
    { ...record, run_id: "old-run" },
    { ...record, source_page_url: "https://example.invalid/not-a-post" },
    record,
    { ...record, image_sequence: 2 },
  ], [runId], owner);
  assert.equal(policy.activation_requirement, "required");
  assert.equal(policy.require_exact_args, true);
  assert.equal(policy.steps[0].capability, "media_download.download_collection");
  assert.deepEqual(policy.steps[0].input_value, [
    { platform: "tiktok", share, run_id: runId, item_id: "tiktok:7384380012345678901" },
  ]);
});

test("one-shot the agent explicitly requests downloading only for the saved batch", async t => {
  const { handleRequest } = await import("../src/main.mjs");
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "collection-download-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const context = { skill_storage: { storage_kind: "directory", directory_path: root } };
  const call = (args, runtime) => handleRequest({ request_id: "download-fixture", args, context, user_id: owner }, runtime);
  const runtime = { collectPlatform: async ({ onPage }) => {
    await onPage({ records: [{ platform: "tiktok", kind: "video", video_page_url: share,
      dedup_key: "fixture", title: "fixture", image_sequence: 1, discovered_at: "2026-11-29T00:00:00Z" }] });
  } };
  const tooLarge = await call({ action: "run_once", platform: "tiktok", max_items_per_run: 21, download_originals: true });
  assert.equal(tooLarge.extra.error_code, "collection_download_limit_exceeded");
  const result = await call({ action: "run_once", platform: "tiktok", max_items_per_run: 1, download_originals: true }, runtime);
  assert.equal(result.status, "ok", JSON.stringify(result));
  assert.equal(result.extra.download_request.eligible_count, 1);
  assert.equal(result.extra.content_bundle.followup_policy.steps[0].input_value[0].share, share);
  const ordinary = await call({ action: "run_once", platform: "tiktok", max_items_per_run: 1 }, runtime);
  assert.equal(ordinary.extra.content_bundle, undefined);
  assert.equal(ordinary.extra.download_request, undefined);
});
