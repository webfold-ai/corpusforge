# Attribution of priors and lifted code

Not legal advice. Findings about lifted or adapted code need review by counsel before publication.
Anything not verified is marked **UNVERIFIED**. Produced by a repository audit on 2026-11-29 from the source
comments and git history; it records what the files say, not what the authors intended.

## Code ported or modelled on other projects

| # | What | Source | Licence | How much was read or copied | Permission |
|---|------|--------|---------|-----------------------------|------------|
| 1 | `src/quality.rs`: `GopherQualityFilter`, `GopherRepetitionFilter`, `C4QualityFilter`, `FineWebQualityFilter` | [huggingface/datatrove](https://github.com/huggingface/datatrove) `pipeline/filters/{gopher_quality_filter,gopher_repetition_filter,c4_filters,fineweb_quality_filter}.py` | Apache-2.0 (checked on GitHub 2026-11-29) | **Adapted (ported Python to Rust)**: same default thresholds, rule order and reject-reason strings; NLTK tokenisation replaced by rule-based approximations. The module header states it is a port. The Python source was therefore read in detail. Not verified verbatim-line-by-line. | Apache-2.0 permits this with notice retention and a statement of changes (section 4). This repository now carries a NOTICE entry; per-file attribution headers in `src/quality.rs` are present in prose. **UNVERIFIED**: whether datatrove ships a NOTICE file that must be reproduced; counsel review recommended. |
| 2 | `src/minhash.rs`: MinHash/LSH near-duplicate clustering | datatrove MinHash dedup (same repository) | Apache-2.0 | **Reimplemented**: header says "modelled on" datatrove; hash family (splitmix64, fixed seeds), the hashtrinity table and the two-stage sharded form are different. How much of datatrove's code was read is **UNVERIFIED**. | As above. |
| 3 | `src/shard.rs`: rank / world-size task model with completion markers | datatrove task model | Apache-2.0 | **Reimplemented from the concept** ("follows datatrove's task model") | As above. |
| 4 | `src/coreset.rs`: farthest-point (max-min) selection | Gonzalez, "Clustering to minimize the maximum intercluster distance", Theoretical Computer Science 38 (1985) | n/a (algorithm) | Reimplemented; incremental min-distance optimisation is local | n/a |
| 5 | `src/catalog/*`: client code for the Hugging Face Hub API, Kaggle API, NVIDIA NGC, schema.org/robots.txt, and the pirateface.co terminal search | Public HTTP APIs of those services | Service terms apply, not code licences | API usage only; no code copied found. Terms of service of each service (and of pirateface.co, a magnet-link index) have **not** been assessed: **UNVERIFIED, counsel review recommended** | n/a |
| 6 | Dedup / filtering thresholds and rules | Rae et al. 2021, "Scaling Language Models: Methods, Analysis & Insights from Training Gopher" (arXiv:2112.11446); Raffel et al. 2020, C4 (arXiv:1910.10683); Penedo et al. 2024, FineWeb (arXiv:2406.17557); Broder 1997, "On the resemblance and containment of documents" | n/a (papers) | Rules implemented through datatrove's implementation (item 1), not independently from the papers | n/a |
| 7 | Audit statistics: point-biserial correlation, Cohen's kappa, Jensen-Shannon divergence, MinHash/LSH banding probability | Standard statistics; Leskovec, Rajaraman, Ullman, *Mining of Massive Datasets* (banding) | n/a | Reimplemented from the definitions | n/a |
| 8 | RFC 9309 (robots.txt), RFC 8288 (Link header), RFC 3986 (percent-encoding) subsets | IETF RFCs | n/a | Reimplemented | n/a |

The deleted planning document `REFINERY-PARITY-AND-MIGRATION.md` compared this project to datatrove, DCLM
(MIT), NeMo Curator (Apache-2.0), scrapy and frontera; it was a comparison of feature sets, not a source of code.

## Vendored directories and forks

None. `tests/fixtures/catalog/` holds recorded HTTP responses from third-party services (Hugging Face, Kaggle, NGC,
pirateface.co); their redistribution terms are **UNVERIFIED**.

Dependencies and their licences: [`THIRD-PARTY-LICENSES.md`](THIRD-PARTY-LICENSES.md).
