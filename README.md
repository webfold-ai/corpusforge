# corpusforge

![corpusforge social preview](assets/social-card.png)

One CLI for the corpus-governance pipeline: **extract → scan/redact → ontology → corpus → adapt → AIBOM**.

`scan` and `redact` are native and offline — they link [`pii-core`](https://github.com/sanguinehost/pii-svc)
(deterministic regex/checksum PII, the trufflehog/rusty-hog-class secret detectors, and the operator
identity denylist; NER off). PDF extraction, chunking, dedup, coreset selection, and Auto-trace
adaptation are native library calls; non-PDF extraction, ontology, and AIBOM still orchestrate the
existing external tools.

```text
corpusforge scan    <path>            find secrets + PII (offline); exit 2 if any found  (CI gate)
corpusforge redact  <in> [-o out]     replace every detected span with [ENTITY_TYPE]
corpusforge extract <args…>           PDF native; non-PDF → extract4llm
corpusforge ontology <args…>          → the ontology tagger
corpusforge corpus  <in> <out> [--target F]   chunk → dedup → coreset
corpusforge adapt   <trace-dir-or-file> <out.jsonl> --kind K --name N [--input-field F]
                                      Auto trace JSONL → redacted witness rows
corpusforge aibom   [-o out]          → AI-BOM / SBOM generator
corpusforge pipeline <src> <out>      extract → scan → redact → corpus → AIBOM, end to end
```

The adapter emits JSONL rows with `text`, `class`, `label`, `kind`, `name`, and `trace_id`. Repeated
inputs with conflicting labels are dropped instead of guessed. Example:

```sh
corpusforge adapt ./auto-traces ./router-witnesses.jsonl \
  --kind tool_call --name route --input-field prompt --target 0.25
```

Identity terms for `scan`/`redact` come from `PII_IDENTITY_FILE` (one `term<TAB>ENTITY_TYPE` per
line) or `PII_IDENTITY_TERMS` (see `pii-core::identity`).

## Build

`pii-core` is a **path dependency** (`../pii-svc/crates/pii-core`); check out
[`sanguinehost/pii-svc`](https://github.com/sanguinehost/pii-svc) beside this repo:

```text
<workspace>/
  pii-svc/         # provides pii-core
  corpusforge/     # this repo
```

```sh
cargo build --release
PII_IDENTITY_FILE=identity.tsv ./target/release/corpusforge scan ./some/dir
```

(Until `pii-svc`'s identity/secret detection lands on `main`, build against its
`feat/identity-denylist` branch.)
