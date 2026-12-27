import assert from "node:assert/strict";
import test from "node:test";
import { renderToStaticMarkup } from "react-dom/server";
import { OperationsAdvice, type Causes } from "../components/OperationsAdvice";

test("only present activity categories are shown with localized next steps", () => {
  const show = (causes?: Causes, language = 0) => renderToStaticMarkup(
    <OperationsAdvice causes={causes} t={(zh, en) => language ? en : zh} />
  );
  assert.equal(show(), "");
  assert.equal(show({ provider: 0, unknown: -1 }), "");
  const output = show({ waiting: 2, verification: 1 });
  assert.match(output, /自动再试/);
  assert.match(output, /原始资料/);
  assert.doesNotMatch(output, /模型服务受限/);
  assert.match(show({ provider: 3 }, 1), /quota/);
  assert.match(show({ unknown: 2 }, 1), /before retrying/);
});
