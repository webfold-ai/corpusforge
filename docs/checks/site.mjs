// Per-site facts the copied checks read. Adapted from webfold-website's
// docs-site checks, which hard-code the website's origin and contract.
export const site = {
  origin: process.env.DOCS_ORIGIN || "https://corpusforge.docs.webfold.ai",
  name: "corpusforge",
  // corpusforge has a CLI, not an HTTP contract.
  openapi: null,
  apiRoute: null,
  // One deep page a render check opens besides the index.
  deepPage: "/pipeline/overview",
};
