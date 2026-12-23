// Parse tracked Mermaid sources with the same dependency as the learning pages.
import { chromium } from "playwright";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const diagrams = JSON.parse(readFileSync(process.argv[2], "utf8"));
if (!diagrams.length) throw new Error("No guide diagrams found");
const browser = await chromium.launch({ headless: true, channel: process.env.GUIDE_CHROME_CHANNEL || undefined });
try {
  const page = await browser.newPage({ serviceWorkers: "block" });
  await page.route("**/*", route => route.abort());
  await page.addScriptTag({ path: fileURLToPath(new URL("../node_modules/mermaid/dist/mermaid.min.js", import.meta.url)) });
  const errors = await page.evaluate(async sources => {
    window.mermaid.initialize({ startOnLoad: false, securityLevel: "strict" });
    const failures = [];
    for (const {path, line, source} of sources) {
      try { await window.mermaid.parse(source); }
      catch (err) { failures.push(`${path}:${line} ${String(err).slice(0, 240)}`); }
    }
    return failures;
  }, diagrams);
  if (errors.length) throw new Error(errors.join("\n"));
  console.log(`Parsed ${diagrams.length} guide diagrams`);
} finally {
  await browser.close();
}
