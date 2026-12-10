// Render the built export in Chromium and assert the index and one deep page
// are real pages: a visible heading, body text, and computed styles. Adapted
// from the approach of webfold-website's render script (serve the export, open
// it at desktop and mobile viewports, keep a screenshot for each).
//
// Not part of the Pages build: it needs Playwright and a browser. Run it after
// `blume build` with:  python3 -m http.server 4173 --directory dist &  node checks/render.mjs
import { mkdir } from "node:fs/promises";
import { chromium } from "playwright";

import { site } from "./site.mjs";

const origin = process.env.DOCS_CHECK_ORIGIN || "http://127.0.0.1:4173";
const pages = [["index", "/"], ["deep", site.deepPage]];
const browser = await chromium.launch({ args: ["--no-sandbox"] });
try {
  await mkdir("docs-check-results", { recursive: true });
  for (const [device, viewport] of [["desktop", { width: 1440, height: 900 }], ["mobile", { width: 390, height: 844 }]]) {
    const page = await browser.newPage({ viewport });
    for (const [name, path] of pages) {
      const response = await page.goto(origin + path, { waitUntil: "domcontentloaded" });
      if (response?.status() !== 200) throw new Error(`${device} ${path} returned ${response?.status()}`);
      await page.locator("h1").first().waitFor({ state: "visible" });
      const measured = await page.evaluate(() => {
        const style = getComputedStyle(document.body);
        const main = document.querySelector("main");
        return {
          heading: document.querySelector("h1")?.textContent?.trim() || "",
          bodyChars: (main?.innerText || "").trim().length,
          color: style.color,
          background: style.backgroundColor,
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth,
        };
      });
      if (!measured.heading) throw new Error(`${device} ${path}: no visible h1`);
      if (measured.bodyChars < 40) throw new Error(`${device} ${path}: main text is ${measured.bodyChars} characters`);
      if (measured.color === "rgba(0, 0, 0, 0)" || measured.background === "rgba(0, 0, 0, 0)") throw new Error(`${device} ${path}: no computed colours`);
      if (measured.overflow) throw new Error(`${device} ${path}: horizontal overflow`);
      await page.screenshot({ path: `docs-check-results/${device}-${name}.png`, fullPage: true });
      console.log(`${device} ${path} h1="${measured.heading}" bodyChars=${measured.bodyChars} color=${measured.color} background=${measured.background}`);
    }
    await page.close();
  }
} finally {
  await browser.close();
}
