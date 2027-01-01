# corpusforge

![corpusforge social preview](assets/social-card.png)

> **Preview build.** Research code, not published to crates.io (`publish = false`), no stability, compatibility or support guarantee, results not peer reviewed.

One CLI for the corpus-governance pipeline: **extract → scan/redact → ontology → corpus → adapt → AIBOM**.

`scan` and `redact` are native and offline — they link `pii-core` from
[`webfold-ai/terredactal`](https://github.com/webfold-ai/terredactal) (deterministic regex/checksum PII,
secret detectors in the style of trufflehog / rusty-hog, and an operator identity denylist; NER off). PDF extraction, chunking, dedup, coreset selection, and Auto-trace
adaptation are native library calls; non-PDF extraction, ontology, and AIBOM still orchestrate the
existing external tools.

```text
corpusforge scan    <path>            find secrets + PII (offline); exit 2 if any found  (CI gate)
corpusforge redact  <in> [-o out]     replace every detected span with [ENTITY_TYPE]
corpusforge extract <args…>           PDF native; non-PDF → extract4llm
corpusforge ontology <args…>          → the ontology tagger
corpusforge corpus  <in> <out> [--target F] [--rank R --world-size W] [--near-dup | --remove-list F]
                       [--quality gopher,c4,fineweb] [--chunk-bytes N]
                                      chunk → dedup → near-dup → quality filters → coreset
corpusforge neardup-keys <in> <prefix> --rank R --world-size W   sharded near-dup, stage 1
corpusforge neardup-reduce <prefix> --world-size W              sharded near-dup, stage 2 (writes PREFIX.remove)
corpusforge tokenize <in> <outdir> [--shard-tokens N]           byte-level token shards + manifest (verified)
corpusforge tokenize-verify <outdir>                            re-verify a shard directory
corpusforge slice   <inspect|extract|build|fixed|neardup|divergence> [flags]   (build with --features slice)
                                      parquet text → nested train rungs + held-out file + manifest, leak-checked
corpusforge adapt   <trace-dir-or-file> <out.jsonl> --kind K --name N [--input-field F]
                                      Auto trace JSONL → redacted witness rows
corpusforge compile <records.jsonl> <outdir> [--ratios 90:5:5] [--seal]   canonical records → six views + manifest + lineage
corpusforge audit   <golden|tokenize|provenance|family-split|leakage|replay|truncation|synthetic|all> <outdir>
                                      gate 1: lineage, provenance, split and leakage audits (PASS/FAIL, JSON report, exit 2)
corpusforge prefs-audit <outdir>      gate 6: SFT and preference data quality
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

## Australian business-domain resolver (pilot)

Join public organisational ABN records to explicitly published identifiers in already-acquired Australian web captures. See [the offline bulk adapter](tools/au-business-domains/README.md) for scope, usage and verification.

## Build

```sh
cargo build --release
cargo build --release --features slice      # adds `corpusforge slice` (parquet)
PII_IDENTITY_FILE=identity.tsv ./target/release/corpusforge scan ./some/dir
```

All dependencies are Cargo git dependencies pinned by semver tag on the `webfold-ai` org (see
`Cargo.toml`): `webfold`, `superdocuments`, `apeiron` (which now carries the former `hashtrinity`
crate in-tree as `apeiron::map::hashtrinity`), `guardfold` and `terredactal` (which provides
`pii-core`). Several of those repositories are not public yet, so an outside build still needs
access to them. Dependency licences are in [`THIRD-PARTY-LICENSES.md`](THIRD-PARTY-LICENSES.md).

## Sharded corpus runs

`corpusforge corpus IN OUT --rank R --world-size W` is one task of W. Each task reads the whole input and keeps the chunks whose
content hash (first 128 bits of SHA-256) falls in its partition, so every copy of a chunk meets on one task and the union of all
tasks' output is exactly what a single run keeps, in input order within each task. Output goes to `OUT.RRRRR-of-WWWWW` and a
`.done` marker holding the counts is written only after the file is in place; a task with a marker is skipped on rerun. Dedup
holds hashes in a hashtrinity `Table<u128, bool>`, not the chunk text, and is exact up to a 64-bit coordinate collision in the table (about n^2 / 2^65 over n unique chunks, so about 3e-4 at 1e8 chunks and 3e-2 at 1e9), whose only effect is dropping one unique chunk.

Still not scalable: the coreset (`--target`) is farthest-point selection over all of a task's sketches. It now costs
`O(keep * n)` sketch distances (the minimum distance of every candidate is kept up to date as items are selected; it used to
recompute against every selected item, `O(keep^2 * n)`), and returns exactly the same indices as before (`src/coreset.rs`
tests compare it with the old loop on random sketches, including heavy ties). All sketches are still held in memory and it runs
per task on that task's survivors.

### Near-duplicate removal

`corpusforge corpus IN OUT --near-dup` runs exact dedup, then MinHash clustering (`src/minhash.rs`: word 5-gram shingles, a
fixed-seed 64-bit hash family, 14 bands x 8 rows by default, `--shingle/--bands/--rows`, banded union-find) over the survivors and
keeps the lowest-index chunk of each cluster. It needs a single task: near-duplicates do not share a content hash, so they do not
meet on one rank, and `--near-dup` with `--world-size > 1` is refused with a pointer to the sharded form.

Sharded two-stage form, which fits the rank/world-size model:

```sh
for R in 0 1 2 3; do corpusforge neardup-keys IN PREFIX --rank $R --world-size 4; done   # each rank: band keys of its chunks
corpusforge neardup-reduce PREFIX --world-size 4                                          # writes PREFIX.remove
for R in 0 1 2 3; do corpusforge corpus IN OUT --remove-list PREFIX.remove --rank $R --world-size 4; done
```

Stage 1 hashes the chunks with `index % world == rank` (the index is the position in the trimmed, non-empty chunk list, the same
on every rank, so use the same `--chunk-bytes` everywhere) and writes one 24-byte record per chunk and band, then a `.done`
marker. Stage 2 reads every rank's file (it refuses a missing marker, a truncated file, disagreeing chunk counts or MinHash
parameters), unions chunks that share a (band, key) bucket and writes the chunk indices to drop. Tests (`src/minhash.rs`,
`src/lib.rs`) check that the removal list equals the single-process one for world sizes 1 to 64, in any record order, through
files, and that the union of the ranks' `--remove-list` outputs equals the single-process `--near-dup` output. Limit: stage 2 is
one process holding a table entry per distinct bucket and a union-find over all chunks, so its memory grows with chunks x bands;
only stage 1 and the final pass parallelize. Candidate probability for Jaccard similarity `s` is `1 - (1 - s^8)^14`, so the
result is a probabilistic near-duplicate filter, not an exact one.

### Data ladders: `corpusforge slice` (`src/slice.rs`, `--features slice`)

Builds the inputs of a data-size scaling ladder: for a corpus, train files of exactly N bytes of unique text that are nested
prefixes of one stream (1 MB, 8 MB, 32 MB, 128 MB, or whatever fits), one fixed held-out file, a `combined.bin` (the largest rung
followed by the held-out file, which is the layout `fold_scale --bytes N --held-bytes H` wants: it trains on the first N bytes of a
file and scores the last H bytes of the same file), `docs.tsv` and a `manifest.json` (byte counts and SHA-256 of every file,
source dataset id and revision, shard file names and SHA-256, document counts, per-label counts, licence string).

```sh
corpusforge slice inspect SHARD.parquet                       # schema, rows, row groups, codecs
corpusforge slice extract --parquet SHARD.parquet --out S.docs [--text-col text] [--group-col repo_name] \
        [--filter-col license --filter-in mit,apache-2.0 --label-from-filter] [--and-col language --and-eq Rust] \
        [--take N | --take-bytes B] [--probe-docs M --probe-out P.docs] [--label L] [--max-doc-bytes B]
corpusforge slice build --store S.docs[,T.docs] --out-dir DIR --name NAME [--held-bytes 4000000] \
        [--rungs 1000000,8000000,32000000,128000000] [--neardup] [--unit repository] [--source-id ID --source-rev SHA --licence STR]
corpusforge slice fixed --data FILE (--held-bytes H | --train-end OFFSET) --out-dir DIR --name NAME   # a split that already exists
corpusforge slice neardup --train FILE --held FILE [--chunk-bytes 8192] [--rungs N,M]
corpusforge slice divergence --store A.docs,B.docs            # byte-bigram Jensen-Shannon between labels (clusters)
```

* A document's identity is the first 128 bits of the SHA-256 of its text. `extract` drops exact duplicates; `--take`/`--take-bytes`
  keep the lowest keys, a uniform random sample that depends on content only. The parquet shard can be deleted afterwards:
  `S.docs.src` records its name, size and SHA-256.
* The split is at group level: a document by default, a repository with `--group-col repo_name`. Groups are ordered by
  `splitmix64(group)`; the first groups fill the held-out file (a group bigger than 20% of it, `--max-group-frac`, is never held
  out, it stays in the train pool), the rest feed the train stream. Exact duplicates across groups collapse to one copy before the
  split. `build` re-checks that no group and no key is on both sides and writes the counts into the manifest.
* Rungs cut the train stream at exact byte counts, so the last document of a rung can be truncated; documents are joined by two
  newlines. The output does not depend on the order of the input stores (tested).
* `--neardup` (and `neardup`, `fixed`) run corpusforge's own MinHash (`src/minhash.rs`) between the held-out units and the train
  units of each rung and report, per rung, how many held-out units share an LSH band with a train unit and how many have an
  estimated Jaccard of at least 0.5, 0.8, 0.95. Near duplicates are reported, not removed. `fixed`/`neardup` cut files into
  newline-ended chunks of at least 8192 bytes (document boundaries of a plain byte file are unknown).
* The parquet crate is an optional dependency (`slice` feature), so the default build does not pull it. The module has unit
  tests (`cargo test --features slice slice::`); they were run through a standalone driver, because the full crate does not
  build on the box this was written on (webfold dependency).

### Quality filters (`src/quality.rs`)

`corpusforge corpus ... --quality gopher,c4,fineweb` (also `gopher-rep`, or `all`) applies ports of datatrove's
`GopherQualityFilter`, `GopherRepetitionFilter`, `C4QualityFilter` and `FineWebQualityFilter`, with datatrove's default
thresholds, rule order and reject reasons (`gopher_short_doc`, `dup_para_frac`, `top_3_gram`, `line_punct_ratio`, ...); the
per-reason counts are printed. `C4` also rewrites a kept document to its kept lines, as datatrove does. Each rule has a
hand-built passing and failing document in the unit tests. Things to know:

* The unit of judgement is a chunk (1000 bytes by default, `--chunk-bytes`), because `corpus` has no document model; raise
  `--chunk-bytes` to judge document-sized pieces. Quality runs after dedup and near-dup, before the coreset, so the sharded and
  single-process near-dup forms keep the same chunks.
* datatrove splits words and sentences with NLTK. NLTK is not used here: `split_words` / `split_sentences` are rule-based
  approximations (punctuation split off, contractions split, `...` one token; sentences end at `.!?` plus whitespace plus a
  non-lowercase letter, except after common abbreviations and initials). Rules that count words or sentences can differ from
  datatrove on unusual punctuation. This port has not been compared with datatrove output on a corpus.
* The C4 bad-words list is not ported (datatrove's `C4QualityFilter` does not include it either).

### Tokenized shards (`src/tokshard.rs`)

`corpusforge tokenize IN OUTDIR --shard-tokens N` splits `IN` into documents on the `corpus` output separator
(`--delimiter` to change it; a file without it is one document), tokenizes with the byte-level tokenizer (vocabulary 256, id
`byte-256-v1`) and writes `OUTDIR/shard-NNNNN.bin` (little-endian `u16` token ids; `u32` when a tokenizer's ids exceed 65535),
`shard-NNNNN.idx` (document-boundary offsets, `docs + 1` little-endian `u64` token offsets) and `manifest.json` (tokenizer id,
vocab size, dtype, token and document counts, source SHA-256 and byte count, and per shard its token count, document count and the
SHA-256 of the `.bin` and `.idx`). Documents are never split across shards (a document longer than `N` is a shard of its own);
empty documents are skipped; the manifest is written last. After writing, the command reads everything back through the
verifying reader, and `corpusforge tokenize-verify OUTDIR` re-checks a directory later: the reader recomputes each file's SHA-256
before returning content, so a flipped byte is an error, as is a wrong token count, a bad index, a path outside the directory,
or totals that disagree. The tests cover the round trip, flipped bytes in `.bin` and `.idx`, truncation, tampered manifests and
the `u32` path.

## Data compiler and data-quality gates

`corpusforge compile` reads canonical artifact records (content-hash ids, source/repository/revision, a recorded licence string, family
labels, session/task/timestamp, parent artifacts, toolchain digest, verification status with the pinned verifier, transformation history)
and writes six views that all carry the lineage and one split per family: raw LM text, linked spec/implementation/proof records,
observation-masked trajectories, instruction/completion, preference pairs, and executable task descriptions. Splits are a function of
the duplicate/project family, so every descendant of an artifact lands in its root's split; failed proofs and compiler errors are kept as
`repair data` with their outcome. The output directory also holds `manifest.json` and `lineage.json` (data manifest hash, tokenizer hash,
commit, toolchain digest). See [docs/COMPILER.md](docs/COMPILER.md).

`corpusforge audit NAME DIR` runs one of eight gate-1 audits (golden-record cleaning, tokenisation round trip, provenance completeness,
duplicate-family split, temporal/task leakage, verification replay, truncation, synthetic-data lineage) and `corpusforge prefs-audit DIR`
is gate 6 (preference-pair and SFT quality). Each prints PASS or FAIL with counts and examples, writes a JSON report with `all_passed`,
`audit_version` and input hashes, fails closed, and exits 2 on FAIL. Replay and executable-check reruns execute shell from the data and
need `--allow-exec`. What each audit catches, what it cannot, and what was not run is in [docs/AUDITS.md](docs/AUDITS.md).

```sh
corpusforge compile records.jsonl out/ --commit "$(git rev-parse HEAD)"
corpusforge audit all out/ --allow-exec --benchmarks benchmark-hashes.tsv
corpusforge prefs-audit out/ --allow-exec
```

## Licence and attribution

Apache-2.0, see [`LICENSE`](LICENSE) and [`NOTICE`](NOTICE). The quality filters and the MinHash near-duplicate
stage are ports or models of Hugging Face datatrove's, and several algorithms come from published papers; what was
copied or reimplemented, and what is unverified, is in [`ATTRIBUTION.md`](ATTRIBUTION.md). Security reports:
[`SECURITY.md`](SECURITY.md). Contributing: [`CONTRIBUTING.md`](CONTRIBUTING.md).
