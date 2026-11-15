# PREDICTIONS — langid (hashtrinity-backed) vs whichlang and whatlang-rs

Written 2026-10-06T00:47+11:00, BEFORE any measurement. Every prediction below carries a
refutation rule. A prediction that is not contradicted by a measured number is not confirmed
either; the verdict column is filled in only from a run that produced output.

Machine: the 8-core / 64 GB test box at `root@10.0.63.45` (`box-cargo.sh`), release builds,
`taskset` pinned, `CARGO_INCREMENTAL=0`. Held-out data: the WiLI-2018 **test** split only.
Train: the WiLI-2018 **train** split only. The split is fixed by the corpus before anything is
built, and the held-out split is never read by the trainer.

## P1 — model size

**Prediction.** The hashtrinity detector's serialized model is between 40 KB and 900 KB, i.e.
smaller than whichlang's compiled-in weight block and of the same order as whatlang-rs's
generated profile tables.

**Refutation.** Model bytes > 1.5 MB, or > 2x whichlang's 262 144-byte `WEIGHTS` array plus its
16 intercepts.

**Rationale.** The lift is a fixed type choice: top-K character trigrams per language, K in
[256, 512], stored as a `hashtrinity::CoordMap<u64, u32>` trigram-coordinate to slot index over a
trigram-major `f32` matrix. Bytes are then `K_unique * (8 + 4) + K_unique * 4 * n_langs_in_group`.
This is a profile, not a weight tensor.

## P2 — accuracy at the 69-language set

**Prediction.** Macro-F1 over the 69-language held-out set lands in [0.80, 0.95] and is
**not** more than 8 macro-F1 points below whatlang-rs on the same held-out rows.

**Refutation.** Macro-F1 < 0.70, or the gap to whatlang-rs is worse than 8 points.

**Rationale.** Same feature family (character trigrams) and the same script routing, so the
accuracy should be comparable; the difference is the read (a closed-form log-probability
accumulate rather than a rank-distance sum) and the profile budget, both of which can go either
way on the hard closely-spaced pairs (`nob`/`dan`, `pes`/`urd`/`ara`, `hrv`/`slv`/`bos`).

## P3 — throughput, single thread, long documents

**Prediction.** On the long bucket (held-out paragraphs, mean > 500 chars) the hashtrinity
detector is **at least 1.3x** whatlang-rs's bytes/s and at least 1.3x whichlang's.

**Refutation.** Ratio < 1.05x on either baseline for the long bucket.

**Rationale.** whatlang-rs allocates a `hashbrown::HashMap` per document to hold text trigrams,
and `raw_detect` sorts the language list. The text-side trigram counts here go into a reused,
allocation-free direct-addressed count array (`hashtrinity::Dense`), and the per-document
`Vec` sorts are removed by writing the score as a contiguous dense argmax over a fixed group.

## P4 — throughput, single thread, short documents

**Prediction.** On the short bucket (10-30 chars) the hashtrinity detector is **slower per
document** than whatlang-rs (ratio < 1.0x) but within 2x, and the loss is dominated by the
fixed per-document cost of the profile argmax.

**Refutation.** The detector is also faster than whatlang-rs on the short bucket.

**Rationale.** This is the honest prediction and the one most likely to embarrass the
submission: on a 20-character input the profile sweep is the whole cost and the hashtrinity
table buys nothing. Stated before measuring so it cannot be quietly dropped.

## P5 — p50/p99 latency

**Prediction.** p50 per-document latency on the short bucket is within 1.5x whatlang-rs, and the
detector's p99 is lower than whatlang-rs's because it performs no per-document allocation.

**Refutation.** p99 on the medium bucket is worse than whatlang-rs's.

## P6 — 8-thread throughput

**Prediction.** 8-thread throughput scales to at least 6x the single-thread figure for all three
detectors, and the hashtrinity detector keeps the single-thread lead in the 8-thread number
because its per-document work has no shared mutable state after the count array is
thread-local.

**Refutation.** 8-thread speedup < 4x for the hashtrinity detector.

## P7 — cold start and resident memory

**Prediction.** Cold start (process start to first detection) is dominated by the loader and is
under 5 ms for the hashtrinity detector, and resident memory after load is under 8 MB.

**Refutation.** Cold start over 20 ms, or RSS over 32 MB.

## P8 — whichlang's own 16

**Prediction.** On the 16-language subset where whichlang is defined, the hashtrinity detector
restricted to those same 16 languages reaches macro-F1 within 3 points of whichlang's, and
whichlang is faster on the short bucket.

**Refutation.** The 16-language macro-F1 gap is worse than 3 points, or whichlang is also faster
on the long bucket.

**Rationale.** whichlang's model is a 4096-bucket hashed linear classifier — small and fast, but
a 16-language problem is the easy case for every method, so the expected gap is small and mostly
at the short end.

## P9 — the class of solution that must not be re-proposed

Anything that trains a lift with gradients, or that pulls a pretrained encoder, is out by
`docs/ml-architecture-standard.md` FACE-2 / AP-1 / AP-5 before it is measured. The lift here is
a fixed character-trigram type choice; the training is one pass of counting plus a closed-form
log-probability, with no gradient and no autodiff.
