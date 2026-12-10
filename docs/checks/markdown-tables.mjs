// A GFM table cell ends at every unescaped "|", even inside backticks, so a usage line such as
// `<url|file>` must be written `<url\|file>` in a Markdown table. This finds table rows whose cell
// count differs from their header row, i.e. rows that a Markdown reader would split or truncate.
// Copied unchanged from webfold-website docs-site/checks/markdown-tables.mjs.
const cells = (line) => {
  const row = line.trim().replace(/^\|/, "").replace(/(?<!\\)\|$/, "");
  return row.split(/(?<!\\)\|/).length;
};

export function findBrokenTableRows(markdown) {
  const problems = [];
  let fence = null;
  let width = 0;
  let previous = "";
  for (const [index, line] of markdown.split("\n").entries()) {
    const marker = line.match(/^\s{0,3}(`{3,}|~{3,})/);
    if (marker) { fence = fence ? (marker[1][0] === fence[0] && marker[1].length >= fence.length ? null : fence) : marker[1]; previous = ""; width = 0; continue; }
    if (fence) continue;
    if (/^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)*\|?\s*$/.test(line) && previous.includes("|")) { width = cells(previous); continue; }
    if (width && line.trim().startsWith("|")) { if (cells(line) !== width) problems.push({ line: index + 1, expected: width, found: cells(line) }); }
    else width = 0;
    previous = line;
  }
  return problems;
}
