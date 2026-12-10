import assert from "node:assert/strict";
import { test } from "node:test";

import { findIndexDrift, linksOf, ORIGIN, routeOf, sitemapRoutes } from "./llms-index.mjs";

const sitemap = `<urlset><url><loc>${ORIGIN}/</loc></url><url><loc>${ORIGIN}/getting-started/quickstart/</loc></url></urlset>`;

test("routeOf normalises twins and trailing slashes", () => {
  assert.equal(routeOf(`${ORIGIN}/getting-started/quickstart/`), "/getting-started/quickstart/");
  assert.equal(routeOf(`${ORIGIN}/getting-started/quickstart.md`), "/getting-started/quickstart/");
  assert.equal(routeOf(`${ORIGIN}/index.md`), "/");
  assert.equal(routeOf("https://example.com/x"), null);
});

test("sitemapRoutes reads every loc", () => {
  assert.deepEqual(sitemapRoutes(sitemap), ["/", "/getting-started/quickstart/"]);
});

test("linksOf reads Markdown links only", () => {
  assert.deepEqual(linksOf(`- [A](${ORIGIN}/a/)\n- [B](${ORIGIN}/b.md)`), [`${ORIGIN}/a/`, `${ORIGIN}/b.md`]);
});

test("a complete index has no drift", () => {
  const files = { [`${ORIGIN}/llms.txt`]: `- [Home](${ORIGIN}/)\n- [Quickstart](${ORIGIN}/getting-started/quickstart.md)` };
  assert.deepEqual(findIndexDrift({ sitemapXml: sitemap, files }), []);
});

test("a missing page is drift", () => {
  const files = { [`${ORIGIN}/llms.txt`]: `- [Home](${ORIGIN}/)` };
  const problems = findIndexDrift({ sitemapXml: sitemap, files });
  assert.equal(problems.length, 1);
  assert.match(problems[0], /quickstart/);
});

test("a nested index reaches its pages", () => {
  const files = {
    [`${ORIGIN}/llms.txt`]: `- [Home](${ORIGIN}/)\n- [All docs](${ORIGIN}/docs/llms.txt)`,
    [`${ORIGIN}/docs/llms.txt`]: `- [Quickstart](${ORIGIN}/getting-started/quickstart/)`,
  };
  assert.deepEqual(findIndexDrift({ sitemapXml: sitemap, files }), []);
});
