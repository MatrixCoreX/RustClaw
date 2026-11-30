import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { HostSystemSummaryPanel } from "../components/HostSystemSummaryPanel";
import { hostSystemSummaryFixture as fixture } from "../../test/fixtures/host-system";
import type { HostCapacitySummary, HostSystemSummary } from "../types/api";

const full: HostCapacitySummary = { total_bytes: 10_000, available_bytes: 100, available_ratio: 0.01 };
const unknown: HostCapacitySummary = { total_bytes: null, available_bytes: null, available_ratio: null };
function render(summary: HostSystemSummary) {
  let refreshes = 0;
  const html = renderToStaticMarkup(React.createElement(HostSystemSummaryPanel, {
    apiBase: "https://console.example.test", summary, loading: false, errorCode: null,
    t: (_zh, en) => en, onRefresh: () => { refreshes += 1; },
  }));
  assert.equal(refreshes, 0, "rendering a storage hint must not start work");
  assert.match(html, /lg:grid-cols-4/);
  return html;
}

test("a full system volume is visible even when the data volume has space", () => {
  const html = render({ ...fixture, system_storage: full });
  assert.match(html, /Data storage/);
  assert.match(html, /System volume:/);
  assert.match(html, /The system volume is nearly full/);
  assert.match(html, />Ignore<\/button>/);
  assert.doesNotMatch(html, /The data volume is nearly full/);
  assert.match(html, /Memory available/);
  assert.doesNotMatch(html, /Resources available/);
});

test("data and system warnings remain independent, including unknown measurements", () => {
  const dataOnly = render({ ...fixture, storage: full, system_storage: fixture.storage });
  assert.match(dataOnly, /The data volume is nearly full/);
  assert.match(dataOnly, />Ignore<\/button>/);
  const both = render({ ...fixture, storage: full, system_storage: full });
  assert.match(both, /Data and system volumes are nearly full/);
  assert.match(both, />Ignore<\/button>/);
  const html = render({ ...fixture, system_storage: unknown });
  assert.doesNotMatch(html, /nearly full/);
  assert.match(html, /System volume: -- available/);
});

test("older servers do not acquire invented system-disk measurements or warnings", () => {
  const html = render(fixture);
  assert.match(html, /Data storage/);
  assert.doesNotMatch(html, /System volume:|nearly full|>Ignore<\/button>/);
});

test("ignoring the volume warning leaves the system information and refresh button available", async () => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  let renderer: ReactTestRenderer | undefined;
  let refreshes = 0;
  try {
    await act(async () => { renderer = create(<HostSystemSummaryPanel
      apiBase="https://console.example.test" summary={{ ...fixture, storage: full, system_storage: full }}
      loading={false} errorCode={null} t={(_zh, en) => en} onRefresh={() => { refreshes += 1; }} />); });
    const ignore = renderer!.root.findAllByType("button").find(button => button.children.includes("Ignore"));
    assert.ok(ignore);
    await act(async () => { ignore.props.onClick(); });
    const html = JSON.stringify(renderer!.toJSON());
    assert.doesNotMatch(html, /nearly full|Ignore/);
    assert.match(html, /System information/);
    const refresh = renderer!.root.findByType("button");
    await act(async () => { refresh.props.onClick(); });
    assert.equal(refreshes, 1);
  } finally {
    await act(async () => { renderer?.unmount(); });
  }
});
