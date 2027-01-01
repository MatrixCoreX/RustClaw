import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { TaskTemplatesPanel } from "../components/TaskTemplatesPanel";

test("editing retains existing templates and handles reserved variable names and oversized drafts", async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const saved = Array.from({length: 21}, (_, id) => ({
    id: String(id), name: "Task " + id, instruction: "{{constructor}} {{__proto__}}",
  }));
  let stored = JSON.stringify(saved);
  const prior = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {configurable: true, value: {
    getItem: () => stored,
    setItem: (_key: string, text: string) => { stored = text; },
  }});
  const longText = "a".repeat(8000) + "END";
  let draft = "";
  let view!: ReactTestRenderer;
  try {
    await act(async () => { view = create(<TaskTemplatesPanel scope="owner" recentSuccess={longText}
      hasDraft={false} setDraft={text => { draft = text; }} t={(_, en) => en}/>); });
    const button = (name: string) => view.root.findAllByType("button").find(b => b.children[0] === name)!;
    assert.equal(view.root.findAllByType("option").length, 22);
    assert.equal(button("Save template").props.disabled, true);
    await act(async () => { view.root.findByType("select").props.onChange({target:{value:"0"}}); });
    assert.equal(button("Insert into chat").props.disabled, true);
    for (const [index, value] of ["Updated", "one", "two"].entries()) {
      await act(async () => { view.root.findAllByType("input")[index].props.onChange({target:{value}}); });
    }
    await act(async () => { button("Save template").props.onClick(); });
    assert.deepEqual(JSON.parse(stored), [{...saved[0], name:"Updated"}, ...saved.slice(1)]);
    assert.equal(button("Insert into chat").props.disabled, false);
    await act(async () => { button("Insert into chat").props.onClick(); });
    assert.equal(draft, "one two");
    await act(async () => { button("Draft from latest successful task").props.onClick(); });
    assert.equal(view.root.findByType("textarea").props.value, longText);
    assert.equal(button("Insert into chat").props.disabled, true);
    assert.match(JSON.stringify(view.toJSON()), /Shorten the instructions/);
  } finally {
    await act(async () => view?.unmount());
    if (prior) Object.defineProperty(globalThis, "localStorage", prior);
    else Reflect.deleteProperty(globalThis, "localStorage");
  }
});
