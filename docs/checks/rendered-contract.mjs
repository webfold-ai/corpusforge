// Contract of the rendered export, adapted from webfold-website's
// docs-site/checks/rendered-contract.mjs. The website's version is bound to its
// SaaS OpenAPI receipt; each product site is checked against its own facts:
// every sitemap page renders with a heading and real body text, has its
// Markdown twin, and every internal link resolves. When the site publishes an
// OpenAPI document, the generated operation pages must equal its operation
// count.
import assert from "node:assert/strict";

const PLACEHOLDERS = [/\[confirm\]/i, /\bTODO\b/, /\bLorem ipsum\b/i, /\bTBD\b/];

export function countOperations(yaml) {
  let path = null;
  let count = 0;
  for (const line of yaml.split("\n")) {
    const p = line.match(/^ {2}(\/\S*):\s*$/);
    if (p) { path = p[1]; continue; }
    if (!path) continue;
    if (/^ {0,2}\S/.test(line) && !/^ {2}\//.test(line)) path = null;
    if (/^ {4}(get|post|put|patch|delete|head|options):\s*$/i.test(line)) count += 1;
  }
  return count;
}

const text = (html) => html
  .replace(/<script\b[\s\S]*?<\/script>/gi, " ")
  .replace(/<style\b[\s\S]*?<\/style>/gi, " ")
  .replace(/<[^>]+>/g, " ")
  .replace(/&[a-z#0-9]+;/gi, " ")
  .replace(/\s+/g, " ")
  .trim();

export function readPage(html) {
  const h1 = html.match(/<h1\b[^>]*>([\s\S]*?)<\/h1>/i)?.[1] ?? "";
  const main = html.match(/<main\b[^>]*>([\s\S]*?)<\/main>/i)?.[1] ?? html;
  const title = html.match(/<title\b[^>]*>([\s\S]*?)<\/title>/i)?.[1] ?? "";
  const description = html.match(/<meta\s+name="description"\s+content="([^"]*)"/i)?.[1] ?? "";
  const links = [...html.matchAll(/<a\b[^>]*href="([^"]+)"/gi)].map((m) => m[1]);
  return { h1: text(h1), main: text(main), title: text(title), description, links };
}

/** Problems with one rendered page. `twinExists` says whether its Markdown twin is in the export. */
export function findPageProblems({ route, html, twinExists }) {
  const page = readPage(html);
  const problems = [];
  if (!page.h1) problems.push(`${route}: no <h1>`);
  if (!page.title) problems.push(`${route}: no <title>`);
  if (!page.description) problems.push(`${route}: no meta description`);
  if (page.main.length < 40) problems.push(`${route}: main text is ${page.main.length} characters (blank section?)`);
  for (const pattern of PLACEHOLDERS) if (pattern.test(page.main)) problems.push(`${route}: placeholder text ${pattern}`);
  if (!twinExists) problems.push(`${route}: no Markdown twin`);
  return problems;
}

/** Internal links of a page that do not resolve in the export. `exists(path)` answers for a decoded "/x/y" path. */
export function findBrokenLinks({ route, html, exists }) {
  const broken = [];
  for (const href of readPage(html).links) {
    if (!href.startsWith("/") || href.startsWith("//")) continue;
    const path = decodeURIComponent(href.split(/[?#]/)[0]);
    if (!exists(path)) broken.push(`${route}: ${href}`);
  }
  return broken;
}

export function assertApiPageCount(operations, pages) {
  assert.equal(pages, operations, `OpenAPI has ${operations} operations but the site rendered ${pages} reference pages`);
}
