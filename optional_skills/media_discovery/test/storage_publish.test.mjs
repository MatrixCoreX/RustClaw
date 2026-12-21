import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { readRecords, rebuildExports } from "../src/storage.mjs";

const run = promisify(execFile);

test("independent processes keep all unique records and publish shared records once", async t => {
  const root = await fs.mkdtemp(path.join(os.tmpdir(), "discovery-publication-"));
  t.after(() => fs.rm(root, { recursive: true, force: true }));
  const storage = new URL("../src/storage.mjs", import.meta.url);
  const worker = `
    import { commitPageRecords } from ${JSON.stringify(storage.href)};
    const [, root, worker] = process.argv;
    const video = dedup_key => ({ kind: "video", platform: "douyin", dedup_key });
    for (let n = 0; n < 6; n++) {
      await commitPageRecords(root, [video("shared-" + n), video(worker + "-" + n)], null, { exportCsv: false });
    }
  `;
  const results = await Promise.allSettled([0, 1, 2, 3].map(id =>
    run(process.execPath, ["--input-type=module", "-e", worker, root, String(id)], { timeout: 30000 })));
  for (const result of results) if (result.status === "rejected") throw result.reason;
  const records = await readRecords(root);
  assert.equal(new Set(records.map(item => item.dedup_key)).size, 30);
  assert.deepEqual(records.map(item => item.global_sequence), Array.from({ length: 30 }, (_, n) => n + 1));
  assert.equal((await rebuildExports(root)).videoCount, 30);
});
