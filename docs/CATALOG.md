# The dataset catalog

`corpusforge search | show | resolve | fetch | open-url` find datasets and models, and turn a hit into a pinned, hash-checked
provenance record that `compile`, `slice` and `audit` consume with `--sources`. Code: `src/catalog/`. Tests: `tests/catalog_*.rs`
with recorded responses in `tests/fixtures/catalog/`.

What is deliberately **not** done: no scraping of any site's HTML search UI (Google Dataset Search has no API; its page is never
fetched), no torrent downloading (pirateface is search-only), and no gate bypass (a gated Hugging Face repo is reported as gated and
refused without a token, and a 401/403 from the hub stops the command).

```text
corpusforge search QUERY [--source hf|kaggle|nvidia|pirateface|schemaorg|all] [--kind dataset|model] [--limit N] [--json]
                         [--pages FILE] [--enrich] [--no-cache] [--cache-ttl SECONDS]
corpusforge show ID [--json]
corpusforge resolve ID [--revision SHA] --out sources.json
corpusforge fetch ID --file PATH --out FILE [--revision SHA] [--max-bytes N] [--allow-unverified]
corpusforge open-url QUERY
```

* `search` defaults to `--source all` (Hugging Face, NVIDIA, Kaggle, pirateface; plus schemaorg when `--pages` is given) and to
  datasets. `--limit` is per source. A provider that cannot answer prints its error on stderr and the others still run; the command
  fails only when every provider asked failed. An error is never turned into an empty list. A model-only provider (pirateface) sits out a
  dataset search with a note; name it with `--source pirateface` and it searches models.
* `show ID` takes `hf:owner/name`, `hf:models/owner/name`, `kaggle:owner/slug`, `ngc:org/team/name`, `pirateface:owner/name`.
* `resolve` (Hugging Face only) writes the pinned record to `sources.json` (see below). `fetch` downloads one Hugging Face file.
* `open-url` prints `https://datasetsearch.research.google.com/search?query=...` for a human. **Google Dataset Search has no API.**

## The record (schema 1)

Canonical JSON (keys sorted, no whitespace; `src/compiler/json.rs`), one object per result. Unknown fields stay `null` (or an empty
list): nothing is invented, and a value a source does not state is never defaulted to 0 or `false`.

| field | type | notes |
|---|---|---|
| `schema` | `1` | |
| `source` | `huggingface`, `kaggle`, `nvidia-ngc`, `nvidia-hf`, `pirateface`, `schema-org` | |
| `id` | string | `hf:owner/name` (dataset), `hf:models/owner/name` (model), `kaggle:owner/slug`, `ngc:org/team/name`, `pirateface:owner/name`, `schema-org:PAGE_URL#IDENTIFIER-OR-SLUG` |
| `kind` | `dataset`, `model` | |
| `title`, `description`, `url` | string | `description` is cut to 2000 characters |
| `licence` | `{raw, spdx, class}` | `raw`: the source's string as given (or null); `spdx`: set only when the raw string maps to a known id; `class`: `open`, `restricted`, `noncommercial`, `unknown` |
| `access` | `{gated, auth_required, terms_acceptance}` | `gated`: `false`, `true`, `"auto"`, `"manual"` or `null` (not stated). `auth_required` and `terms_acceptance`: bool, or `null` where the source does not say (Kaggle terms, NGC, pirateface without enrichment, schema.org) |
| `revision` | string or null | a commit sha only. Kaggle version numbers and NGC version labels are not commit shas and are not put here |
| `size_bytes` | u64 or null | |
| `files` | `[{path, size, sha256}]` | present when known (`resolve` fills it). `sha256` is the hub's LFS oid; small non-LFS files carry only a git sha1, so theirs is null |
| `formats`, `modalities`, `languages`, `tags` | `[string]` | Hugging Face `format:`, `modality:`, `language:` tags are split out; all tags are kept in `tags` |
| `downloads`, `likes` | u64 or null | |
| `updated_at`, `retrieved_at` | string | `retrieved_at` is UTC `YYYY-MM-DDTHH:MM:SSZ` |
| `discovered_via` | string | e.g. `hf-api:datasets/search`, `pirateface-terminal:/s`, `schema.org-jsonld` |
| `provenance` | `{query, endpoint, http_status, response_sha256, note}` | `response_sha256` is the sha256 of the response body the record was parsed from; `note` explains an unknown (e.g. why pirateface licences are unknown) |
| `mirror_of` | object, optional | pirateface only, see below |
| `extra` | object, optional | source specific (magnet info-hash and seeders, schema.org creator and `sameAs`, ...); never read by the compiler |
| `content_hash` | string | sha256 of the canonical JSON of the record **without** `retrieved_at`, `provenance` and `content_hash`, so the same upstream state hashes the same on two days |

Deviations from the first sketch of the schema, on purpose: models on Hugging Face are `hf:models/owner/name` (datasets and models
share one namespace on the hub, so a bare `hf:owner/name` is ambiguous); `auth_required` and `terms_acceptance` may be `null`;
`content_hash`, `mirror_of` and `extra` are additions.

### Licence classification

The licence is **recorded and classified, never interpreted beyond that, and never a reason to drop a result.** The class is a coarse
filter label from a table in `src/catalog/record.rs`, not a legal reading.

| raw (examples) | spdx | class |
|---|---|---|
| `mit`, `apache-2.0`, `bsd-*`, `cc-by-4.0`, `cc-by-sa-*`, `cc0-1.0`, `odbl`, `openmdw-1.1`, gpl family | mapped | `open` |
| `cc-by-nc-*`, `cc-by-nc-sa-*`, `cc-by-nc-nd-*` (any other `cc-by-nc*`) | mapped | `noncommercial` |
| `openrail`, `openrail++`, `creativeml-openrail-m`, `gemma`, `llama2`...`llama4`, `cc-by-nd-4.0`, `cdla-sharing-1.0` | none or mapped | `restricted` |
| `other`, a string nobody has heard of, null | none | `unknown` |

URLs (`https://creativecommons.org/licenses/by/4.0/`, `https://spdx.org/licenses/MIT`) and Kaggle's free text (`CC0: Public Domain`,
`Database: Open Database, Contents: Database Contents`) are mapped with a small keyword table. `gvlassis/ClimbMix` has no licence on the
hub; it is returned with `raw: null, class: unknown`.

## Providers: what was verified and how

"Verified live" = a real request was made from the development box on 2026-10-30 and the parser was written against, and tested with, a
trimmed copy of the real response (`tests/fixtures/catalog/`). "Fake-tested" = tested only against a response I wrote or a recorded
response served through the `FixtureHttp` seam. "Unverified" = written from documentation or inference, never exercised.

### Hugging Face (`huggingface`, and `nvidia-hf` = the same API with `author=nvidia`)
Endpoints used: `/api/{datasets,models}?search=&limit=&full=true`, `/api/{datasets,models}/ID?blobs=true`, `.../revision/SHA?blobs=true`,
`.../tree/REV?recursive=true&limit=1000` (paginated by the `Link: rel="next"` header, never followed off `huggingface.co`),
`.../tree/REV/DIR` (one file's entry for `fetch`), `/api/datasets/ID/parquet`.
* **Verified live:** search (datasets, models, `author=nvidia`), detail, tree incl. pagination and LFS oids, parquet listing, the
  `gated` field (`"manual"`, `"auto"`), `usedStorage`, `cardData.license` and the `license:` tag, a null licence (ClimbMix). `resolve` of
  `gvlassis/ClimbMix` (3315 files, 3313 with sha256, 2 s) and `fetch` of a 90 KB LFS file (sha256 matched the hub's oid) were run through the
  CLI; the gated refusals of `resolve` and `fetch` were run live on `severo/test_gated`.
* **Fake-tested:** `HF_TOKEN` handling (header only when set, never in the URL), a 401 from the tree of a gated repo with a token, an
  off-hub `Link` header, 404/500 handling.
* **Unverified:** a gated repo *with* a token that has been granted access (no token on the box); `fetch` of a gated file; very large
  trees beyond the 200-page cap.
* Auth: `HF_TOKEN` is honoured when set and never required. A gated repo is reported gated; `resolve` and `fetch` refuse it unless a token
  is present, and still stop if the hub answers 401/403. The gate is never worked around.
* Rate: Hugging Face's own header said `500 requests per 300 s`; the client spaces calls to a host by 0.5 s and honours `Retry-After` on a 429 once.

### Kaggle (`kaggle`)
`GET https://www.kaggle.com/api/v1/datasets/list?search=Q&page=N` (20 per page) and `.../datasets/view/OWNER/SLUG`.
* **Verified live:** both endpoints answered **200 without credentials** (2026-10-30) and returned the fields the parser reads (`ref`,
  `title`, `subtitle`, `totalBytes`, `licenseName`, `lastUpdated`, `downloadCount`, `voteCount`, `url`, ...). Kaggle's documentation
  (github.com/Kaggle/kaggle-api, kaggle.com/docs/api) was fetched; it describes the CLI credential methods (`kaggle auth login`,
  `KAGGLE_API_TOKEN` / `~/.kaggle/access_token`, legacy `~/.kaggle/kaggle.json`) and does not spell out the REST scheme, so the REST
  authentication below is from convention, not from a verified statement.
* **Fake-tested / unverified:** HTTP basic auth (`KAGGLE_USERNAME` + `KAGGLE_KEY`, or `kaggle.json`) is built and checked against a fake
  (header value, never on an argv or in a cache key); bearer auth (`KAGGLE_API_TOKEN`, `~/.kaggle/access_token`) is **unverified**. There are no
  Kaggle credentials on the development box, so no authenticated request was ever made.
* **Without credentials the provider returns a clear "credentials required" error and makes no request**, not an empty list.
  `CORPUSFORGE_KAGGLE_ANON=1` lets it try anyway (it worked when probed; the record's `provenance.note` says it was fetched without
  credentials). Kaggle may close that at any time. A 401/403 is reported as credentials required.
* Records: `revision` stays null (Kaggle versions are integers), `access.auth_required` is true (downloads need an account),
  `terms_acceptance` is null. Datasets only; the models API is not implemented.

### NVIDIA
* `nvidia-hf`: Hugging Face with `author=nvidia` (Nemotron, ClimbMix, ...). Same status as Hugging Face above.
* `nvidia-ngc`: `GET https://api.ngc.nvidia.com/v2/search/catalog/resources/{MODEL|DATASET}?q={"query":"...","pageSize":N}`.
  **Verified live: it works without an API key** (HTTP 200 for `MODEL`, `CONTAINER`, `COLLECTION`, `HELM_CHART`, `DATASET`; `RESOURCE` is
  a 400; the older `https://api.ngc.nvidia.com/v2/search?q=` answers 401 "Not Authenticated"). `NGC_API_KEY` is therefore not used (and
  the scheme for sending it to the search is unverified). If NGC starts answering 401/403 the provider says "credentials required" and
  returns no results. The payload has no licence field, so licence is null/unknown with a `provenance.note`; `revision` stays null (the
  `latestVersionIdStr` label goes to `extra`). The `DATASET` type returned 0 hits for `nemotron` (NGC hosts mostly models), so dataset
  search through NGC is verified to work and to be mostly empty. `show` is a search for the name that must match the resource id exactly
  (no per-resource endpoint was verified). Search only: downloading from NGC is not implemented.

### pirateface.co (`pirateface`)
A magnet index of openly licensed models, mostly synced from Hugging Face. **Search only; no torrent is downloaded.** Only the site's
documented terminal search is used, `GET https://pirateface.co/s/QUERY` (words joined with `+`); `/api` is disallowed by the site's
robots.txt and is never touched, and the HTML UI is not scraped.
* **Verified live:** the response format: one model per line, `name  size  N seeds  magnet:?xt=urn:btih:HASH&tr=...&ws=https://pirateface.co/api/ws/OWNER/NAME/REVISION/`;
  size is rounded (`56 GB`) or `-`; an empty search prints `No torrents match "..." yet.` (parsed as an empty result; text that has lines but
  no parsable ones is an error, so a format change is loud).
* What the listing does **not** carry: no licence and no "Rescued" marker. The site's home page says Rescued models are those whose
  original Hugging Face upload was removed and that Gemma, LFM, Muse and Qwen Community magnets appear only after terms are accepted.
  So by default: `licence.class: unknown` with a `provenance.note` saying why, `terms_acceptance: null`, `extra.rescued: null`,
  `size_bytes: null` (the rounded display goes in `extra.size_display`), `extra.info_hash`, `extra.seeders`, `extra.magnet`.
* `revision` is the 40-hex last segment of the web-seed path (the site's pinned Hugging Face commit; the URL is parsed, not fetched).
  `mirror_of` = `{id: hf:models/OWNER/NAME, revision, verified: false, basis: ...}` is therefore the site's claim, not a check.
* `--enrich` looks each hit up on Hugging Face (public API, not pirateface): a 200 supplies the licence and sets `terms_acceptance` for
  Gemma/LFM/Muse/Qwen/Tongyi-style licences, and `mirror_of.verified` becomes true only when the Hub's head commit equals the web-seed
  revision. A 404 leaves the licence unknown and the note says the page is gone, "consistent with Rescued but not asserted". **Not done:** a
  sha256 comparison of files between pirateface and Hugging Face (pirateface's file checksums are behind `/api`, which robots.txt disallows).
* Fake-tested: the enrichment paths (200 gemma, 404) use responses I wrote.

### schema.org JSON-LD (`schema-org`), the data Google Dataset Search indexes
Google Dataset Search has no public API and its UI is never scraped. Publishers embed schema.org/Dataset JSON-LD; this provider reads it.
* `parse_schema_org_datasets(html: &str, page_url: &str) -> Vec<DatasetRecord>` in `src/catalog/schemaorg.rs` is **pure** (no I/O, no clock;
  `retrieved_at` and the HTTP half of `provenance` are left empty, `stamp()` fills them), so webfold can feed it rendered pages. It reads every
  `<script type="application/ld+json">` block, takes `Dataset` nodes from a top-level object or array, `@graph`, and `DataCatalog.dataset`
  (also `@type` arrays and `schema:Dataset` / `http://schema.org/Dataset`), ignores every other node type, skips a malformed block
  (no panic; note the shared JSON parser is strict, so a block with a duplicated key is skipped too), and reads `name`, `description`,
  `license` (string, object or list; URLs are mapped), `distribution[].contentUrl/encodingFormat/contentSize`, `identifier`, `sameAs`,
  `dateModified`, `creator`, `keywords`, `inLanguage`, `isAccessibleForFree`. `size_bytes` is the sum only when every listed file states a size.
* `corpusforge search --source schemaorg --pages FILE` (one https URL per line) fetches the pages: https only; `/robots.txt` is fetched once
  per host and honoured (groups, `Allow`/`Disallow`, `*` and `$`, longest match, the `corpusforge` group over `*`); a disallowed path is
  never requested; robots.txt 404 means no restrictions, 5xx or a transport failure means the host is treated as disallowing everything
  (RFC 9309). Skipped pages are reported. Hits are filtered by the query words over title, description and tags.
* **Fake-tested only:** the fixtures are pages I wrote following schema.org's examples; no real publisher page was fetched.

## Transport, rate limit, cache

* HTTP is behind the injectable `Http` trait; tests use `FixtureHttp`. The real client is `CurlHttp`: `curl` with an **argv, never a shell
  string**, https only (`--proto =https --proto-redir =https`, 3 redirects), a `corpusforge-catalog/0.2 (+https://github.com/webfold-ai/corpusforge)`
  User-Agent, and headers (so any token) passed on **stdin as a curl config**, never in the process list. Same pattern as
  `webtrainer-harness/src/providers/mod.rs`.
* Per-host rate limit (`RateLimiter`, injected `Clock`): 0.5 s between requests to a host, 1 s for pirateface.co and kaggle.com; one polite retry after `Retry-After` on a 429.
* Result cache on disk (`$CORPUSFORGE_CACHE`, else `~/.cache/corpusforge/catalog`), keyed by sha256 of the request (URL plus whether it was
  authenticated; **never the secret**), TTL 1 hour (`--cache-ttl`, `--no-cache`). Only 2xx responses are cached.
* The sha256 of every response body is recorded in `provenance.response_sha256`.

## `sources.json` and the rest of corpusforge

`corpusforge resolve ID [--revision SHA] --out sources.json` writes `{"schema":1,"sources":[RECORD,...]}`: the record at a pinned commit
with every file, its size and its sha256, the licence, the access flags, `retrieved_at` and the provenance. An existing file is updated
(an entry with the same id is replaced). A gated repo is refused without `HF_TOKEN` and nothing is written.

* `compile in.jsonl outdir --seal --sources sources.json`: a loose record whose `repository` (or `source`) is `hf:owner/name` or `owner/name`
  of a resolved entry gets `source`, `repository`, `revision` (the pinned commit) and `licence` (the SPDX id, else the raw string, else
  `unknown`) where they are empty, and a `corpusforge-resolve` step in `transformation_history` (version `owner/name@sha`). A revision the
  record already carries that differs from the pin is an error. The manifest gets a `sources` list (id, revision, content hash) only when
  sources were given, so other manifests keep their hash. `--sources` without `--seal`, or with no record naming a resolved source, is an error.
* `slice build|fixed ... --sources sources.json --source-id ID`: `--source-rev`, `--licence` and `--gated` come from the pinned entry (a hand-given
  flag that disagrees is an error) and the manifest's `source` block gains `catalog_content_hash`. This replaces hand-writing
  `--source-id gvlassis/ClimbMix --source-rev 15905979e830dc1a9dc91ce2587a9c2b8fa62424`.
* `audit <name> DIR --sources sources.json`: also checks that records naming a resolved dataset carry its pinned revision and licence and that
  no `hf:` repository is missing from the file; writes `DIR/audit-sources.json`; exit 2 on a problem.
* `fetch ID --file PATH --out FILE`: size cap before the first byte (`--max-bytes`, default 2 GiB), `curl -C -` into `FILE.part` (resumable; an
  already complete `.part` is not re-requested), sha256 of the finished file compared with the hub's LFS oid (mismatch deletes the part), then rename.
  A file with no LFS oid (small files) is refused unless `--allow-unverified`, and then reported as UNVERIFIED. Gated repos need a token.

## Tests

`cargo test --test catalog_providers --test catalog_schemaorg --test catalog_integration --lib catalog` run offline against the recorded
fixtures. One optional live test: `CORPUSFORGE_LIVE=1 cargo test --test catalog_live -- --nocapture` searches Hugging Face for
`climbmix`, checks `gvlassis/ClimbMix` is returned and that `--revision 15905979e830dc1a9dc91ce2587a9c2b8fa62424` pins exactly that sha.
