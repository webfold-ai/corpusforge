# Provenance statement: implementation of a prior project

Not legal advice. This is a record, not a warranty. Statements marked **OWNER-STATED** were not verified unless a check is listed.

**This repository is not described as a clean-room implementation.** Its own source says `src/quality.rs` is a **port** of
datatrove's quality filters (same default thresholds, rule order and reject-reason strings), and that `src/minhash.rs` and
`src/shard.rs` are *modelled on* datatrove. The accurate public wording is: the document quality filters are a Rust port of
Hugging Face datatrove's, and the near-duplicate and sharding stages are modelled on datatrove's design (maintainers' description in the source).

| Item | Detail |
|---|---|
| Prior work | **huggingface/datatrove**, <https://github.com/huggingface/datatrove>, Apache-2.0 (checked on GitHub 2026-11-29). Files named in `src/quality.rs`: `gopher_quality_filter.py`, `gopher_repetition_filter.py`, `c4_filters.py`, `fineweb_quality_filter.py` |
| Specification / documentation read | The Python source of those four files (the port names them), and the datatrove MinHash dedup design. Papers: Gopher (arXiv:2112.11446), C4/T5 (arXiv:1910.10683), FineWeb (arXiv:2406.17557) |
| Language | Rust (upstream is Python). Different language, but a port is a derivative work under Apache-2.0, so notice retention applies (`NOTICE`) |
| No code copied | **Not applicable to `quality.rs`** (it is a port). For `minhash.rs`/`shard.rs`: **OWNER-STATED, UNVERIFIED** |
| Licence of upstream | Apache-2.0 (permissive; no GPL involvement) |

## Checks the audit ran (2026-11-29, upstream at depth-1 HEAD)

- **Exact-line overlap** (35+ character lines, Python vs Rust): 0 matching lines, as expected across languages. This does not
  test a port; the reject-reason strings and default thresholds are shared by design and documented.
- Error strings and comment text were not compared. Counsel review recommended for the port.
