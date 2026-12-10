import assert from "node:assert/strict";
import { test } from "node:test";

import { findBrokenTableRows } from "./markdown-tables.mjs";

test("a well-formed table has no problems", () => {
  const md = "| a | b |\n|---|---|\n| 1 | 2 |\n";
  assert.deepEqual(findBrokenTableRows(md), []);
});

test("an unescaped pipe inside backticks widens the row", () => {
  const md = "| cmd | note |\n|---|---|\n| `foo <a|b>` | x |\n";
  assert.deepEqual(findBrokenTableRows(md), [{ line: 3, expected: 2, found: 3 }]);
});

test("an escaped pipe is one cell", () => {
  const md = "| cmd | note |\n|---|---|\n| `foo <a\\|b>` | x |\n";
  assert.deepEqual(findBrokenTableRows(md), []);
});

test("tables inside fenced code are ignored", () => {
  const md = "```\n| a | b |\n|---|---|\n| 1 |\n```\n";
  assert.deepEqual(findBrokenTableRows(md), []);
});
