import assert from "node:assert/strict";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { collectionDownloadPolicy, collectionDownloadPosts } from "../src/collection_download.mjs";

const owner = "9223372036854775701";
const share = "https://www.tiktok.com/@fixture/video/7384380012345678901";
const runId = "run_00000000-0000-4000-8000-000000000001";

test("download policy includes only owned saved posts and deduplicates a gallery", () => {
  const record = { platform: "tiktok", source_page_url: share, run_id: runId, owner_user_id: owner };
  const policy = collectionDownloadPolicy(collectionDownloadPosts([
    { ...record, owner_user_id: "321" },
    { ...record, run_id: "old-run" },
    { ...record, source_page_url: "https://example.invalid/not-a-post" },
    record,
    { ...record, image_sequence: 2 },
  ], [runId], owner));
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
  const repeat = await call({ action: "run_once", platform: "tiktok", max_items_per_run: 1, download_originals: true }, runtime);
  assert.equal(repeat.status, "ok", JSON.stringify(repeat));
  assert.equal(repeat.extra.run.counts.duplicates, 1);
  assert.equal(repeat.extra.run.capture_summary.records_saved, 0);
  assert.equal(repeat.extra.download_request.eligible_count, 1);
  const [post] = repeat.extra.content_bundle.followup_policy.steps[0].input_value;
  assert.equal(post.share, share);
  assert.equal(post.run_id, repeat.extra.run.run_id);
});

test("rendered Kuaishou video is delivered once and the other saved post goes to the downloader", async t => {
  const { handleRequest } = await import("../src/main.mjs");
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "collection-rendered-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const output = path.join(root, "output");
  const mp4 = Buffer.from([0, 0, 0, 16, 0x66, 0x74, 0x79, 0x70, 0x69, 0x73, 0x6f, 0x6d, 0, 0, 0, 0]);
  const source = "https://v2-zj-jscm.kwaicdn.com/fixture.mp4?signature=private-fixture";
  const calls = [];
  const runtime = {
    fetchOriginal: async (url, options) => {
      calls.push(url);
      assert.equal(options.redirect, "error");
      assert.equal(options.headers.Referer, "https://www.kuaishou.com/");
      assert.equal(options.headers.Cookie, undefined);
      return new Response(mp4, { headers: { "content-type": "video/mp4", "content-length": mp4.length } });
    },
    collectPlatform: async ({ config, onPage }) => {
      for (const id of ["fixture001", "fixture002"]) {
        await onPage({
          records: [{ platform: "kuaishou", kind: "video", video_page_url: `https://www.kuaishou.com/short-video/${id}`,
            dedup_key: id, title: id, discovered_at: "2026-11-29T00:00:00Z" }],
          originalMediaUrl: config.capture_original && id === "fixture001" ? source : "https://kwaicdn.com.foreign.invalid/not-a-video.mp4",
        });
      }
    },
  };
  const result = await handleRequest({
    request_id: "rendered-kuaishou-fixture",
    user_id: owner,
    context: { artifact_output_directory: output, skill_storage: { storage_kind: "directory", directory_path: root } },
    args: { action: "run_once", platform: "kuaishou", max_items_per_run: 2, download_originals: true },
  }, runtime);
  assert.equal(result.status, "ok", JSON.stringify(result));
  assert.deepEqual(calls, [source]);
  assert.equal(result.extra.collection_download.requested, 1);
  assert.equal(result.extra.collection_download.items[0].item_id, "kuaishou:fixture001");
  assert.deepEqual(result.extra.model_observation.collection_download, {
    schema_version: 1, part: "rendered", requested: 1, succeeded: 1, failed: 0,
  });
  assert.equal(result.extra.download_request.eligible_count, 2);
  assert.equal(result.extra.content_bundle.followup_policy.steps[0].input_value.length, 1);
  assert.equal(result.extra.content_bundle.followup_policy.steps[0].input_value[0].item_id, "kuaishou:fixture002");
  assert.equal(JSON.stringify(result).includes("private-fixture"), false);
  assert.deepEqual(await fs.readFile(result.extra.artifacts[0].path), mp4);
});

test("a truncated or non-MP4 response leaves no downloaded artifact", async t => {
  const { saveKuaishouRenderedOriginal } = await import("../src/kuaishou_original.mjs");
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "collection-bad-video-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const output = await saveKuaishouRenderedOriginal(root, "kuaishou:fixture123", "https://video.yximgs.com/example.mp4", 1024,
    async () => new Response("not a playable MP4", { headers: { "content-type": "video/mp4" } }));
  assert.equal(output, null);
  assert.deepEqual(await fs.readdir(root), []);
});
