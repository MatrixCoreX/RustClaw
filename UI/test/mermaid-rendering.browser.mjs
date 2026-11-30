import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";
import { guardFixtureRequests } from "./helpers/fixture-network.mjs";
import { isolatedUiServer } from "./helpers/isolated-ui-server.mjs";

const server = await isolatedUiServer(fileURLToPath(new URL("../", import.meta.url)));
let browser;
try {
  browser = await chromium.launch({ headless: true });
  const page = await browser.newPage({ serviceWorkers: "block" });
  await guardFixtureRequests(page, server.base);
  const fixtureUrl = server.base + "/test/mermaid-rendering";
  await page.route(fixtureUrl, route => route.fulfill({
    contentType: "text/html",
    body: "<!doctype html><title>Diagram rendering fixture</title>",
  }));
  await page.goto(fixtureUrl);

  const output = await page.evaluate(async () => {
    const { renderMermaid, readDiagramSize } = await import("/src/lib/mermaid-viewer.ts");
    const { svg } = await renderMermaid(
      "fixture-diagram",
      'flowchart LR\nStart["Start here"] --> Result["$$x^2$$"]',
      "neutral",
    );
    const diagram = new DOMParser().parseFromString(svg, "image/svg+xml");
    return {
      label: diagram.documentElement.textContent.includes("Start here"),
      formula: diagram.querySelector(".katex")?.textContent.includes("x") ?? false,
      size: readDiagramSize(svg),
    };
  });

  assert.ok(output.label, "Mermaid renders the plain flowchart label");
  assert.ok(output.formula, "Mermaid renders the formula through KaTeX");
  assert.ok(output.size?.width > 0 && output.size?.height > 0, "The SVG viewer can size the diagram");
} finally {
  await browser?.close();
  await server.close();
}
