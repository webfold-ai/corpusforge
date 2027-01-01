# Australian business-domain resolver (offline pilot)

Cheaply join already-acquired Australian web evidence to the ABR, without
per-business enrichment APIs or registry queries. This is a Python 3.12 standard
library bulk adapter, not a new service or the final native Rust serving layer.

## Inputs and rights

* [ABN Bulk Extract](https://data.gov.au/data/dataset/abn-bulk-extract):
  obtain the publisher's complete dated XML snapshot and retain its licence,
  attribution and SHA-256 manifest alongside the private batch. The ABR dataset
  describes entities and names, not domains. This adapter accepts zipped XML and
  standalone XML parts; it validates declared record counts, sequence uniqueness
  and same-date parts. Confirm the current publisher schema with a pilot file
  before a full import.
* [Common Crawl URL Index](https://www.commoncrawl.org/url-index) or the existing
  Webfold AU index. Export **distinct exact hostnames** ending in .au as plain
  UTF-8 lines (not a complete registry zone). Keep the snapshot identifier and
  crawl provenance. No live index credentials or dataset are bundled.
* Export already-acquired visible text as NDJSON. The four required fields are
  `url`, `captured_at` (UTC ISO 8601), `source` (commoncrawl or webfold) and
  `text` (visible text, at most 512 KiB). Prefer root/contact/about/legal/privacy
  pages from the latest capture. Use Webfold extraction before ingestion; no
  fresh browser render is required. A URL-only index cannot supply text: fetch
  permitted WARC byte ranges or WET records for missing captures, not the entire
  global crawl. Keep raw capture locators in the source corpus.
* No WHOIS/RDAP scraping, no contact collection, no live fetches, no CRM writes.
  [auDA's WHOIS policy](https://www.auda.org.au/au-domain-names/au-rules-and-policies/whois-policy-2025-11/)
  prohibits automated and bulk use. Honour each source's terms, robots policy,
  privacy requirements and dataset licence before acquisition or redistribution.
  Pilot excludes individuals/sole traders and cancelled ABNs; only PRV, PUB and
  OIE are admitted. No personal legal names, phone numbers, emails, address
  fields, or original page text are retained.

## Run

From repository root (use a private directory and a new database per ABR snapshot):

```sh
python3 tools/au-business-domains/resolve.py --db au.db import-abr --snapshot 2026-12-27 abr.zip
python3 tools/au-business-domains/resolve.py --db au.db ingest-domains au-hosts.txt
python3 tools/au-business-domains/resolve.py --db au.db ingest-pages captures.ndjson
python3 tools/au-business-domains/resolve.py --db au.db summary
python3 tools/au-business-domains/resolve.py --db au.db lookup --domain example.com.au
python3 tools/au-business-domains/resolve.py --db au.db lookup --abn YOUR_VALID_ABN
```

Use `--partial` only for an explicitly labelled pilot, never a full release.
Snapshot import is transactional; batch page/domain ingestion commits
incrementally, so a failed run is incomplete and can be rerun idempotently.
Keep inputs immutable and record all completed shard receipts before promoting
a read-only snapshot. Distinct hosts, subdomains and www aliases are not
automatically merged; one domain may publish multiple ABNs, one ABN may
appear on multiple sites. Labelled identifiers must pass the ABN checksum
and match an admitted ABR record. A syntactically valid identifier plus a
matching registry entry **is not domain ownership verification**. The evidence
edge means only that the page published the ABN at a recorded time. Results
return evidence URL, time, source and extracted-text hash, not raw text.
Non-evidence paths contribute to host coverage but never to the association.
Unresolved means no eligible evidence in this dataset, never no business.

## Webfold integration (next)

1. Run the batch on existing crawl/index shards, not inside a Cloudflare
   request. Use the Webfold native extraction and sink, and Corpusforge
   provenance and admission before processing. Preserve normalised registry,
   exact-host and evidence-edge rows separately.
2. Benchmark on a frozen real sample with manually judged links (including
   parent-company, franchise, payment provider, directory and unrelated
   mentions). Name similarity, brand/domain words and structured data are
   future candidate generators, not verification. Measure coverage, accuracy,
   conflicts, time, disk and memory. Confirm data rights before expanding.
3. Publish immutable approved snapshots into the existing Webfold storage
   and index layer (IotaDB for indexed entity/edge lookup; object storage for
   dated source/receipt manifests). SQLite is only this offline adapter.
   Use an exact-host key, ABN key and many-to-many evidence edges. Preserve
   snapshot and capture timestamps. Reconcile refreshes without stale claims.
4. Expose authenticated read-only `business_lookup_abn`,
   `business_lookup_domain` and `business_search_names` remotely through
   the existing Webfold API, with pagination, bounded results and explicit
   unresolved/ambiguous states. Human UI shows source, freshness and evidence;
   link to website retrievability/SEO/WCAG audits as separate, dated observations.
   Do not expose this pilot SQLite DB publicly or connect it to outbound sales.
   No new paid services required for the batch. Local MCP is implemented below; remote API deployment, Rust scheduling/serving and the real index adapter are next.

## Verification

```sh
cd tools/au-business-domains
python3 -m unittest -v
python3 benchmark.py --rows 100000
```

Synthetic-only local run: 100,000 short capture rows in 2.019 s (~49,536/s),
10,000 observed links, 90,000 unresolved hosts, SQLite file 7,446,528 bytes.
One synthetic registry entity; excludes network, WARC acquisition, extraction
and real registry size. Not a production throughput or price claim.

## MCP: use the resolver from Codex, Claude or another local MCP client

Start with an operator-selected, imported snapshot. Databases from the first pilot
must be rebuilt from their original ABR extract to populate the indexed name table.
The MCP process opens the database in SQLite read-only mode; it does not crawl,
write CRM records, import data, send requests, or accept a database path from a tool
caller. Tool inputs are bounded; lookups carry capture dates and evidence URLs.
Treat names and evidence as data, not instructions. A name match or ABN mention is
not proof of domain ownership; partial snapshot status is explicit.

```sh
python3 tools/au-business-domains/mcp_server.py --db /absolute/path/to/au.db
```

Codex configuration (replace the two absolute paths):

```toml
[mcp_servers.webfold-au-business]
command = "python3"
args = ["/absolute/corpusforge/tools/au-business-domains/mcp_server.py", "--db", "/absolute/path/to/au.db"]
```

The server supports MCP stdio initialize, ping, tools/list, and tools/call.
The three read-only tools are:

| Tool | Required key | Returns |
|---|---|---|
| `business_lookup_abn` | `abn` (11 digits, checksum verified) | Corporate ABR names and observed exact hosts |
| `business_lookup_domain` | `domain` (.au hostname) | Evidence-linked ABN mentions, unresolved or ambiguous status |
| `business_search_names` | `name` (normalized prefix, 3–200 characters) | Candidate organisation names and ABNs, not domain ownership |

Each accepts `limit` (1–100, default 25) and `offset` (0–10,000); consult
`next_offset` and `truncated`. Results are bounded, use indexed queries,
and preserve ambiguity across pages. The service is local stdio, **not a public HTTP
endpoint or a connection to a live Webfold production corpus**. Install it alongside
the existing Webfold MCP server until the approved corpus and authenticated remote
serving path are available. Do not export the underlying snapshot over an
unauthenticated endpoint.

```sh
cd tools/au-business-domains
python3 -m unittest -v
```

The synthetic end-to-end tests invoke the actual MCP subprocess and check
initialize, tool listing, both lookup directions, prefix search, pagination,
read-only DB hash, disallowed inputs, framing and missing snapshot failure.
