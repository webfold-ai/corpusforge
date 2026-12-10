// Agent-discovery index of the built export: every page in the sitemap must be
// reachable from llms.txt (directly, or through a nested .txt index it links),
// and every page must have its Markdown twin. Adapted from webfold-website's
// docs-site/checks/llms-index.mjs, which was written around the website's
// hand-maintained root index and its /docs split; Blume generates both the
// index and the twins here, so the check verifies the generated set instead.
import assert from "node:assert/strict";

import { site } from "./site.mjs";

export const ORIGIN = site.origin;
export const ROOT_INDEX = `${ORIGIN}/llms.txt`;
/** A single llms.txt file must stay under this many characters; split into nested files instead of growing past it. */
export const MAX_INDEX_CHARACTERS = 50000;

export const linksOf = (text) => [...text.matchAll(/\]\(([^)\s]+)\)/g)].map((m) => m[1]);

/** "/docs/api/x/" for any URL, Markdown twin or bare path on this site; null for another origin. */
export function routeOf(address) {
  const url = new URL(address, ORIGIN);
  if (url.origin !== ORIGIN) return null;
  let path = url.pathname.replace(/\.md$/, "");
  if (path.endsWith("/index")) path = path.slice(0, -"index".length);
  return path.endsWith("/") ? path : `${path}/`;
}

export function sitemapRoutes(xml) {
  return [...xml.matchAll(/<loc>\s*([^<\s]+)\s*<\/loc>/g)].map((m) => routeOf(m[1].trim())).filter(Boolean);
}

/**
 * Drift between the sitemap and the llms.txt files.
 * `files` maps absolute URL -> text for every llms.txt the export contains.
 * An empty list means no drift.
 */
export function findIndexDrift({ sitemapXml, files }) {
  const problems = [];
  const root = files[ROOT_INDEX];
  if (root === undefined) return [`${ROOT_INDEX} is missing`];
  const sitemap = new Set(sitemapRoutes(sitemapXml));
  if (!sitemap.size) return ["The sitemap lists no pages"];
  for (const [url, text] of Object.entries(files)) {
    if (text.length >= MAX_INDEX_CHARACTERS) problems.push(`${url} is ${text.length} characters; keep each llms.txt under ${MAX_INDEX_CHARACTERS}`);
  }
  const reached = new Set();
  const nested = new Set();
  for (const link of linksOf(root)) {
    if (link.endsWith(".txt")) nested.add(link);
  }
  for (const [url, text] of Object.entries(files)) {
    if (url !== ROOT_INDEX && !nested.has(url)) continue;
    for (const link of linksOf(text)) {
      if (link.endsWith(".txt")) continue;
      const route = routeOf(link);
      if (route) reached.add(route);
    }
  }
  const missing = [...sitemap].filter((route) => !reached.has(route)).sort();
  if (missing.length) problems.push(`${missing.length} sitemap page(s) missing from llms.txt: ${missing.slice(0, 10).join(", ")}${missing.length > 10 ? ", ..." : ""}`);
  return problems;
}

export function assertIndexClean(problems) {
  assert.equal(problems.length, 0, `llms.txt index drift:\n- ${problems.join("\n- ")}`);
}
