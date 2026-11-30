import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, create, type ReactTestRenderer } from "react-test-renderer";
import { DeviceOverviewPanel } from "../components/DeviceOverviewPanel";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

test("device health displays only the device running the connected Agent", async () => {
  const peer = { id: "pi", observed_at: 100, release_tag: "peer-release" };
  const local = { id: "local", observed_at: 100, release_tag: "local-release", runtime_status: "active" };
  let devices = [peer, local];
  const apiFetch = async (path: string) => {
    assert.equal(path, "/v1/system/device-overview");
    return Response.json({ ok: true, data: { devices } });
  };
  let renderer: ReactTestRenderer | undefined;
  try {
    await act(async () => { renderer = create(<DeviceOverviewPanel
      t={zh => zh} apiFetch={apiFetch} requestScope="local-admin" />); });
    const html = () => JSON.stringify(renderer!.toJSON());
    assert.match(html(), /本机/);
    assert.match(html(), /local-release/);
    assert.doesNotMatch(html(), /peer-release/);

    devices = [peer];
    const refresh = renderer!.root.findAllByType("button").find(button => button.children.includes("刷新"));
    assert.ok(refresh);
    await act(async () => { refresh.props.onClick(); });
    assert.match(html(), /暂时无法读取设备状态/);
    assert.doesNotMatch(html(), /peer-release|local-release/);
  } finally {
    await act(async () => { renderer?.unmount(); });
  }
});
