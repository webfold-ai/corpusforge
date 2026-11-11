# The Ptyktos Data Refinery — feature parity with datatrove / DCLM / scrapy(-playwright) / frontera / NeMo Curator, and the extract4llm migration plan

**Evidence cut:** 2026-09-29.
**Scope:** this document maps every named piece of the OSS data-refinery
landscape (Datatrove, DCLM, scrapy, scrapy-playwright, frontera, NeMo
Curator, plus Common Crawl ingestion) onto the Ptyktos stack, names the
real gaps, and gives the concrete migration plan for the now-archived
`extract4llm` workspace. It is *not* a from-scratch rebuild brief — the
rule from the parent conversation applies throughout:

> If the output format is something `webfold` + `superdocuments` already
> produce, do not rebuild it. Wire the existing surface.

That rule is the spine of this document. Almost every "rebuild Datatrove
in Rust" recommendation resolves, on inspection of the Ptyktos substrate,
to *wire what is already there*.

---

## 0 · The substrate (what Ptyktos already has)

The Ptyktos data refinery is the composition of the following owned
repos, each of which is shipped and operative today. Read this list as
"what the parity row resolves to" before reading §1.

| Layer | Repo | Job |
|---|---|---|
| **Workflow orchestrator** | `Ptyktos/temporal-deploy`, `Ptyktos/temporal-workers`, `Ptyktos/temporal-workflows` | Durable execution (Temporal Schedules as cron, retry/backoff/timeout, Signals for HITL, full replay/audit) for both data pipelines and agent workflows. **The Ptyktos answer to Dagster / Prefect / Airflow is Temporal.** |
| **Source scheduler** | `temporal-workers/crates/subscriptions` | `Subscription { source: SourceKind × selector × schedule × target Iceberg table }` + a pure `reconcile(desired, live) → ScheduleAction[]` diff that `sync_subscriptions` applies to Temporal Schedules. Seed `examples/subscriptions.toml` covers arXiv/CKAN/feeds/GitHub/YouTube/Spotify/Atproto/ArcGIS/WFS/energy/GTFS/NEMWEB/ACMA-RRL/XLSX/HuggingFace/OAI-PMH/DOAJ/Trove/OpenAlex/BoM/ABR/G-NAF/ASIC/web-scraper/dataset-watch/PDF. |
| **Acquisition** | `webfold-ai/webfold`, `webfold-ai/webfold-fleet` | Fetch + WARC write (`bench_warc`/`dump_warc`/`bench_warc_par` in `webfold/src/main.rs`), headless browser + CDP server, stealth engine, streaming crawler, MCP server. |
| **Conversion** | `webfold-ai/superdocuments` | Native HTML → Markdown (`to_blocks`/`render`), DOCX/PPTX/XLSX/XLSB/ODF/EPUB/RTF/CSV conversion, PDF parsing, OCR fallback, `DocumentGraph` provenance. Webfold re-exports it; legacy XLS stays in webfold. |
| **Hash / IO** | `Ptyktos/apeiron` (GitHub) | Raw-bytes + BLAKE3 identity + magic-byte sniffing. The canonical fixed-shard `Table<K,V,H,N>` over `R[x]/(x²-σ)`. Lean-proved. |
| **State / dedup** | `Ptyktos/hashtrinity` | `Table<K,V>` with four merge faces (set / map / count / graph), no hash for coordinate keys, HashDOS-immune. Lean-proved count/map dedup. |
| **Data plane** | `Ptyktos/lakehouse-deploy` (Spice.ai + Lakekeeper + Iceberg REST catalog) | Iceberg lake; per-tenant landing zone (`tenants/<id>/raw`); the substrate every pipeline writes to. |
| **Lakehouse on-ramp** | `extract4llm/crates/iceberg-sink` (archived — see migration) | `auspublic-core` `Sink` that appends harvested records into an Iceberg table (3-col raw landing: `record` JSON + `source` + `extracted_at`). |
| **Lakehouse write library** | `Ptyktos/sangdb` | The sangorm/data store engine; the lake's metadata plane. |
| **Governance** | `webfold-ai/corpusforge` (this repo) | `extract → scan → redact → ontology → corpus → adapt → AIBOM`; native offline scan/redact via `pii-core`; chunkfold boundary-read chunking; guardfold Jaccard-sketch coreset; adapt → witness JSONL (text/class/label/kind/name/trace_id). |
| **PII / secret detection** | `Ptyktos/pii-svc` | Deterministic regex/checksum PII + trufflehog/rusty-hog-class secret detectors + operator identity denylist. Apache-2.0, self-hosted, single binary. |
| **ML substrate** | `Ptyktos/modelfold` | `foldtrain` (Gram + ridge solve), `ridgefold`, `countlm` (suffix-count LM whose state *is* a Table), `tokenizer`, `safetensors`, `speclane` spectral fold, `simt`/`gpu` (Vulkan SPIR-V). The Ptyktos answer to NeMo Curator's GPU-classify stages. |
| **Admission / tier switchyard** | `Ptyktos/guardfold` | Split-conformal admission guard + model-tier switchyard. Jaccard sketch primitive reused by corpusforge's coreset. |
| **Identity / policy** | `temporal-workers` `ferrousgate` | OIDC (ZeroID/Logto/Kanidm) + SpiceDB ReBAC; gates every tool call. |

The list is the answer to "where is the Ptyktos answer to X" for the
named pieces. §1 maps each named piece to these layers.

---

## 1 · Feature parity map

### 1.1 vs [huggingface/datatrove](https://github.com/huggingface/datatrove)

| Datatrove block | Ptyktos equivalent | Evidence | Gap |
|---|---|---|---|
| `Reader` (WARC/HTML/JSONL/Parquet/…) | `extract4llm/auspublic-core` (HTTP + JSONL + Parquet sinks) + `webfold` WARC read (`bench_warc`/`dump_warc`) | `extract4llm/crates/auspublic-core`, `webfold/src/main.rs:20,144` | After migration (§2): `webfold source` becomes the unified reader; auspublic-core collapses into webfold's transport layer. |
| `Extractor` (Trafilatura / readability / custom) | `superdocuments::html` (`to_blocks`/`render`/`Template`) for HTML; `superdocuments::document` for PDF/DOCX/PPTX/XLSX/XLSB/ODF/EPUB/RTF/CSV | `superdocuments/src/html.rs`, `superdocuments/src/document.rs` | After migration: webfold invokes `superdocuments` for every non-JSON conversion path. |
| `Filter` (language ID, URL filter, quality score) | `pii-svc` covers PII/secret filters; quality scoring is `corpusforge corpus` (chunkfold + guardfold Jaccard coreset) | `pii-svc/README.md`, `corpusforge/src/lib.rs:298` | A formal FastText-language-ID crate is **not** present. Treat as a known gap (§3). |
| `Dedup` (MinHash/LSH/exact) | **Exact-hash dedup**: `corpusforge corpus` + `chunkfold` boundary reads. **Jaccard coreset**: `guardfold` Jaccard sketch. **Hash substrate**: hashtrinity Table count-face. | `corpusforge/src/lib.rs:298`, `guardfold/README.md`, `hashtrinity/hashtrinity/src/lib.rs` | MinHash/LSH near-dedup at scale is **not** present. The Ptyktos-native path (§3) is SimHash via hashtrinity + the spectral fold in `modelfold::speclane`. |
| `Stats / metrics` | `webfold/src/metrics.rs` Prometheus counters/gauges/histograms; `fleet-daemon`/`fleet-health` for fleet | `webfold/src/metrics.rs`, `fleet-daemon/README.md` | None significant. |
| `Writer` (JSONL / Parquet / shards) | `extract4llm/auspublic-core` JSONL+Parquet + `iceberg-sink` for Iceberg | `extract4llm/crates/auspublic-core`, `extract4llm/crates/iceberg-sink` | After migration: writers move into webfold as `webfold sink` (JSONL/Parquet/Iceberg). |

### 1.2 vs [mlfoundations/dclm](https://github.com/mlfoundations/dclm)

| DCLM piece | Ptyktos equivalent | Gap |
|---|---|---|
| Source selection recipes over 300T CC tokens | Ptyktos has the `SourceKind` enum + `subscriptions.toml` for 25 first-party/approved sources. **No first-party Common Crawl poll.** | **Common Crawl ingestion is the biggest single gap** in the refinery (§3). |
| Tokenisation / shuffling | `modelfold/tokenizer` (BPE) + `modelfold/safetensors` (dep-free reads over a Table) | None significant. |
| Mixture / weighting experiments | `modelfold` ships `countlm` (Kneser–Ney smoothing over a `FreqMap`); mixture weighting is per-config, not a separate crate | A formal "mixture experiments" framework (DCLM-style) is **not** present. Treat as future work (§3). |
| Training + evaluation loop | `modelfold/foldtrain` (Gram + ridge, order-free monoid accumulate) + the bench harness family (`modelfold/bench_h2h`, `relayfold-bench`, `webfold-bench`, `agent-evals`) | None significant. |
| Ray + object storage | Temporal + Spice.ai + Iceberg + sangdb (no Ray) | None — Temporal + Iceberg + sangdb are the Ptyktos substitute, and they are stronger on durable execution than Ray-on-Ray. |

### 1.3 vs [scrapy/scrapy](https://github.com/scrapy/scrapy)

| Scrapy piece | Ptyktos equivalent | Gap |
|---|---|---|
| Crawl engine + scheduling | `webfold/src/streaming_crawl.rs` + `webfold/src/crawl_index.rs` (crawl_index = URL + content-hash dedup + frontier state) | None significant for single-host / single-tenant crawls. |
| Middleware / pipelines / Feed exports | `webfold`'s request/response middleware chain + the Iceberg/JSONL/Parquet sinks via `extract4llm/iceberg-sink` (migrated to webfold) | A formal "pipeline middleware" abstraction (`process_spider_output`, `process_item`) is **not** present; webfold's pipeline is the convert→sink chain. Documented as a deliberate simplification. |
| robots.txt / politeness | `webfold/src/serp.rs` (robots); webfold's transport has retry/backoff; per-host concurrency in `streaming_crawl` | None significant. |
| Distributed frontier | **The real gap.** webfold's `crawl_index` is single-process state (sangdb-backed in fleet deployments). Scrapy + frontera-style *durable, distributed* frontier across many workers is **not** a shipped Ptyktos piece yet. | See §3 frontier piece. |

### 1.4 vs [scrapy-plugins/scrapy-playwright](https://github.com/scrapy-plugins/scrapy-playwright)

scrapy-playwright is "render only when needed" — its core idea is
already the Ptyktos escalation rule (cheap HTTP first, browser only on
missing-content or interaction).

| scrapy-playwright piece | Ptyktos equivalent | Gap |
|---|---|---|
| Per-request browser context with cookies/state | `webfold/src/headless.rs` browser contexts + `webfold-fleet` Pool for persistent sessions | None significant. |
| Render-trigger condition | `webfold` does not yet expose a "render only when content-empty" trigger as a first-class config | **Small gap:** a `webfold source --render-on (empty-content|selector-miss|interaction-required)` flag (§3). |
| Playwright trace / HAR export | `webfold`'s CDP server can produce traces; a CLI surface for them is **not** present | Small. |

### 1.5 vs [scrapinghub/frontera](https://github.com/scrapinghub/frontera)

| Frontera piece | Ptyktos equivalent | Gap |
|---|---|---|
| Distributed URL frontier (prioritisation, revisit scheduling, per-host policy) | `webfold/src/crawl_index.rs` (single-process); `webfold-fleet` Pool for fleet-level session management | **Genuine gap.** A distributed frontier service that fronts many webfold workers, backed by sangdb or sangorm, is **not** shipped. **This is the highest-leverage piece to build next** (§3). |
| Politeness + adaptive throttling | webfold's transport + streaming_crawl (per-host concurrency) | None significant. |

### 1.6 vs [NVIDIA-NeMo/Curator](https://github.com/NVIDIA-NeMo/Curator)

| NeMo Curator stage | Ptyktos equivalent | Gap |
|---|---|---|
| Loader | `extract4llm/iceberg-sink` → Iceberg | After migration: webfold sink. |
| Filter (heuristic + classifier) | `pii-svc` PII/secret filter; quality scoring via `corpusforge corpus` | A GPU classifier stage (NeMo-style) is **not** present; `modelfold/simt`/`gpu` is the substrate for it when needed (§3). |
| Dedupe | corpusforge + guardfold + hashtrinity (exact + Jaccard coreset) | MinHash/LSH near-dedup at scale (NeMo's `gpu_dedup`) — **gap**, addressed by the SimHash/spectral fold (§3). |
| Classify | Not present | **Gap**; `modelfold/simt` is the substrate. |
| Transform / write | corpusforge `adapt` → witness JSONL; `modelfold/safetensors` for training shards | A packed/tokenised shard emitter (NeMo's `.bin` / MDS / arrow shards) is **not** yet a shipped crate. **Gap** (§3). |

### 1.7 vs [commoncrawl](https://commoncrawl.org/) (Common Crawl as a source)

**Genuine gap.** The `SourceKind` enum has 25 variants; **Common Crawl is not one of them.** Common Crawl is the realistic way to obtain broad web coverage on a continuous basis; the current Ptyktos stack has no first-party CC poll. This is the highest-leverage single piece to add (§3), and it pairs with the frontier piece — CC is most credibly run as a frontier-managed crawl, not as a one-shot CLI.

---

## 2 · The extract4llm migration plan

`extract4llm` is archived; its 27 workspace members need a home. Per the
parent rule ("if webfold + superdocuments does the format, do not
rebuild"), the migration is **per-adapter classification** of where the
work goes — not a wholesale rewrite.

### 2.1 Classification per member

| extract4llm member | Destination | Why |
|---|---|---|
| `auspublic-core` (HTTP client + JSONL/Parquet sinks) | **Collapse into `webfold`'s transport + a new `webfold sink` module.** webfold already owns transport (`Ptyktos/transport`), HTTP retries, ETag/conditional GET, and WARC. The polite-UA + retry + on-disk cache is a thin wrapper over the same primitives. New: `webfold sink jsonl\|parquet\|iceberg`. | Format webfold already produces. Do not rebuild. |
| `iceberg-sink` | Move to `webfold` as `webfold sink iceberg`. Same public API (`IcebergSinkConfig` stays), now imported from webfold. | Webfold is the entry point; agent-worker dispatches there. |
| `pdf-extract` | **Delete; use `superdocuments::pdf`.** `corpusforge extract` already routes non-PDF to `extract4llm`; after migration the PDF half routes to `superdocuments`. | Format superdocuments already produces. Do not rebuild. |
| `xlsx-extract` | **Delete; use `superdocuments::document` (XLSX/XLSB/ODF) + the local `calamine-apeiron` path for legacy XLS.** | Format superdocuments already produces. Do not rebuild. |
| `feeds-extract` (RSS/Atom/JSON Feed → `FeedItem`) | **Thin webfold source config.** RSS/Atom/JSON Feed are already JSON/XML-over-HTTP; a `webfold source feed` reads a URL list and emits `FeedItem` records using webfold's transport. | Format webfold already produces. |
| `arxiv-extract`, `github-extract`, `openalex-extract`, `doaj-extract`, `trove-extract`, `oai-pmh-harvest`, `huggingface-extract`, `arcgis-extract`, `wfs-pull`, `bom-tap`, `nemweb-tap`, `acma-rrl`, `ckan-harvest`, `dataset-watch`, `web-extract` | **Thin webfold source configs.** Each becomes a `webfold source <kind>` subcommand (or a `ptyktos-source` crate under webfold) implementing the existing `SourceKind` dispatch — using webfold's transport for HTTP, hashtrinity for state/cache/dedup (count-face for seen URLs, map-face for parse state, ETag table), apeiron for BLAKE3 identity + magic-byte sniffing on payloads, and `webfold sink` for output. The "extract4llm crate" becomes a TOML/source-config + the URL templates + the record schema. | Format webfold already produces. Do not rebuild. |
| `energy-extract`, `gtfs-fetch`, `abr-extract`, `gnaf-load`, `asic-extract` (CSV/TSV/XML/PSV bulk files, often GB-scale) | **Thin webfold source configs** that stream into `webfold sink parquet` (already a planned sink). The "messy-file healer" (`fmtx`) stays as a `webfold fmtx` step between extract and sink. | Format webfold already produces. |
| `extract4llm` (the CLI) | **Delete.** The CLI becomes `webfold source <kind> …` (or a thin `ptyktos-source` binary) wired into `agent-worker`'s `build_extract_argv` dispatch. | The CLI surface is replaced by webfold subcommands. |
| `fmtx` | Keep as `webfold fmtx` (the infer/clean step is genuinely Ptyktos-specific and not duplicated elsewhere). | Genuine Ptyktos piece. |

### 2.2 Ptyktos rebase (hashtrinity + apeiron + transport)

After classification, every adapter that currently uses
`tokio`+`reqwest`+`chrono`+`serde_json`+`sha2` for its HTTP, state,
cache, and hashing primitives is rebased on the Ptyktos standard-library
directive (same directive webfold already follows):

| Was | Becomes | Why |
|---|---|---|
| `reqwest` HTTP client | `Ptyktos/transport` (already webfold's HTTP stack) | One HTTP stack across the substrate. |
| `tokio` runtime | `Ptyktos/hashtrinity/runtime` (the substrate's runtime) | One runtime. |
| `serde_json` record codecs | `hashtrinity/codec` (the canonical codecs, already used by transport/modelfold) | One codec. |
| `sha2` / BLAKE3 hashing | `Ptyktos/apeiron` BLAKE3 identity + magic bytes | One hasher; `apeiron` is the canonical raw-bytes/identity layer. |
| `chrono` | `hashtrinity::seed::CoordSeed` + the runtime clock | One time substrate. |
| Ad-hoc `HashMap` state / dedup indexes | `hashtrinity::Table<K,V>` (count-face for seen sets, map-face for state) | One state substrate; HashDOS-immune; Lean-proved. |
| Ad-hoc on-disk cache | `apeiron` fixed-shard table + Iceberg (for persisted state) | One persistence layer. |
| `iceberg = 0.9`, `arrow-array = 57` deps in `iceberg-sink` | Stay in `iceberg-sink`; `webfold sink iceberg` re-exports | Keep the heavy tree isolated. |

### 2.3 Migration sequencing

Per the parent conversation's "track programme" rules (E1 = conversion substrate re-label, wave ordering, single-writer) and `ptyktos-governance-check` (Pillar 5 clean pass + Pillar 3 Lean/Aeneas formal verification where applicable), the migration is:

| Wave | Work | Files (max 3/task) | Gate |
|---|---|---|---|
| **W1** | `webfold sink` module: JSONL + Parquet + Iceberg, with `iceberg-sink` moved in. E1 re-label: T1/T4 lanes now run on `webfold sink`, not `extract4llm/iceberg-sink`. | `webfold/src/sink/{jsonl,parquet,iceberg}.rs`, `webfold/src/sink/mod.rs`, `webfold/Cargo.toml` | `cargo test -p webfold sink::` + a paired run against `extract4llm` JSONL fixture (kept for one wave as the oracle). |
| **W2** | `webfold fmtx` (move `fmtx` crate verbatim) + `webfold source feed` (the simplest adapter; RSS/Atom over webfold transport, hashtrinity count-face for seen-URL dedup). | `webfold/src/fmtx.rs`, `webfold/src/source/{mod,feed}.rs`, `webfold/Cargo.toml` | `cargo test -p webfold source::feed` + hashtrinity seen-set test. |
| **W3** | `webfold source arxiv\|openalex\|doaj\|trove\|github\|huggingface\|oai-pmh\|arcgis\|wfs\|bom-tap\|nemweb-tap\|acma-rrl\|dataset-watch` — one wave, many thin files (single-writer: each in its own sub-module, never share). Delete the matching extract4llm crates. | per-`<kind>.rs` files in `webfold/src/source/` | `cargo test -p webfold source::` (one test per SourceKind) + agent-worker dispatch test (`build_extract_argv` rewritten to call `webfold source`). |
| **W4** | `webfold source energy\|gtfs\|abr\|gnaf-load\|asic` (CSV/PSV/XML bulk), wired through `webfold fmtx` → `webfold sink parquet`. Delete the matching extract4llm crates. | same shape as W3 | same shape as W3. |
| **W5** | `webfold source pdf` deleted; `corpusforge extract` switched to `superdocuments::pdf` (already the target). Update `corpusforge/src/main.rs` and the `pipeline` subcommand. | `corpusforge/src/main.rs`, `corpusforge/Cargo.toml`, `corpusforge/tests/` | `corpusforge extract <pdf>` test passes against a fixture on both old + new path during the wave; old path removed at end of wave. |
| **W6** | `webfold source web-extract` (the config-driven CSS-selector scraper) — the only piece with a real web-page parser dependency. Use `superdocuments::html::parse` for the HTML tree (already the conversion substrate) and the selector rules from the existing `web-extract` TOML format. | `webfold/src/source/web.rs`, `webfold/src/source/selector.rs`, `webfold/Cargo.toml` | paired run on a fixture TOML against the archived extract4llm output. |
| **W7** | `agent-worker` dispatch rewrite: `build_extract_argv` → call the `webfold source <kind>` binary instead of `extract4llm <kind>`. Delete the `extract4llm` workspace. | `temporal-workers/crates/agent-worker/src/lib.rs`, `temporal-workers/crates/subscriptions/src/lib.rs`, `temporal-workers/Cargo.toml` | e2e: `extract_run` activity spawns the right `webfold source` for each `SourceKind`. |

After W7, `extract4llm` no longer ships; webfold is the single Ptyktos
source/sink surface. Then §3 gaps are implemented on top.

---

## 3 · Real gaps (the rebuilds that ARE warranted)

These are the pieces the parent stack does not yet have. Each is named,
scoped, and ordered against the migration waves so they can be parallelised
without colliding.

### 3.1 Common Crawl ingestion — **highest leverage**

A new `webfold source commoncrawl` (the missing `SourceKind`) that:

1. Polls the CC index (`https://index.commoncrawl.org/`) for the current
   monthly release, **newest-first**, paginated via the CC `?url=…`
   search API.
2. Resolves each hit to a CC WARC segment URL + byte range.
3. Streams the WARC record via webfold's existing `bench_warc` reader
   (`webfold/src/main.rs:144` — `dump_warc` is the closest existing
   primitive; reuse it).
4. Emits one `record` per WARC response, written through `webfold sink
   iceberg` (W1) into the per-tenant `raw` namespace.

State on hashtrinity:
- `Table<cc_segment_url, Seen>` (count-face) — seen segments.
- `Table<record_uri, ETag>` (map-face) — per-record state.
- `Table<cc_release_id, LastSeenIndex>` — release tracking.

Hashing on apeiron: BLAKE3 identity for dedup keys + magic-byte sniff
(GZip vs HTML vs WARC header validation).

**Not in scope for the first cut**: HTML extraction (superdocuments
handles it on the read side via `webfold extract`), quality filtering,
and training-shard materialisation — these land via corpusforge +
modelfold after the raw-landing ingest is proven.

### 3.2 Distributed frontier (frontera analog)

A new Ptyktos crate — working name `ptyktos-frontier` — that fronts many
webfold workers:

- Durable URL frontier (sangdb-backed) with priority + per-host
  concurrency + adaptive throttling.
- Distributed politeness (per-host token bucket persisted in sangdb).
- Policy hooks: `robots.txt` evaluation (delegated to webfold), source
  allow/deny (from `subscriptions.toml`), per-tenant quotas.
- APIs the webfold worker calls: `frontier.next() → URL`, `frontier.mark(url, status)`.

**Single-writer rule:** `ptyktos-frontier` ships in its own crate so it
can land in parallel with the W3–W6 migration without colliding.

### 3.3 Near-dedup at scale (SimHash / spectral fold)

Two layered changes:

1. **SimHash via hashtrinity + modelfold spectral fold.** The Ptyktos
   path: chunkfold chunks → `hashtrinity::FreqMap` of hashed shingles →
   `modelfold::speclane::SpectralLane` reduces the coupling to top
   eigenmodes → SimHash signature per chunk → hashtrinity Table (count
   face) of seen signatures. Lean/Aeneas model the SimHash band
   collisions (mirrors the M1.3 layout-fold commutativity proof).
2. **LSH bands** as the second-tier lookup, stored in a separate
   hashtrinity Table so the band count is configurable per tenant.

Wire into `corpusforge corpus` as a new dedup tier alongside the
existing exact-hash dedup.

### 3.4 Packed / tokenised shard emitter

A new `modelfold/shard-emit` (or `ptyktos-shard`) crate:

- Reads a `corpusforge adapt` witness JSONL.
- Tokenises via `modelfold::tokenizer` (BPE).
- Packs into the standard pretraining formats (JSONL packed, MDS, arrow
  shard) with the byte-budget, doc-budget, and seq-len controls a
  training pipeline expects.
- Emits Iceberg tables (`shards`) with provenance fields populated from
  the witness's `kind`/`name`/`trace_id`.

### 3.5 Mixture experiments framework (DCLM-style)

Defer until the W3+W4 sources are landed. The pieces are:

- A corpus-manifest schema (subset definitions over the Iceberg shards).
- A mixture-weight spec (per-subset weight + temperature).
- An experiment harness under `ptyktos/bench-data/` that runs
  `modelfold/countlm` (or a future fold-LM) over each mixture and reports
  cross-entropy + token coverage + dedup ratio.

### 3.6 FastText language ID

A `hashtrinity`-native FastText-style lang-id (model file small enough to
ship in-tree, vocabularies per the Common Crawl lang-detection bundle).
Replaces the missing "Filter (language ID)" row in §1.1.

### 3.7 Render-on-demand trigger for webfold

The "render only when needed" rule from scrapy-playwright, as a
first-class flag on `webfold source`:

- `webfold source web-extract --render-on (empty-content|selector-miss|interaction-required)`
- Falls through to `webfold headless` + superdocuments conversion on
  trigger.

---

## 4 · What this document does NOT propose

- **No implementation of anything in §3 yet.** This is the plan; the
  build waves are the next step.
- **No rewrite of the existing Ptyktos substrate.** apeiron, hashtrinity,
  transport, sangdb, corpusforge, temporal-workers, webfold,
  superdocuments, modelfold, pii-svc, guardfold, ferrousgate are all
  kept as-is. The migration is *wiring them to replace the archived
  extract4llm workspace*, not a re-architecture.
- **No new Ptyktos governance pieces.** The migration rides the
  `ptyktos-governance-check` (webfold-ai/webfold-bench PR #4) and the
  Ptyktos DoD standard (webfold-ai/webfold PR #3) as-is.
