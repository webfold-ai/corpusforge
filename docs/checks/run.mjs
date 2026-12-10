// Runs the copied checks over the built export. Exits non-zero on any problem.
// Usage: node checks/run.mjs   (after `blume build`; DOCS_DIST overrides dist/)
import assert from "node:assert/strict";
import { readFile, readdir } from "node:fs/promises";
import { join } from "node:path";

import { site } from "./site.mjs";
import { assertIndexClean, findIndexDrift, ORIGIN, routeOf } from "./llms-index.mjs";
import { findBrokenTableRows } from "./markdown-tables.mjs";
import { assertApiPageCount, countOperations, findBrokenLinks, findPageProblems } from "./rendered-contract.mjs";

const DIST = process.env.DOCS_DIST || "dist";

async function walk(dir, base = "") {
  const files = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const rel = base ? `${base}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...(await walk(join(dir, entry.name), rel)));
    else files.push(rel);
  }
  return files;
}

const all = await walk(DIST);
const fileSet = new Set(all);
const exists = (path) => {
  const rel = path.replace(/^\/+/, "");
  if (!rel) return fileSet.has("index.html");
  if (fileSet.has(rel)) return true;
  const index = rel.endsWith("/") ? `${rel}index.html` : `${rel}/index.html`;
  return fileSet.has(index);
};
const read = (rel) => readFile(join(DIST, rel), "utf8");

// --- llms.txt index ---------------------------------------------------------
const sitemapXml = await read("sitemap.xml");
const indexFiles = {};
for (const rel of all.filter((file) => file === "llms.txt" || file.endsWith("/llms.txt"))) {
  indexFiles[`${ORIGIN}/${rel}`] = await read(rel);
}
assertIndexClean(findIndexDrift({ sitemapXml, files: indexFiles }));

// --- rendered pages ---------------------------------------------------------
const routes = [...sitemapXml.matchAll(/<loc>\s*([^<\s]+)\s*<\/loc>/g)].map((m) => routeOf(m[1].trim()));
// Blume names a twin after the page file: /configuration/ -> configuration.md.
const twinOf = (route) => (route === "/" ? "index.md" : `${route.replace(/\/$/, "").slice(1)}.md`);
const pageProblems = [];
const brokenLinks = [];
for (const route of routes) {
  const html = await read(route === "/" ? "index.html" : `${route.slice(1)}index.html`);
  const twinExists = fileSet.has(twinOf(route));
  pageProblems.push(...findPageProblems({ route, html, twinExists }));
  brokenLinks.push(...findBrokenLinks({ route, html, exists }));
}
assert.equal(pageProblems.length, 0, `Rendered contract:\n- ${pageProblems.join("\n- ")}`);
assert.equal(brokenLinks.length, 0, `Broken internal links:\n- ${brokenLinks.join("\n- ")}`);

// --- Markdown twins ---------------------------------------------------------
const tableProblems = [];
for (const rel of all.filter((file) => file.endsWith(".md"))) {
  for (const problem of findBrokenTableRows(await read(rel))) tableProblems.push(`${rel}:${problem.line} expected ${problem.expected} cells, found ${problem.found}`);
}
assert.equal(tableProblems.length, 0, `Broken Markdown tables:\n- ${tableProblems.join("\n- ")}`);

// --- OpenAPI page count -----------------------------------------------------
let apiLine = "";
if (site.openapi) {
  const yaml = await readFile(site.openapi, "utf8");
  const operations = countOperations(yaml);
  const prefix = `${site.apiRoute.slice(1)}/`;
  const pages = all.filter((file) => file.startsWith(prefix) && file.endsWith("index.html") && file !== `${prefix}index.html`).length;
  assertApiPageCount(operations, pages);
  apiLine = `, ${operations} OpenAPI operations = ${pages} reference pages`;
}

console.log(`Docs contract: ${routes.length} rendered pages, ${all.filter((f) => f.endsWith(".md")).length} Markdown twins, ${Object.keys(indexFiles).length} llms.txt file(s), 0 broken links, 0 broken table rows${apiLine}.`);
