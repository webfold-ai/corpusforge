import assert from "node:assert/strict";
import { test } from "node:test";

import { assertApiPageCount, countOperations, findBrokenLinks, findPageProblems, readPage } from "./rendered-contract.mjs";

const page = (body, extra = "") => `<!doctype html><html><head><title>Page</title><meta name="description" content="A page">${extra}</head><body><main><h1>Heading</h1>${body}</main></body></html>`;

test("countOperations counts methods under paths", () => {
  const yaml = `openapi: 3.1.0\npaths:\n  /healthz:\n    get:\n      operationId: healthz\n  /redact:\n    post:\n      operationId: redact\n`;
  assert.equal(countOperations(yaml), 2);
});

test("a complete page has no problems", () => {
  assert.deepEqual(findPageProblems({ route: "/a/", html: page("<p>Enough body text to be a real section, not a stub.</p>"), twinExists: true }), []);
});

test("a blank page is reported", () => {
  const problems = findPageProblems({ route: "/a/", html: page(""), twinExists: false });
  assert.ok(problems.some((p) => /blank section/.test(p)));
  assert.ok(problems.some((p) => /Markdown twin/.test(p)));
});

test("a placeholder is reported", () => {
  const problems = findPageProblems({ route: "/a/", html: page("<p>This section is a placeholder [confirm] and should not ship.</p>"), twinExists: true });
  assert.ok(problems.some((p) => /placeholder/.test(p)));
});

test("broken internal links are reported and external ones ignored", () => {
  const html = page(`<a href="/missing/">x</a><a href="https://example.com/">y</a><a href="/here/">z</a>`);
  const broken = findBrokenLinks({ route: "/a/", html, exists: (p) => p === "/here/" });
  assert.deepEqual(broken, ["/a/: /missing/"]);
});

test("readPage extracts the heading and metadata", () => {
  const result = readPage(page("<p>body</p>"));
  assert.equal(result.h1, "Heading");
  assert.equal(result.title, "Page");
  assert.equal(result.description, "A page");
});

test("the API page count must equal the operation count", () => {
  assertApiPageCount(2, 2);
  assert.throws(() => assertApiPageCount(2, 1), /2 operations but the site rendered 1/);
});
