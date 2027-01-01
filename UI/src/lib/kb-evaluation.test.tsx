import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { KbEvaluationPanel } from "../components/KbEvaluationPanel";

test("saved checks above the batch size survive editing without running extra tasks", async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const questions = Array.from({length: 11}, (_, id) => ({
    id: String(id), question: "question " + id, expected: "notes",
  }));
  const prior = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  let stored = JSON.stringify(questions);
  Object.defineProperty(globalThis, "localStorage", {configurable: true, value: {
    getItem: () => stored,
    setItem: (_key: string, text: string) => { stored = text; },
  }});
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(<KbEvaluationPanel namespace="local" scope="owner"
      apiFetch={async () => { throw new Error("unexpected task"); }} identity={{}} t={(_, en) => en}/>); });
    const button = (name: string) => view.root.findAllByType("button").find(b => b.children[0] === name)!;
    assert.equal(view.root.findAllByType("input").length, 22);
    assert.equal(button("Run checks").props.disabled, true);
    await act(async () => { view.root.findAllByType("input")[0].props.onChange({target:{value:"edited"}}); });
    await act(async () => { button("Save questions").props.onClick(); });
    questions[0].question = "edited";
    assert.deepEqual(JSON.parse(stored), questions);
    await act(async () => { button("Remove").props.onClick(); });
    assert.equal(button("Run checks").props.disabled, false);
  } finally {
    await act(async () => view?.unmount());
    if (prior) Object.defineProperty(globalThis, "localStorage", prior);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});
