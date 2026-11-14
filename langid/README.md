# langid — language identification on the apeiron table (via wirefold)

A 70-language detector on the ptyktos substrate: a fixed character-trigram lift, a count fold, and
a closed-form background-subtracted read. The point of the exercise was to measure it against
`whichlang` and `whatlang-rs` on the same held-out rows in the same process; the findings and the
verdicts are on the Operately task, not in this file.

```sh
# 1. the corpora and the frozen split
python3 tools/prep_corpus.py
# 2. the fold: one pass, no gradient
cargo run --release -p langid-rs --bin langid-train -- \
    --train data/split/train.jsonl \
    --validation data/split/validation.jsonl \
    --model-out data/model.langid
# 3. quality, then speed, against both baselines
cargo run --release -p langid-harness -- eval  data/model.langid
cargo run --release -p langid-harness -- bench data/model.langid
```

## What is where

| path | what |
|---|---|
| `langid-rs/src/lift.rs` | the lift: codepoint to class, three classes to a 30-bit key, codepoint to writing system. A fixed type choice, nothing learned |
| `langid-rs/src/model.rs` | the detector: a `wirefold::CoordMap` trigram index, an 8 KB L1 membership filter, a local `Dense` adapter per-document count array, and the inverted posting list the read walks |
| `langid-rs/src/bin/langid-train.rs` | the training pass. A `wirefold::Table` Count face per language, one pass, closed form |
| `langid-harness/src/main.rs` | the interleaved three-way comparison. Allocation-free, refusals scored as misses |
| `tools/prep_corpus.py` | the corpora and the frozen train/held-out split |
| `tools/box-run.sh` | build, retrain and run on the 8-core box, in one step |

## Data and baselines

Neither is committed. `data/` and `ref/` are gitignored working inputs; `.gitignore` says so.

* **Held-out corpus** — WiLI-2018 (`train`/`test` split as the corpus authors made it), with `cmn`,
  `pes` and `zul` sourced from the Tatoeba sentence export because WiLI does not tag them. URLs and
  SHA-256s are in `data/split/manifest.json`, written by `tools/prep_corpus.py`.
* **Baselines** — `whichlang` and `whatlang-rs` cloned read-only under `ref/` and built from those
  paths with no patch. They are never edited.

## The two rules this crate holds to

* **The lift is a type choice** (`FACE-2`): the trigram is chosen, not trained. Nothing here has a
  gradient.
* **Training is a fold** (`SEED-2`): count, then read the closed form. No backprop, no autodiff.

## Provenance

Rescued 2026-11-14 from an orphaned checkout (`projects/langid/worktrees/langid-wt`, final commit
`1a3e5217`, never pushed). Findings, numbers and the named baselines: Operately document
`DmROKMCkcPxzcMrgZR6nS3` and task `langid-hashtrinity-backed-CAjgJg381ZjF3jUAdX5zP7`.
`data/`, `data2/` and `ref/` (corpora and the read-only baseline clones) are not in git.
