# Verified virtual references and R2 billing (2027-01-01)

No new dependency: Icechunk's own StorageConcurrencySettings controls per-object
request fanout. Default this Corpusforge R2 path to one request per object; native
deployments may opt into 1–18 with `--requests-per-object`. Every source byte remains
verified through the Zarr consumer before commit; no source payload copied into the repository.

The real Corpusforge fixture (16 shard/index objects, 4,194,624 bytes) served by a local
HTTP range store using Icechunk 2.6.1: three trials each, same verified bytes.
Default 18 concurrent requests: 288 GETs, median 19,666 ms; one request: 16 GETs,
median 136 ms. Tampering rejected. This loopback timing includes server concurrency
and queue overhead, so it is not a production-network latency prediction.

Actual managed R2 test: two verified tiny tokshard objects (74 and 24 bytes) written
to a QA prefix through Cloudflare's object API. Icechunk's HTTP store accessed them
through a test-only local relay that performed a real R2 GET on each read.
The default run used ten successful R2 GETs (490 bytes fetched by relay); optimized
run used two GETs (98 bytes fetched). Both snapshots referenced exactly 98 bytes,
copied zero source payload, and were verified before commit. Repository metadata
was in memory, not R2; this does not certify direct S3 signing or R2-backed metadata.

Provider analytics for the QA bucket in UTC (2026-12-31):
16:38 PutObject 2; 16:39 GetObject 1 (preliminary connector-format probe);
16:40 GetObject 6; 16:41 GetObject 4; 16:44 GetObject 2.
The counts match test instrumentation (two PUTs, one preliminary GET, ten default,
two optimized). Standard published rates $4.50/M Class A and $0.36/M Class B;
read-only marginal cost per million tiny snapshots: $3.60 -> $0.72 (80%).
Larger local range request counts, priced as R2 Class B if actually incurred,
$103.68 -> $5.76 per million snapshots (94.44% reduction). No storage, Worker,
DO, free allowance or invoice rounding included. The actual relay's wall time
includes API tooling and must not be used as S3 performance evidence.

Shared native inventory export:
`corpusforge-shard-sync index VERIFIED_CORPUS NEW_INDEX_DIR /path/to/wirefold-inventory`.
The verifier checks source bytes before export. Retain the returned root and source
revision in trusted state; compare two persisted roots with Wirefold's `diff`
or use `check` to validate an existing pinned manifest without rebuilding.
This does not replace the existing stock Negentropy v1 transport.
