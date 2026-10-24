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
corpusforge corpus  <in> <out> [--target F] [--rank R --world-size W]
                                      chunk → dedup → coreset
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

## Sharded corpus runs

`corpusforge corpus IN OUT --rank R --world-size W` is one task of W. Each task reads the whole input and keeps the chunks whose
content hash (first 128 bits of SHA-256) falls in its partition, so every copy of a chunk meets on one task and the union of all
tasks' output is exactly what a single run keeps, in input order within each task. Output goes to `OUT.RRRRR-of-WWWWW` and a
`.done` marker holding the counts is written only after the file is in place; a task with a marker is skipped on rerun. Dedup
holds hashes in a hashtrinity `Table<u128, bool>`, not the chunk text, and is exact up to a 64-bit coordinate collision in the table (about n^2 / 2^65 over n unique chunks, so about 3e-4 at 1e8 chunks and 3e-2 at 1e9), whose only effect is dropping one unique chunk.

Still not scalable: the coreset (`--target`) is farthest-point selection over all of a task's sketches and is quadratic in the
number kept; it runs per task on that task's unique chunks. Quality filters and tokenized shard
output are not here yet.

### Near-duplicate detection (`src/minhash.rs`, not yet in the CLI)

`minhash.rs` is datatrove-style MinHash dedup for text chunks: word n-gram shingles (default 5), a fixed-seed 64-bit hash family,
14 bands x 8 rows, and banded union-find clustering through a hashtrinity `Table`. `signature`, `band_keys` and `cluster` expose each
step, and `cluster` returns each chunk's representative (the lowest index in its cluster). `dedup_near` keeps those representatives
in input order. Chunks shorter than the shingle size are one shingle. It is library code only: `corpus` does not call it yet, so the
CLI's output is unchanged.
