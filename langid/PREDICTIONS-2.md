# PREDICTIONS-2 — langid round 2: the decision rules, written before any round-2 measurement

Written at the start of round 2, after round 1's commit `1a3e521` and before any round-2
measurement ran. Every rule below carries a refutation condition. A prediction is only CONFIRMED
when a named command produced the number; a prediction contradicted by a number is REFUTED and is
reported as a located boundary with perf evidence, not retried in another form.

Machine: the 8-core test box at `root@10.0.63.45`, release builds, `taskset -c 0-7`,
`CARGO_INCREMENTAL=0`, interleaved observations, three columns (quality, speed, baseline).
Baselines: `whichlang` and `whatlang-rs` 0.18.0 cloned read-only under `ref/`, built from source,
unmodified, in the same process on the same rows. Synthetic corpora are labelled SYNTHETIC at every
place they appear.

Round 1's baseline numbers, on the round-1 held-out set, are the named reference for "did anything
move": 94.1 MB/s (long, 1 thread), 8997 ns p50 / 32973 ns p99 (long), macro-F1 0.8959 over 69
languages, model 308 768 B. whichlang on the same rows: 179.6 MB/s, 4629 / 19508 ns, 262 208 B.

## D1 — the decision rule for "beat both" (pre-registered, before measuring)

**Prediction.** The round-2 detector reaches ALL FOUR of the following at once. Any one of them
missing is a REFUTED target, reported with the located boundary.

1. Throughput at least **1.2x whichlang** on every bucket (short, medium, long), at 1 thread and
   at 8 threads.
2. Latency p50 and p99 **no worse than whichlang** at every bucket, at 1 and 8 threads.
3. Macro-F1 at the 70-language set **at least whatlang-rs's** on every length bucket and overall,
   measured on the same rows with 15+ independent runs per cell and a paired bootstrap.
4. Serialized model **at most whichlang's** 262 208 B.

**Refutation.** Any of (1) to (4) measured below target on the primary machine in a release build.

**Rationale for pre-registering.** Round 1 beat whatlang-rs on throughput and lost to whichlang on
throughput and latency and on model size, and the located boundary was already known: one trigram
feature per CHARACTER and up to six scattered postings per feature. The three structural moves
named below all attack that number, so the rule is stated now.

## D2 — which structural move is the lever (one attempt each, three then stop)

Round 1's own reading: "the cost is one trigram feature per character and scattered reads of up to
6 postings per feature, NOT the table probe" (`perf` on the box: `detect_in` 10.2% of the process,
`prefix_masks_avx2` 0.62% + `get_coord_cold` 0.60%).

- **M1 word-level features.** One feature per whitespace-delimited token instead of one per
  character, with the character-trigram path kept for scripts without word separators (CJK, Thai).
  Prediction: at least 2x fewer index probes per character on the Latin-script buckets, so long
  throughput at least 1.4x round 1's 94.1 MB/s, and accuracy no worse than round 1's, because a
  whole-word feature carries more evidence per feature than a trigram.
  **Refutation:** fewer than 1.2x fewer probes per character on the long bucket, or accuracy down
  more than 0.005 macro-F1.
- **M2 streamed profile rows.** A per-feature contiguous block of the routed group's weights,
  accumulated with SIMD, instead of a scatter into a 69-element score vector.
  Prediction: the read's instruction count per feature drops by at least 3x.
  **Refutation:** the read is under 30% of the profile before the change, which makes the ceiling
  too low to matter.
- **M3 bounded read length.** The detector reads at most the first `CAP` characters of a document.
  `CAP` is chosen on the validation slice cut from the training split, never on held-out.
  Prediction: long-bucket throughput rises in proportion to the fraction of long rows longer than
  `CAP`, and macro-F1 on the long bucket falls by at most 0.002.
  **Refutation:** long-bucket macro-F1 falls by more than 0.005 at the chosen `CAP`.

**Anti-loop rule.** A move that is refuted is written down with its number and is not re-proposed in
another form. Three refuted moves on the read end the attempts on the read; the located boundary is
then reported as the result.

## D3 — what each "not shown" item will show, and what counts as shown

| item | predicted outcome before measuring |
|---|---|
| 1. aka (Akan) | real labelled Akan from the `akwiki` Wikipedia dump is obtained, URL and sha256 recorded, and 70 languages are carried. If the dump yields fewer than 500 held-out sentences the number is reported as it is, not padded. |
| 2. beyond 70 | a second model over the full WiLI-2018 235-language label space, per-language accuracy reported, with the 70-language claim unchanged. Prediction: macro-F1 over 235 lands 5 to 25 points BELOW the 70-language macro-F1, because 4 of the 235 are mutually exclusive macrolanguage tags and several are 500-row languages. **Refutation:** 235-way macro-F1 within 3 points of 70-way, which would mean the extra 165 languages cost nothing. |
| 3. noisy text | on SYNTHETIC OCR character corruption, accuracy falls monotonically with the corruption rate and the fall is steeper for our model than for whatlang-rs at rates at or above 5% (our alphabet folds to 1023 classes and a corrupted character often lands in the other bucket). Prediction: at 10% corruption our macro-F1 drops at least 0.05 while whatlang-rs drops at most 0.02. On mixed-script SYNTHETIC documents, our accuracy holds above the dominant-script language for at least 70% of rows because routing picks the dominant script. **Refutation:** either fall is smaller than predicted. |
| 4. cross-domain | training on Wikipedia and testing on Tatoeba, WikiNews and a Common Crawl slice gives a generalisation gap of at most 0.10 macro-F1 versus the in-domain held-out set on the languages present in all three. **Refutation:** the Tatoeba gap exceeds 0.10. |
| 5. cross-ISA | an `aarch64-unknown-linux-musl` build that compiles, plus the full test suite and one benchmark run under `qemu-aarch64` user-mode emulation, with the emulator's timing explicitly labelled as NOT a speed claim. If no arm64 runtime can be reached, the evidence is printed, not asserted. |
| 6. confidence | 15+ independent interleaved runs per benchmark cell, a 2000-resample bootstrap 95% CI on every macro-F1 and accuracy, and a paired bootstrap of the per-row correctness difference against each baseline. Prediction: the 95% CI half-width on a 70-way macro-F1 over 21 000 rows is under 0.005, so any gap under 0.005 is reported as a tie, not a win. |
| 7. small-sample languages | held-out raised to at least 500 rows per language wherever a source has them. Prediction: WiLI gives 1000 per language for 67 of the 70; `zul` cannot reach 500 from any source checked and is reported at its true count with the source list. **Refutation:** every one of the 70 reaching 500 without a new source. |
| 8. whichlang fairness | a detector RETRAINED at 16 languages, not a post-filter, reported beside the post-filtered one. Prediction: the retrained 16 beats the post-filter on its own 16, because the vocabulary is spent on 16 languages instead of 70. |
| 9. iotadb | an attempt to build the real `iotadb` face, or the exact build failure with its error, plus an in-process equivalent labelled NOT iotadb. No iotadb number may be claimed unless a iotadb face ran. |
| 10. proofs | one or more Lean theorems that exist on disk and pass `lake build`, on the monotone-fold statement for the score read and on the fixed-point quantisation error bound. The accuracy is NOT proved and must not be described as proved. |

## D4 — the claims this round must not make

- No iotadb number unless a iotadb face ran. SangStore is a BTreeMap plus a log; it is not iotadb.
- No accuracy claim as proved. The Lean work covers the read's algebra and the quantisation bound.
- No cross-ISA speed number from emulation. QEMU timings are labelled as emulation timings.
- No model-size claim against a debug build, and no ratio between a release and a debug binary.
- No speed ratio between different machines or different compiler invocations.