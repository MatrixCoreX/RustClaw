import assert from "node:assert/strict";
import test from "node:test";
import { parseWorkflowSteps, formatWorkflowSteps } from "./workflowGraph";

test("workflow graph editor round trips versioned edges and legacy arrays", () => {
  const steps = [{ id: "a" }, { id: "b", depends_on: ["a"], join: "all_settled" }];
  const graph = { version: 2 as const, steps };
  assert.deepEqual(parseWorkflowSteps(formatWorkflowSteps(graph)), graph);
  assert.deepEqual(parseWorkflowSteps(formatWorkflowSteps({ steps })), { steps });
  for (const invalid of [null, {}, { version: 3, steps }, { version: 2, steps, unknown: true }]) {
    assert.throws(() => parseWorkflowSteps(JSON.stringify(invalid)));
  }
});
