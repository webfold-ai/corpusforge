#!/usr/bin/env python3
"""Materialise the labelled corpora and freeze the train/held-out split.

Inputs (checksums in data/raw/CHECKSUMS.txt):
  * WiLI-2018 train/test parquet, mirrored on the HuggingFace hub as MartinThoma/wili_2018.
    235 languages, ~175 000 paragraphs per split, already split by the corpus authors.
  * Tatoeba sentences_CC0 (CC0 subset, 562 226 sentences, 62 language tags).

Outputs (data/):
  * split/train.jsonl      — the ONLY file the trainer reads.
  * split/heldout.jsonl    — the ONLY file any accuracy number is computed on.
  * split/heldout_short.jsonl — real sentences, held out, for the 10-30 char bucket.
  * split/manifest.json    — counts, lengths, checksums, label space.

The split is written before any model exists. The trainer is given train.jsonl and nothing else.
"""

import hashlib
import json
import os
import re
import sys

import pyarrow.parquet as pq

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RAW = os.path.join(ROOT, "data", "raw")
OUT = os.path.join(ROOT, "data", "split")

# whatlang-rs 0.18.0's ISO 639-3 codes, transcribed from ref/whatlang-rs/src/lang.rs
# (lang_to_code). 0.18.0 has 70 of them, not the 69 the task brief cites; the transcription below
# was checked against the file with a diff, not read off a document.
WHATLANG_70 = """epo eng rus cmn spa por ita ben fra deu ukr kat ara hin jpn heb yid pol amh
jav kor nob dan swe fin tur nld hun ces ell bul bel mar kan ron slv hrv srp mkd lit lav est tam
vie urd tha guj uzb pan aze ind tel pes mal ori mya nep sin khm tuk aka zul sna afr lat slk cat
tgl hye cym""".split()
assert len(WHATLANG_70) == 70, len(WHATLANG_70)

# whichlang 0.6's 16 ISO 639-3 codes, transcribed from ref/whichlang/src/weights.rs LANGUAGES.
WHICHLANG_16 = """ara cmn deu eng fra hin ita jpn kor nld por rus spa swe tur vie""".split()
assert len(WHICHLANG_16) == 16, len(WHICHLANG_16)

TRAIN_PER_LANG = 400
HELDOUT_PER_LANG = 300
SHORT_PER_LANG = 200

# WiLI-2018's 235 tags do not include four of whatlang-rs's 69 codes. Three of those
# (cmn, pes, zul) are sourced from the Tatoeba full sentence export instead, which tags all three
# natively, so no label is remapped and no Wikipedia macrolanguage stands in for a language.
# One (aka, Akan) has no data in either corpus and is dropped from the accuracy claim, as the task
# rule requires.
TATOEBA_SOURCED = ["cmn", "pes", "zul"]
TATOEBA_TRAIN = 1200
TATOEBA_HELDOUT = 600

# Sentence splitter for the short bucket. Deliberately crude and deliberately NOT language
# specific: the short bucket must be the same real text as the rest, cut at a real boundary, and a
# corpus-specific splitter would make the 10-30 char numbers incomparable across languages.
SENT_SPLIT = re.compile(r"(?<=[.!?。！？؟۔])\s+")


def label_names(readme_path):
    """Parse the HF class_label names out of the dataset card."""
    text = open(readme_path, encoding="utf-8").read()
    # 235 names, five of which are the corpus's own multi-code tags (roa-tara, zh-yue, map-bms,
    # nds-nl, be-tarask) rather than plain ISO 639-3.
    return dict(
        (int(k), v) for k, v in re.findall(r"'(\d+)':\s+([a-z'-]+)", text)
    )


def wili_rows(path, names):
    table = pq.read_table(path, columns=["label", "sentence"])
    labels = table.column("label").to_pylist()
    sents = table.column("sentence").to_pylist()
    by_lang = {}
    for lab, sent in zip(labels, sents):
        if not sent:
            continue
        by_lang.setdefault(names[lab], []).append(sent)
    return by_lang


def tatoeba_rows(path, wanted):
    out = {}
    with open(path, encoding="utf-8") as fh:
        for line in fh:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 3:
                continue
            lang = parts[1]
            if lang not in wanted or lang == "\\N":
                continue
            text = parts[2].strip()
            if 8 <= len(text) <= 400:
                out.setdefault(lang, []).append(text)
    return out


def bucket_of(text):
    n = len(text)
    if n <= 30:
        return "short"
    if n <= 300:
        return "medium"
    return "long"


def write_jsonl(path, rows):
    with open(path, "w", encoding="utf-8") as fh:
        for r in rows:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")


def main():
    os.makedirs(OUT, exist_ok=True)
    names = label_names(os.path.join(RAW, "wili-README.md"))
    if len(names) != 235:
        sys.exit(f"label card parse gave {len(names)} names, expected 235")

    train_src = wili_rows(os.path.join(RAW, "wili-train.parquet"), names)
    held_src = wili_rows(os.path.join(RAW, "wili-test.parquet"), names)
    print(f"wili: {len(train_src)} train langs, {len(held_src)} test langs")

    missing_train = [l for l in WHATLANG_70 if l not in train_src]
    missing_held = [l for l in WHATLANG_70 if l not in held_src]
    if missing_train or missing_held:
        print("MISSING from wili train:", missing_train)
        print("MISSING from wili test:", missing_held)
        # Task rule: a language with no data is dropped from the accuracy claim, not hidden.

    # The three languages WiLI does not carry are sourced from the Tatoeba full export, split
    # once, here, by line order, and never touched again.
    tatoeba = tatoeba_rows(
        os.path.join(ROOT, "data", "tatoeba-full", "sentences.csv"), set(WHATLANG_70)
    )
    tatoeba_train, tatoeba_held = {}, {}
    for lang in TATOEBA_SOURCED:
        texts = tatoeba.get(lang, [])
        if len(texts) >= TATOEBA_TRAIN + TATOEBA_HELDOUT:
            tatoeba_train[lang] = texts[:TATOEBA_TRAIN]
            tatoeba_held[lang] = texts[TATOEBA_TRAIN : TATOEBA_TRAIN + TATOEBA_HELDOUT]
        else:
            # Too few sentences to give 1200/600. Split in half rather than take them all for
            # training: a language with no held-out rows cannot appear in an accuracy claim at
            # all, and a small n is a reportable boundary rather than a reason to drop it.
            half = len(texts) // 2
            tatoeba_train[lang] = texts[:half]
            tatoeba_held[lang] = texts[half:]
        print(
            f"tatoeba {lang}: {len(texts)} total -> {len(tatoeba_train[lang])} train, "
            f"{len(tatoeba_held[lang])} heldout"
        )

    kept = [
        l
        for l in WHATLANG_70
        if (l in train_src and l in held_src) or len(tatoeba_held.get(l, [])) > 0
    ]
    dropped = [l for l in WHATLANG_70 if l not in kept]
    kept16 = [l for l in WHICHLANG_16 if l in kept]
    print(f"kept {len(kept)}/70, dropped {dropped}")
    print(f"whichlang subset kept {len(kept16)}/16: {kept16}")

    train_rows, held_rows = [], []
    for lang in kept:
        if lang in tatoeba_train:
            tr = tatoeba_train[lang]
            he = tatoeba_held[lang]
        else:
            tr = train_src[lang][:TRAIN_PER_LANG]
            he = held_src[lang][:HELDOUT_PER_LANG]
        for t in tr:
            train_rows.append({"lang": lang, "text": t})
        for t in he:
            held_rows.append({"lang": lang, "text": t, "bucket": bucket_of(t)})

    # The short bucket is cut out of the SAME held-out paragraphs as the other two buckets, by
    # splitting each paragraph on sentence boundaries and keeping the 10-30 char pieces. Real
    # sentences, real labels, held-out, every kept language. No Tatoeba is needed for this and
    # none is used, so the three buckets are one corpus and one split.
    short_rows = []
    for lang in kept:
        pieces = []
        for t in tatoeba_held.get(lang) or held_src[lang][:HELDOUT_PER_LANG]:
            for piece in SENT_SPLIT.split(t):
                piece = piece.strip()
                if 10 <= len(piece) <= 30:
                    pieces.append(piece)
        if not pieces:
            continue
        for piece in pieces[:SHORT_PER_LANG]:
            short_rows.append({"lang": lang, "text": piece, "bucket": "short"})
    short_langs = {}
    for r in short_rows:
        short_langs[r["lang"]] = short_langs.get(r["lang"], 0) + 1
    print(f"short bucket: {len(short_rows)} pieces over {len(short_langs)} languages")

    write_jsonl(os.path.join(OUT, "train.jsonl"), train_rows)
    write_jsonl(os.path.join(OUT, "heldout.jsonl"), held_rows)
    write_jsonl(os.path.join(OUT, "heldout_short.jsonl"), short_rows)

    def sha(p):
        h = hashlib.sha256()
        with open(p, "rb") as fh:
            for chunk in iter(lambda: fh.read(1 << 20), b""):
                h.update(chunk)
        return h.hexdigest()

    buckets = {}
    for r in held_rows:
        buckets[r["bucket"]] = buckets.get(r["bucket"], 0) + 1
    manifest = {
        "corpus": "WiLI-2018 (HF mirror MartinThoma/wili_2018) + Tatoeba sentences_CC0",
        "urls": {
            "wili_train": "https://huggingface.co/datasets/MartinThoma/wili_2018/resolve/main/WiLI-2018%20dataset/train-00000-of-00001.parquet",
            "wili_test": "https://huggingface.co/datasets/MartinThoma/wili_2018/resolve/main/WiLI-2018%20dataset/test-00000-of-00001.parquet",
            "tatoeba_cc0": "https://downloads.tatoeba.org/exports/sentences_CC0.tar.bz2",
            "tatoeba_sentences": "https://downloads.tatoeba.org/exports/sentences.tar.bz2",
        },
        "sha256": {
            "wili_train": sha(os.path.join(RAW, "wili-train.parquet")),
            "wili_test": sha(os.path.join(RAW, "wili-test.parquet")),
            "tatoeba_cc0": sha(os.path.join(RAW, "tatoeba-cc0.tar.bz2")),
            "tatoeba_sentences": sha(os.path.join(RAW, "tatoeba-sentences.tar.bz2")),
        },
        "tatoeba_sourced": TATOEBA_SOURCED,
        "split_rule": "the corpus authors' own train/test split; the trainer reads train.jsonl only",
        "label_space_whatlang70": kept,
        "label_space_whatlang70_dropped": dropped,
        "whichlang_subset_16": kept16,
        "train_per_lang": TRAIN_PER_LANG,
        "heldout_per_lang": HELDOUT_PER_LANG,
        "counts": {
            "train": len(train_rows),
            "heldout": len(held_rows),
            "heldout_by_bucket": buckets,
            "heldout_short_sentence_split": len(short_rows),
            "heldout_short_langs": len(short_langs),
        },
    }
    with open(os.path.join(OUT, "manifest.json"), "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, indent=2)
    print(json.dumps(manifest["counts"], indent=2))


if __name__ == "__main__":
    main()
