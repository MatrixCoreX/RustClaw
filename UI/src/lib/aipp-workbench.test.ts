import assert from "node:assert/strict";
import { test } from "node:test";
import { readWorkbenchPresentation } from "../components/AippWorkbenchResult";

test("reads the last valid result envelope and rejects malformed table rows", () => {
  const envelope = JSON.stringify({
    summary: "Observed quote",
    columns: ["Name", "Price"],
    rows: [["Example", 5], ["Missing price"], ["Invalid", { unknown: true }]],
  });
  assert.deepEqual(readWorkbenchPresentation("Result follows\n" + "\x60\x60\x60json\n" + envelope + "\n\x60\x60\x60"), {
    summary: "Observed quote", columns: ["Name", "Price"], rows: [["Example", 5]], sections: undefined,
  });
  assert.equal(readWorkbenchPresentation("ordinary text"), null);
  assert.equal(readWorkbenchPresentation("null"), null);
});

test("rejects unstructured copy sections", () => {
  assert.deepEqual(readWorkbenchPresentation(JSON.stringify({
    sections: [{ title: "Opening", excerpt: "An exact line", analysis: "Introduces a topic" }, { title: "Broken" }],
  }))?.sections, [{ title: "Opening", excerpt: "An exact line", analysis: "Introduces a topic" }]);
});
