# Regional website discovery (Tasmania-first)

A repeatable complementary source for CorpusForge, not a prospecting list or a replacement for the ABR registry. The public Tasmania extract from Geofabrik (OpenStreetMap contributors, ODbL-1.0) has website fields and business/place category tags. Only the exact hostname, broad sector, approximate regional cohort, contributing map object identifier and website-tag type are retained. No individual names, emails, telephone numbers, street addresses, precise coordinates, paths, or contact harvesting. Website observations are not verified ownership, unique companies, or reachability. Names and ABNs require a separate verified registry/site evidence join; never infer from a mapped place. Broad sectors are not ANZSIC assignments.

## Real first run
Source snapshot 2026-12-28T21:21:02Z; 54,639,279 bytes, SHA-256 in baseline.json. 1,924 mapped objects, 1,136 distinct hosts (957 .au); 1,102 total / 923 .au absent from the earlier 5,412-host exact corpus snapshot, 34 overlap. Includes Hobart, Launceston, Devonport, Ulverstone, St Helens, Burnie, rural and offshore towns. Distinct hosts overlap across locality and category buckets. Nearest named town within a bounded radius is approximate (not official town/LGA boundary), explicit matching locality tags are preferred when consistent with geometry; otherwise unassigned Tasmania. Way location is a representative first available node, not address. Relations without locality evidence remain unassigned.

The initial derived observation archive and manifest are stored separately under the existing private R2 bucket webfold-au-retrievability:
```
regional/odbl/osm/tasmania/2026-12-28-c540e79430c061968f1e645af770315220/observations.ndjson.gz
regional/odbl/osm/tasmania/2026-12-28-c540e79430c061968f1e645af770315220/manifest.json
```
Both objects verified by readback. The public leaderboard pointer is unchanged. ODbL attribution and share-alike requirements attach to this source-derived dataset; do not incorporate it into a proprietary redistributable dataset without a compliant separation and release policy. See https://www.openstreetmap.org/copyright. No scores or audit receipts fabricated. Source URL https://download.geofabrik.de/australia-oceania/australia/tasmania.html.

## Refresh
```sh
python -m pip install -r requirements.txt
python -m unittest -v test_collect
python refresh.py --previous baseline.json --out candidate
```
A candidate-only weekly GitHub action (16:27 UTC Sundays) also has manual dispatch and runs on relevant PR changes. It becomes scheduled on the default branch, not while this remains a draft PR. One compressed source download per run, 80 MB input ceiling, 180-second fetch and 180-second extract ceilings, 12-minute workflow timeout, read-only repository permissions, no secrets needed. Output contains only the digest-verified gzip, manifest, and refresh status, 14-day artifact retention. Failure, staleness, or unusually changed coverage fails closed; unchanged exact-source replay reports unchanged. No R2 writes or production deployment by scheduled CI. The scheduled job compares with the prior successful candidate manifest; the initial committed baseline is only its first-run fallback. Promote only after the separate ODbL ingestion path verifies readback, then update that path's own pointer. Existing proprietary corpus pointer is never modified by this job.

## Next integrations
In the existing Webfold stack, treat each host as a CorpusForge source observation (not a CRM record). Reuse webfold-seo from webfold's crates/webfold-seo for fetched and rendered receipts, explicitly separate accessibility automated checks from WCAG conformance. Reuse cached Common Crawl content and content hashes first; only fetch missing or changed public pages using existing crawler policies, consume bounded time/bytes and honour exclusions. Assign audit cohorts according to evidence, with source and profile version. A separate signed receipt gate must precede ranking. Telos/Nexus can dispatch candidate validation and then run the existing packer with a correctly licensed approved snapshot. This PR does not schedule live browser audits, grant credentials, or claim all state businesses are represented.

## Independent Overture Places collection (permissive source)

The 2026-12-16.0 release contains 16,593 distinct mapped places with 16,594 admitted place/website observations, 11,737 unique exact hosts (8,975 .au). Downloaded only 9,589,289 bytes in 62 exact range requests from a 787 MB Parquet object, or about 1.22% of that object. STAC selects the Tasmania-intersecting asset; Parquet bbox statistics select ten row groups. Only the website, locality/region/country (not street addresses), bbox, source licence, category, confidence, operating status and place ID columns are projected. Output has no contact fields, names or coordinates. Inclusion requires explicit AU-TAS/TAS region plus bbox, known category, non-closed status, host normalization and every contributing source licence in the CDLA-Permissive-2.0/CC0-1.0 allowlist. 5,055 website-bearing records were excluded by licence gate (including Apache sources pending notice packaging). Source and release evidence recorded in overture-baseline.json. Counts reflect observed places, not confirmed registered businesses.

Across independent OSM and Overture sources: 12,229 distinct exact hosts, 9,384 .au, 12,084 absent from the previous 5,412-host corpus (9,244 .au). 644 overlap between sources. No ODbL data was merged into the permissive source or production leaderboard. Regional Overture labels are exact source locality labels; OSM town proximity cohorts are separate and not directly additive.

The permissive dataset is packaged into 24 independent host-sorted gzip objects, 834,382 bytes total excluding manifest/licence files. Manifest includes per-shard host ranges, counts, compressed and raw SHA-256, plus exact-locality and category counts. R2 prefix `regional/permissive/overture/tasmania/2026-12-16.0/`; upload shards, verify byte readback, then upload the manifest and licence texts. No change to the leaderboard pointer. For local exact-host queries, only one shard is decompressed:
```sh
python query_overture.py /private/pack --host example.com.au
python query_overture.py /private/pack --localities
python query_overture.py /private/pack --categories
```
This is a local/R2-format operator query, not a production MCP endpoint yet. The workflow compares the latest catalogue release and skips unchanged release data, fetches approved STAC item metadata for a changed release and enforces geographic row-group/byte/request ceilings, then packages candidate shards. It retrieves the preceding successful scheduled candidate manifest as a moving watermark (fails closed if the artifact is unavailable); first run uses the committed baseline. OSM and Overture remain independently attributed; full license text from SPDX license list data is bundled in artifacts. Source attribution: Overture Maps Foundation, https://overturemaps.org; individual provider names and licenses are in the manifest. See https://docs.overturemaps.org/attribution/. License text source https://github.com/spdx/license-list-data/tree/main/text. No automatic public data promotion or live browser auditing.

## Separate public place candidate

`refresh_places.py` uses the same approved Tasmania Overture discovery and the existing licensed place collector, with the independent 28,102-place historical baseline and its own full validated candidate. It does not replace the host-only observations or merge ODbL data. Use `python refresh_places.py --baseline place-baseline.json --out place-candidate` (optionally `--previous` pointing at the verified prior complete pack). The weekly workflow's separate job stages a place pack with an explicit validation/refresh receipt and no public mutation; PR runs are synthetic for this lane. Promotion, archive retention and distinct staged/public manifest readback checks are documented in `../leaderboard/explorer/README.md`. No live schedule or promotion is installed by the draft branch.
