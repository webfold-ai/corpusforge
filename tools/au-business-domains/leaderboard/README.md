# AU retrievability snapshot on object storage

This is a read-only publication layer, not a new crawler, CRM, ABR register, or replacement for the existing IotaDB corpus. The Rust publisher accepts one NDJSON row per exact AU hostname. The same Rust core runs as WebAssembly at the edge. The Worker handles HTTP/MCP and object I/O only.

## Production data contract

Export observed exact hosts from the existing AU corpus in a single offline pass (do not repeatedly call filtered corpus-list APIs). Canonicalize and deduplicate the chosen observations before export. The input is:

- `{"host":"example.com.au","audit":null}` for an observed host with no comparable verified audit.
- An audited row adds an audit object with `profile`, UTC `observed_at`, `receipt_sha256`, and integer `retrievability`, `seo`, `accessibility` scores, each 0–100. Before export an operator or audit pipeline must verify the actual receipts and common scoring profile; this package validates format and digest references, not the underlying audit evidence. Do not treat the accessibility score as WCAG certification.

Ranking is the equal arithmetic mean of those three scores in basis points, truncated, descending, with ties ordered by exact host. Unranked hosts never receive a score. No name, ABN, contact, raw HTML or other private information is included. A host is not a lead. Subdomains remain distinct. No registry completeness implied.

## Reproduce the live coverage pilot

The committed seed comprises all 917 distinct public hostnames (778 .au, 139 other TLDs) derived from 1,167 URLs in the complete source inventory at webfold-ai/au-corpus-inventory commit 9249154199854cb66c9a492128afb410dd66e7c1, file docs/corpus-inventory/urls.txt (blob d819bf37e8046da2e6da33812a30312687d3b404). This includes international source hosts in the Australian corpus; `corpus_source:true` is required when admitting a non-AU host. All 917 are unranked because comparable audit receipts were not supplied. Status distinguishes the AU domain and corpus cohorts, which overlap.

From this directory:

```sh
cargo test --locked
cargo build --locked --release --target wasm32-unknown-unknown --lib
cp target/wasm32-unknown-unknown/release/au_retrievability_snapshot.wasm native.wasm
cargo run --locked -- seed.ndjson pilot 'github:webfold-ai/au-corpus-inventory@9249154199854cb66c9a492128afb410dd66e7c1:docs/corpus-inventory/urls.txt#blob=d819bf37e8046da2e6da33812a30312687d3b404' webfold-retrievability-seo-accessibility-v1
node --test tests/worker.test.mjs
```

Use Node 24, a Rust toolchain with wasm32-unknown-unknown, and a new output directory on every run. Publish only approved public host/audit facts. Upload every immutable snapshot object and manifest to the private R2/S3 bucket, verify hashes/readback, then publish latest.json last. Use scoped write credentials only in the publisher, not the reader. Retain the previous pointer for rollback. Wrangler deployment requires the named private bucket and compiled WASM. The actual coverage preview is https://webfold-au-retrievability-preview.dev-160.workers.dev/ (R2 bucket webfold-au-retrievability in Oceania). Snapshot a8968465a2f3a772cd54173896de4e91bdd8d1efb7d72c9677a5a6e651f0f639 was uploaded and read back byte for byte, 86,727 bytes across three objects. The live HTTP and MCP status and international corpus lookup were verified. This is separate from production SaaS authentication and the business resolver.

## Serving

- GET /, /v1/status, /v1/leaderboard?page=1, /v1/domain?host=abr.business.gov.au
- POST /mcp — initialize, tools/list, tools/call; tools au_leaderboard_status, au_leaderboard_page, au_domain_audit. No mutation tools; read-only public coverage pilot.
- Exact host uses a hash shard. Rank pages use fixed-size blocks. Each query makes two or three bounded object GETs, never a scan or LIST. Individual objects capped at 2 MiB, five million rows cap; a synthetic 4-million-unranked-host fixture built in 19.926 seconds, 332,348,566 bytes across 4,098 objects (max object 344,351 bytes). Actual Worker/WASM exact lookups against the local R2-format adapter: 30/30, 3 GETs each, 18.35 ms median, 33.82 ms p95 local wall time. Not production Cloudflare CPU or measured audit/enrichment cost; synthetic rows were never published. Full ranked, real-data and production concurrency tests remain required before full rollout. The full private corpus can remain in IotaDB or object storage; only the compact approved ranking/coverage materialized view belongs here.

## Scale smoke test (synthetic only)

Use a fresh private temporary directory. Do not publish any fixture.

```sh
cargo build --release --locked
python3 -c 'import json; [print(json.dumps({"host":f"fixture-{i:07d}.scale-test.au","audit":None},separators=(",",":"))) for i in range(4000000)]' > /tmp/au-synthetic-4m.ndjson
time target/release/au-retrievability-snapshot /tmp/au-synthetic-4m.ndjson /tmp/au-scale-fixture synthetic-load-test-not-real-au-hosts example-profile
node tests/scale-query.mjs /tmp/au-scale-fixture
```

## Publish a complete approved export from your corpus machine

Once the authorised existing index has been exported into the NDJSON contract, build it with the same native packer. The publisher verifies all local object digests and bounded keys before touching remote storage. Use a private scoped AWS CLI profile (never put credentials in this repository). R2 is S3-compatible:

```sh
python3 publish.py /private/approved-snapshot --bucket webfold-au-retrievability
python3 publish.py /private/approved-snapshot --bucket webfold-au-retrievability --endpoint-url https://YOUR_ACCOUNT.r2.cloudflarestorage.com --publish
```

Do not run overlapping publishers: the pointer is single-writer. The publisher verifies each uploaded object, including the manifest, then switches and verifies the pointer last. On a failed remote verification it does not promote. The system tests fake S3 calls locally, not real S3 credentials; the actual small live pilot used the Cloudflare API instead.

### Fully ranked load test (synthetic, never publish)

A separate 4,000,000-row all-ranked fixture was packed in 53.151 seconds. It contains 40,000 pages and 8,098 objects, 2,235,464,497 total bytes, largest object 688,402 bytes. Thirty exact ranked-host queries and five rank pages (1, 10, 11, 20,000, 40,000) were validated, each with exactly three local object GETs. The actual WASM reader median exact-host query wall time was 32.98 ms and p95 53.88 ms in the local Node filesystem adapter. These are synthetic tests, not cloud CPU time, live website performance or real audit results. No fixture was uploaded.

## Australian public-sector and education expansion, 29 Dec 2026

Snapshot `cbc7c3242fee288bb8ac3b0f2a683639f6576bda8ea2f34af4af9adf8d342886` expands the original 917-host seed to 5,412 exact, source-listed hosts, 5,273 .au hosts and 0 receipt-ranked hosts. Immutable object readback and atomic pointer promotion verified in private R2; 1,113,158 bytes across 40 objects. Previous snapshot preserved. Sources and per-source host-list digests are in `public-sector/derived/sources.json`, including NSW Department of Education (CC BY 4.0, National Digital mirror, dated 2026-10-02), QLD Department of Education (CC BY 4.0, 2020 export, 2022 metadata), ACT public schools, Study Australia universities, NSW Office of Local Government, WALGA directory, Tasmanian government organisations, council directory, DECYP, NRE, departmental annual reports and Independent Schools Tasmania. This is **not** a registry list or an audit of every site. Queensland observations are historical; no current reachability implied. Government school sites often use gov.au rather than edu.au; suffix membership does not certify sector or region. No personal contact fields or private infrastructure are imported.

Reproduce without raw source files, using the attributed hostname-only observations:

```sh
python3 public-sector/replay.py --base seed.ndjson --observations public-sector/derived --out /tmp/public-sector.ndjson
DIGEST=$(sha256sum public-sector/derived/sources.json | cut -d' ' -f1)
cargo run --locked --release -- /tmp/public-sector.ndjson /tmp/public-sector-snapshot "github:webfold-ai/corpusforge:tools/au-business-domains/leaderboard/public-sector/derived/sources.json#sha256=$DIGEST; plus original corpus inventory 9249154199854cb66c9a492128afb410dd66e7c1" webfold-retrievability-seo-accessibility-v1
WEBFOLD_SECTOR_SNAPSHOT=/tmp/public-sector-snapshot node --test tests/worker.test.mjs
python3 publish.py /tmp/public-sector-snapshot --bucket webfold-au-retrievability
```

The live Worker supports GET `/v1/cohort?cohort=tas.gov.au&page=1` and analogous edu.au/gov.au/state namespace queries. MCP tool `au_namespace_cohort` accepts `{"cohort":"tas.gov.au","page":1}`. Every query uses the pointer, manifest and one bounded block; no full inventory scan. Namespace buckets include all 8 states and territories plus tas.au. The existing exact-host/rank tools remain compatible with the previous snapshot. The old pointer was preserved for rollback.

Remaining coverage: no authoritative full registry export; AGOR XLSX, GovCMS gallery and Tasmanian public/catholic school site URLs were not available as complete URL-bearing datasets in this run. WA school workbook provides no website field. The four-million-domain Common Crawl catalogue was not exported. Do not claim these are complete counts. The ingestion code uses URL fields/anchors only, not email addresses or inferred names; `import_public.py` accepts a local approved raw-data directory and produces a hostname-only derived set.


## Native audit delta handoff (2027-01-01)
Use only complete retained candidates from Webfold #333. The native producer's `rank-export` subcommand verifies both storage projections and reprojects the original raw LHR reports. It emits the existing InputRow contract for exact observed hosts. A release's profile is `webfold-native-agentic-seo-a11y-v1:<full native executable SHA-256>`: in this **new profile**, the legacy retrievability field is the native agentic-browsing category, the three categories are arithmetic means across mobile and desktop rounded to nearest integer percent. The existing score method is unchanged. Never mix the old retrievability profile or binaries.

The approved fleet collects distinct complete candidate references and exports only their verified deltas. Feed those rows and the **complete** prior inventory with any same-profile still-valid audit rows to the existing native builder:

```sh
au-retrievability-snapshot inventory.ndjson NEW_OUT SOURCE EXACT_PROFILE --audit-delta verified-audit-delta.ndjson
```

This does not crawl the inventory or assign scores to unmeasured rows. The Rust overlay rejects duplicate receipts, unknown hosts, cross-profile and stale/conflicting observations; it keeps existing corpus membership and untouched ranks. On a release profile change requalify against inventory-only rows, not mixed old scores. Keep actual receipts private; use their digest as the published evidence reference. Feed a validated immutable snapshot to the existing publisher only after full native/fleet gate and serialized pointer-promotion qualification. No automatic promotion or deployment is claimed.
