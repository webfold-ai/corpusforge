# Webfold Australian Web Index

Production-facing entry point: https://webfold.ai/leaderboard (Cloudflare routes registered 2026-12-29). The public Webfold UI presents a distinct monochrome directory, comparison and evidence report. The separate existing Rust/WASM audit service remains the authority for comparable rank receipts. The front end must never manufacture scores, conflate local records with ABN entities, or imply WCAG certification.

## Commercial user journey

- A small business searches its domain, sees measured evidence or an explicit absent receipt, and opens Webfold's audit/monitor tooling. The full experience should be a single scan, a report, fixes, regression checks and optional monitoring.
- A sales/marketing user searches organisations locally and compares sectors/regions. Organisation-domain/ABN matches need source-backed identity evidence. An organisation record is not a lead. Contacts and CRM records should be separate, consent/purpose-gated and private. No outreach is sent.
- A developer starts from the same result and continues into crawl, scrape, document conversion, Corpusforge and IotaDB; use the shared Webfold API/MCP and eventually authorised Nexus jobs/artifacts. Do not create competing databases or parallel billing systems.

Free directory and bounded instant checks create a discovery channel. Meter refreshes, deep crawls, rendered audits, extraction, documents/artifacts and machine integration separately under the existing pricing/entitlement system. Offer monitoring and evidence-backed remediation to increase retention. No new pricing has been published. ABN resolution and scored coverage remain unimplemented in this UI; rank zero is not represented as a quality score.

## Real inventory and storage

Overture release 2026-12-16.0: 28,102 named place records, comprising 16,587 with a listed independent hostname, 10,985 with platform listings and 530 with no website listed. Not unique legal entities. Source metadata is not an audited domain ownership assertion. Collection selected eligible Tasmanian Parquet row groups (12,750,304 downloaded source bytes, 60 range requests); 8,165 unclear/incompatible source-license records were excluded. The 15 compressed public shards occupy 411,795 bytes, plus a 23,509-byte manifest. Source attribution and license texts are included. No emails, phone numbers, social profile links, precise coordinates or street addresses in the publication.

Data is in the existing private R2 bucket `webfold-au-retrievability`, immutable prefix `explorer/tasmania/2026-12-16.0-fe7ed4597c3b/`. All shard uploads were compared byte-for-byte with the R2 readbacks, and manifest version/count verified. UI fetches the public manifest and shards, embeds them in one cached HTML response for browsing; cache failures fall back to generation. The public route exposes narrow manifest and shard reads and native API status/ranking/domain queries only. This is a Tasmania-sized publication design; national expansion must use state/locality partitions and bounded server-side search, not embed four million records into a page.

## Reproduce and promote

Run `python regional/collect_places.py --items <approved Overture STAC selection JSON> --out <new raw output>` from the business-domain tools directory with existing regional dependencies. Package with `python leaderboard/explorer/package_places.py <raw output> <new publication output>`. Read the existing regional refresh and licensing workflows. Upload all public shards to a fresh immutable prefix, verify digests and manifest; change VERSION only after testing. Never overwrite prior published snapshots or publish arbitrary upstream attributes. This collector was run on the selected Tasmania source; the code recovered from the prior session has not been rerun after its reconstruction. A new refresh schedule is not installed by this PR.

Configure Worker `webfold-au-explorer` with R2 binding LEADERBOARD and service binding AUDITS to `webfold-au-retrievability-preview`. Use the existing native service receipt contract; no credentials go in source. The isolated front-end has no scanning side effects. Source license text files are bundled as text modules. Cloudflare deployment uses ES module upload metadata; the production worker routes are only `webfold.ai/leaderboard` and `webfold.ai/leaderboard/*`.

## Verification and outstanding work

Browser-verified preview: styled index, 28,102 records, Gradco search and report, two-record comparison. Direct preview JSON native status was verified (5,412 hosts, 0 comparable audit receipts). Native receipt collection, ABN joining, validated domain identity, industry benchmarks, report fixes from actual checks, live scanning, monitored recurrence, export and MCP business search need to be connected. No score or claim of no website is inferred. The execution/browser host disconnected during production verification; final compact-layout CSS changes and production domain render have not been browser-verified. The existing homepage and other routes were not changed.
