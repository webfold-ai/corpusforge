# AU retrievability snapshot on object storage

This is a read-only publication layer, not a new crawler, CRM, ABR register, or replacement for the existing IotaDB corpus. The Rust publisher accepts one NDJSON row per exact AU hostname. The same Rust core runs as WebAssembly at the edge. The Worker handles HTTP/MCP and object I/O only.

## Production data contract

Export observed exact hosts from the existing AU corpus in a single offline pass (do not repeatedly call filtered corpus-list APIs). Canonicalize and deduplicate the chosen observations before export. The input is:

- `{"host":"example.com.au","audit":null}` for an observed host with no comparable verified audit.
- An audited row adds an audit object with `profile`, UTC `observed_at`, `receipt_sha256`, and integer `retrievability`, `seo`, `accessibility` scores, each 0–100. Before export an operator or audit pipeline must verify the actual receipts and common scoring profile; this package validates format and digest references, not the underlying audit evidence. Do not treat the accessibility score as WCAG certification.

Ranking is the equal arithmetic mean of those three scores in basis points, truncated, descending, with ties ordered by exact host. Unranked hosts never receive a score. No name, ABN, contact, raw HTML or other private information is included. A host is not a lead. Subdomains remain distinct. No registry completeness implied.

## Reproduce the live coverage pilot

The committed seed comprises 346 distinct AU hostnames from the URL column of the source inventory at webfold-ai/au-corpus-inventory commit 9249154199854cb66c9a492128afb410dd66e7c1, file docs/corpus-inventory/australian-sources.md (blob 8357d8eb480277898243c3b5aaf9b764692829ea). No audit receipts were supplied for this inventory: all 346 are unranked.

From this directory:

```sh
cargo test --locked
cargo build --locked --release --target wasm32-unknown-unknown --lib
cp target/wasm32-unknown-unknown/release/au_retrievability_snapshot.wasm native.wasm
cargo run --locked -- seed.ndjson pilot 'github:webfold-ai/au-corpus-inventory@9249154199854cb66c9a492128afb410dd66e7c1:docs/corpus-inventory/australian-sources.md#blob=8357d8eb480277898243c3b5aaf9b764692829ea' webfold-retrievability-seo-accessibility-v1
node --test tests/worker.test.mjs
```

Use Node 24, a Rust toolchain with wasm32-unknown-unknown, and a new output directory on every run. Publish only approved public host/audit facts. Upload every immutable snapshot object and manifest to the private R2/S3 bucket, verify hashes/readback, then publish latest.json last. Use scoped write credentials only in the publisher, not the reader. Retain the previous pointer for rollback. Wrangler deployment requires the named private bucket and compiled WASM. The actual coverage preview is https://webfold-au-retrievability-preview.dev-160.workers.dev/ (R2 bucket webfold-au-retrievability in Oceania). Snapshot 9c95c75e963252f0e7d1c4c56881a9218650622a6c26fcfed5154d784a7244e6 was uploaded and read back byte for byte, 26,043 bytes across three objects. This is separate from production SaaS authentication and the business resolver.

## Serving

- GET /, /v1/status, /v1/leaderboard?page=1, /v1/domain?host=abr.business.gov.au
- POST /mcp — initialize, tools/list, tools/call; tools au_leaderboard_status, au_leaderboard_page, au_domain_audit. No mutation tools; read-only public coverage pilot.
- Exact host uses a hash shard. Rank pages use fixed-size blocks. Each query makes two or three bounded object GETs, never a scan or LIST. Individual objects capped at 2 MiB, five million rows cap; full scale and R2 request budget must be tested against actual exports before promoting. The full private corpus can remain in IotaDB or object storage; only the compact approved ranking/coverage materialized view belongs here.
