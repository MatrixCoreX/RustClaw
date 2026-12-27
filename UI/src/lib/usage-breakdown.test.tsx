import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { UsageBreakdown } from "../components/UsageBreakdown";
import { OperationsAdvice } from "../components/OperationsAdvice";

const usage = { input: 1000, measured: 4, calls: 5, plan_input: 500, verifier_input: 300, repair_input: 50, cached_input: 250, cache_measured: 2 };
const zh = (a: string, _b: string) => a;
const en = (_a: string, b: string) => b;
test("the stage totals partition measured input and cache data is reported separately", () => {
  const text = renderToStaticMarkup(<UsageBreakdown usage={usage} t={zh} />);
  assert.match(text,/500 · 50.0%/);
  assert.match(text,/150 · 15.0%/);
  assert.match(text,/250 · 提供缓存数据的请求 2 \/ 5/);
  assert.match(text,/只统计有输入用量记录/);
  assert.match(renderToStaticMarkup(<OperationsAdvice week causes={{ execution:2 }} t={en} />),/past 7 days/);
});
test("absent, invalid or inconsistent data is not counted as zero usage", () => {
  for (const patch of [{input:0}, {measured:0}, {plan_input:undefined}, {repair_input:-1}, {verifier_input:1000}]) {
    assert.equal(renderToStaticMarkup(<UsageBreakdown usage={{...usage,...patch}} t={en} />),"");
  }
  assert.doesNotMatch(renderToStaticMarkup(<UsageBreakdown usage={{...usage,cache_measured:0}} t={en} />),/Cached input/);
});
