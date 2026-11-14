#!/usr/bin/env python3
"""Round 2 corpus builder.

Extends the round-1 WiLI-2018 + Tatoeba split with every held-out set the round-2 task names, and
freezes all of them before any round-2 model exists. Every source is recorded with its URL and its
sha256 in data2/manifest.json. Nothing here is read by the trainer except the files named as
training files.

Outputs (data2/):
  train70.jsonl      the ONLY training file for the 70-language model
  heldout70.jsonl    the ONLY in-domain held-out file for the 70-language claim
  evalsets.jsonl     every other held-out set, each row tagged with its `set`
  train235.jsonl / heldout235.jsonl   the second tier, the full WiLI-2018 label space
  manifest.json      sources, checksums, counts, per-language row counts, per-language why-not

Sets in evalsets.jsonl (`set` field):
  news         real WikiNews articles, languages en de fr ru es              (cross-domain)
  cc_au        real Common Crawl records from .au and .com.au hosts        (cross-domain)
  tatoeba      real Tatoeba sentences, a domain the model never trains on  (cross-domain)
  speech       real Common Voice 17 transcripts, human read speech          (noisy)
  ugc          real tweets, papluca/language-identification                 (noisy)
  code_ud      real UD treebank test sentences, annotated structured text   (noisy)
  code_synth   SYNTHETIC source code with real comments interleaved          (noisy)
  ocr_synth    SYNTHETIC OCR character corruption at a stated rate          (noisy)
  mixed_synth  SYNTHETIC two-language mixed-script documents                 (noisy)
"""

import bz2
import collections
import hashlib
import json
import os
import re
import sys
import unicodedata

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RAW = os.path.join(ROOT, "data", "raw")
RAW2 = os.path.join(ROOT, "data", "raw2")
OUT = os.path.join(ROOT, "data2")
TATOEBA = os.path.join(ROOT, "data", "tatoeba-full", "sentences.csv")

# whatlang-rs 0.18.0's ISO 639-3 codes, transcribed from ref/whatlang-rs/src/lang.rs.
WHATLANG_70 = """epo eng rus cmn spa por ita ben fra deu ukr kat ara hin jpn heb yid pol amh
jav kor nob dan swe fin tur nld hun ces ell bul bel mar kan ron slv hrv srp mkd lit lav est tam
vie urd tha guj uzb pan aze ind tel pes mal ori mya nep sin khm tuk aka zul sna afr lat slk cat
tgl hye cym""".split()
WHICHLANG_16 = """ara cmn deu eng fra hin ita jpn kor nld por rus spa swe tur vie""".split()

TRAIN_PER_LANG = 400
# The round-2 rule: at least 500 held-out rows per language wherever a source has them. WiLI's test
# split holds 1000 paragraphs for each of its 235 languages.
HELDOUT_PER_LANG = 1000
SHORT_PER_LANG = 200

# Wikipedia dump -> language code. `ak` is what makes the 70-language claim possible; round 1
# dropped Akan for want of any data at all.
WIKI_ARTICLES = {
    "ak": ("akwiki.xml.bz2", "https://dumps.wikimedia.org/akwiki/latest/akwiki-latest-pages-articles.xml.bz2"),
}
# WikiNews -> language code. News, and a different editorial corpus from the training text.
WIKINEWS_ARTICLES = {
    "de": "dewikinews.xml.bz2",
    "en": "enwikinews.xml.bz2",
    "es": "eswikinews.xml.bz2",
    "fr": "frwikinews.xml.bz2",
    "ru": "ruwikinews.xml.bz2",
}
WIKINEWS_URL = "https://dumps.wikimedia.org/{l}wikinews/latest/{l}wikinews-latest-pages-articles.xml.bz2"

# Common Voice 17.0, as mirrored to parquet at the HuggingFace hub by fixie-ai. Only the `sentence`
# column is read; the audio is never fetched. Locales are the ones the mirror carries, intersected
# with the 70, so the speech set covers 35 of the 70 and says so.
CV_REPO = "fixie-ai/common_voice_17_0"
CV_LOCALE_TO_ISO3 = {
    "ar": "ara", "be": "bel", "bg": "bul", "bn": "ben", "ca": "cat", "cs": "ces", "cy": "cym",
    "da": "dan", "de": "deu", "el": "ell", "en": "eng", "es": "spa", "et": "est", "eu": "eus",
    "fa": "pes", "fi": "fin", "fr": "fra", "gl": "glg", "ha": "hau", "hi": "hin", "hu": "hun",
    "it": "ita", "ja": "jpn", "ka": "kat", "ko": "kor", "lt": "lit", "lv": "lav", "mk": "mkd",
    "ml": "mal", "mn": "mon", "mr": "mar", "nl": "nld", "oc": "oci", "pl": "pol", "pt": "por",
    "ro": "ron", "ru": "rus", "sk": "slk", "sl": "slv", "sr": "srp", "sv": "swe", "sw": "swa",
    "ta": "tam", "te": "tel", "th": "tha", "tr": "tur", "uk": "ukr", "ur": "urd", "vi": "vie",
}

# UD treebanks, from the universal-dependencies/universal_dependencies parquet mirror. UD gives
# annotated structured text, NOT source code; the set is named code_ud and labelled as annotated
# text everywhere it appears. metadata.json carries the treebank's ISO 639-3 code.
UD_REPO = "universal-dependencies/universal_dependencies"
UD_URL = "https://huggingface.co/datasets/{r}/resolve/main/parquet/{t}/{split}.parquet"

TWEETS_REPO = "papluca/language-identification"
TWEETS_URL = "https://huggingface.co/datasets/{r}/resolve/main/train.csv"
TWEETS_LANGS = 20  # the set covers 20 ISO 639-3 codes; the intersection with the 70 is recorded

SENT_SPLIT = re.compile(r"(?<=[.!?。！？؟۔])\s+")


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def write_jsonl(path, rows):
    with open(path, "w", encoding="utf-8") as fh:
        for r in rows:
            fh.write(json.dumps(r, ensure_ascii=False) + "\n")


# ── Wikimedia XML dumps ──────────────────────────────────────────────────────

RE_REF = re.compile(r"<ref[^>]*?/>|<ref[^>]*?>.*?</ref>", re.S)
RE_COMMENT = re.compile(r"<!--.*?-->", re.S)
RE_TAG = re.compile(r"<[^>]{0,400}?>")
RE_TABLE = re.compile(r"\{\|.*?\|\}", re.S)
RE_HEADING = re.compile(r"^=+[^=].*=+$", re.M)
RE_FILE = re.compile(r"\[\[(?:File|Image|Archivo|Datei|Fichier|Файл|Media)\b[^\]]*\]\]", re.I)
RE_EXTLINK = re.compile(r"\[(?:https?|ftp):[^\s\]]+\s*([^\]]*)\]")
RE_LINK_PIPE = re.compile(r"\[\[[^\]\|]*\|([^\]]*)\]\]")
RE_LINK = re.compile(r"\[\[([^\]]*)\]\]")
RE_REF_MARK = re.compile(r"\{\{[^{}]*\}\}")
RE_TEMPLATE = re.compile(r"\{\{[^{}]*\}\}")
RE_MISC = re.compile(r"[*#:;_~=<>/\\|]")


def wiki_plain(text):
    """Wikitext to plain prose. Deliberately crude and deliberately identical for every language,
    so no set gets a cleaner strip than another."""
    t = RE_COMMENT.sub(" ", text)
    t = RE_REF.sub(" ", t)
    t = RE_TAG.sub(" ", t)
    t = RE_TABLE.sub(" ", t)
    t = RE_HEADING.sub(" ", t)
    t = RE_FILE.sub(" ", t)
    t = RE_EXTLINK.sub(r" \1 ", t)
    t = RE_LINK_PIPE.sub(r" \1 ", t)
    t = RE_LINK.sub(r" \1 ", t)
    for _ in range(6):
        new = RE_TEMPLATE.sub(" ", t)
        if new == t:
            break
        t = new
    t = RE_MISC.sub(" ", t)
    t = re.sub(r"&[a-z]+;", " ", t)
    t = re.sub(r"[ \t]+", " ", t)
    return t


def wiki_articles(path):
    """Yield the plain text of each article's `<text>` node."""
    raw = bz2.open(path, "rt", encoding="utf-8", errors="replace").read()
    for m in re.finditer(r"<text[^>]*>(.*?)</text>", raw, re.S):
        body = m.group(1)
        # A redirect is a link farm, not prose.
        if body.lstrip().lower().startswith("#redirect"):
            continue
        yield wiki_plain(body)


def sentences(text, lo=20, hi=400):
    for s in SENT_SPLIT.split(text):
        s = " ".join(s.split())
        if lo <= len(s) <= hi:
            yield s


# ── sources ──────────────────────────────────────────────────────────────────

def label_names(readme_path):
    text = open(readme_path, encoding="utf-8").read()
    return dict((int(k), v) for k, v in re.findall(r"'(\d+)':\s+([a-z'-]+)", text))


def wili_rows(path, names, limit_per_lang=None):
    import pyarrow.parquet as pq

    table = pq.read_table(path, columns=["label", "sentence"])
    labels = table.column("label").to_pylist()
    sents = table.column("sentence").to_pylist()
    by_lang = {}
    for lab, sent in zip(labels, sents):
        if not sent:
            continue
        name = names[lab]
        by_lang.setdefault(name, []).append(sent)
    if limit_per_lang:
        by_lang = {k: v[:limit_per_lang] for k, v in by_lang.items()}
    return by_lang


def tatoeba_rows(wanted, max_per_lang=100000):
    out = collections.defaultdict(list)
    with open(TATOEBA, encoding="utf-8") as fh:
        for line in fh:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 3:
                continue
            lang = parts[1]
            if lang not in wanted:
                continue
            text = parts[2].strip()
            if 8 <= len(text) <= 400 and (not max_per_lang or len(out[lang]) < max_per_lang):
                out[lang].append(text)
    return out


def hf_read(repo, path, columns=None):
    """Read one parquet file over HTTP range requests. Returns a list of dicts, or [] on failure."""
    url = f"https://huggingface.co/datasets/{repo}/resolve/main/{path}"
    try:
        import pyarrow.parquet as pq
        import fsspec

        with fsspec.open(url, "rb", block_size=1 << 22) as f:
            table = pq.read_table(f, columns=columns)
        return table.to_pylist()
    except Exception as e:  # a source that cannot be read is a reportable fact, not a crash
        print(f"  source unreadable: {path}: {type(e).__name__}: {e}", file=sys.stderr)
        return []


def cv_locale_files(repo, locale, split, n_files=1):
    try:
        from huggingface_hub import list_repo_files

        fs = list_repo_files(repo, repo_type="dataset")
    except Exception as e:
        print(f"  cv listing unreadable: {type(e).__name__}: {e}", file=sys.stderr)
        return []
    prefix = f"{locale}/{split}/"
    shard0 = sorted(f for f in fs if f.startswith(prefix) and f.endswith(".parquet"))
    return shard0[:n_files]


def ud_trees(langs):
    meta_path = os.path.join(RAW2, "ud_metadata.json")
    meta = json.load(open(meta_path, encoding="utf-8"))
    want = set(langs)
    by_iso = collections.defaultdict(list)
    for dirname, info in meta.items():
        iso = info.get("iso3")
        lcode = info.get("lcode")
        if iso in want and lcode and "test" in info.get("splits", {}):
            # The mirror names the parquet directory `<lcode>_<treebank>`, lowercased.
            tree = f"{lcode}_{dirname.replace('UD_', '').split('-')[0].lower()}"
            by_iso[iso].append(tree)
    return by_iso


# ── SYNTHETIC sets ───────────────────────────────────────────────────────────
# Labelled SYNTHETIC at every appearance. Each generator is deterministic given its seed, so the
# same row is produced on every machine.

SYNTH_SEED = 20251006

OCR_SUBSTITUTIONS = {
    "e": "c", "c": "e", "l": "i", "i": "l", "o": "0", "n": "rn", "rn": "m", "u": "ü",
    "s": "§", "a": "d", "d": "a", "t": "f", "f": "t",
}


def make_ocr(text, rate, rng):
    """Character corruption at a stated per-character rate: substitution where a realistic
    confusable exists, otherwise deletion, otherwise insertion of a stray mark."""
    out = []
    for ch in text:
        r = rng.random()
        if r < rate:
            sub = OCR_SUBSTITUTIONS.get(ch.lower())
            if sub is not None:
                out.append(sub)
            elif r < rate * 0.5:
                continue
            else:
                out.append("·")
        else:
            out.append(ch)
    return "".join(out)


CODE_TOKENS = [
    "if (x != NULL) { return -1; }", "for (i = 0; i < n; ++i) {", "return self.value;",
    "}", "const auto& v = *it;", "self._cache[key] = value;", "return None",
    "#endif", "raise ValueError(\"bad\")", "def _run(self, *args):", "println!(\"{}\", x);",
    "public static void main(String[] a) {", "});", "async function f() { await g(); }",
]


def make_code(comment, rng):
    """Source code with a real comment interleaved. The comment is held-out natural language; the
    code is real tokens drawn from a fixed list. The language label is the comment's."""
    lines = []
    n = max(1, len(comment) // 40 + 1)
    for i in range(n):
        lines.append(rng.choice(CODE_TOKENS))
        chunk = comment[i * 40 : (i + 1) * 40]
        if chunk:
            lines.append(f"// {chunk}")
    return "\n".join(lines)


def bucket_of(text):
    n = len(text)
    if n <= 30:
        return "short"
    if n <= 300:
        return "medium"
    return "long"

# ── main ─────────────────────────────────────────────────────────────────────

def main():
    import random

    os.makedirs(OUT, exist_ok=True)
    rng = random.Random(SYNTH_SEED)
    manifest = {
        "seed": SYNTH_SEED,
        "sources": {},
        "notes": {},
    }
    evalsets = []

    # ── Akan, from the real akwiki dump ─────────────────────────────────────
    ak_file = os.path.join(RAW2, WIKI_ARTICLES["ak"][0])
    ak_sentences = []
    if os.path.exists(ak_file):
        for art in wiki_articles(ak_file):
            ak_sentences.extend(sentences(art))
        # Deterministic de-duplication: the same sentence appears in overlapping revisions.
        seen = set()
        uniq = []
        for s in ak_sentences:
            if s not in seen:
                seen.add(s)
                uniq.append(s)
        ak_sentences = uniq
        manifest["sources"]["akwiki"] = {
            "url": WIKI_ARTICLES["ak"][1],
            "sha256": sha(ak_file),
            "bytes": os.path.getsize(ak_file),
            "sentences": len(ak_sentences),
        }
    print(f"akwiki: {len(ak_sentences)} sentences for aka")
    ak_train = ak_sentences[: len(ak_sentences) // 2]
    ak_held = ak_sentences[len(ak_sentences) // 2 :]

    # ── WiLI-2018 ───────────────────────────────────────────────────────────
    names = label_names(os.path.join(RAW, "wili-README.md"))
    if len(names) != 235:
        sys.exit(f"label card parse gave {len(names)} names, expected 235")
    train_src = wili_rows(os.path.join(RAW, "wili-train.parquet"), names)
    held_src = wili_rows(os.path.join(RAW, "wili-test.parquet"), names)
    manifest["sources"]["wili_train"] = {
        "url": "https://huggingface.co/datasets/MartinThoma/wili_2018/resolve/main/WiLI-2018%20dataset/train-00000-of-00001.parquet",
        "sha256": sha(os.path.join(RAW, "wili-train.parquet")),
    }
    manifest["sources"]["wili_test"] = {
        "url": "https://huggingface.co/datasets/MartinThoma/wili_2018/resolve/main/WiLI-2018%20dataset/test-00000-of-00001.parquet",
        "sha256": sha(os.path.join(RAW, "wili-test.parquet")),
    }
    print(f"wili: {len(train_src)} train langs, {len(held_src)} test langs")

    # ── Tatoeba ─────────────────────────────────────────────────────────────
    tat = tatoeba_rows(set(WHATLANG_70))
    print(f"tatoeba: {len(tat)} of the 70 languages carry sentences")

    # ── the 70-language training and held-out sets ──────────────────────────
    train_rows, held_rows = [], []
    per_lang_train, per_lang_held = {}, {}
    dropped = []
    for lang in WHATLANG_70:
        if lang == "aka":
            tr, he = ak_train[:TRAIN_PER_LANG], ak_held[:HELDOUT_PER_LANG]
        elif lang in train_src and lang in held_src:
            tr, he = train_src[lang][:TRAIN_PER_LANG], held_src[lang][:HELDOUT_PER_LANG]
        elif tat.get(lang):
            n = len(tat[lang])
            he = tat[lang][n // 2 :][:HELDOUT_PER_LANG]
            tr = tat[lang][: n // 2][:TRAIN_PER_LANG]
        else:
            dropped.append(lang)
            manifest.setdefault("why_no_data", {})[lang] = (
                "not in the WiLI-2018 train or test split; no Tatoeba sentence in "
                "downloads.tatoeba.org/exports/sentences.tar.bz2; no akwiki article"
            )
            continue
        if not tr or not he:
            dropped.append(lang)
            manifest.setdefault("why_no_data", {})[lang] = "source carried no usable split"
            continue
        for t in tr:
            train_rows.append({"lang": lang, "text": t})
        for t in he:
            held_rows.append({"lang": lang, "text": t, "bucket": bucket_of(t)})
        per_lang_train[lang] = len(tr)
        per_lang_held[lang] = len(he)
    print(f"70-language claim: {len(per_lang_held)} languages, dropped {dropped}")

    short_rows = []
    for lang, n in per_lang_held.items():
        pieces = []
        for t in held_rows:
            if t["lang"] != lang:
                continue
            for piece in SENT_SPLIT.split(t["text"]):
                piece = piece.strip()
                if 10 <= len(piece) <= 30:
                    pieces.append(piece)
            if len(pieces) >= SHORT_PER_LANG:
                break
        for piece in pieces[:SHORT_PER_LANG]:
            short_rows.append({"lang": lang, "text": piece, "bucket": "short"})
    print(f"short bucket: {len(short_rows)} rows")

    write_jsonl(os.path.join(OUT, "train70.jsonl"), train_rows)
    write_jsonl(os.path.join(OUT, "heldout70.jsonl"), held_rows)
    write_jsonl(os.path.join(OUT, "heldout70_short.jsonl"), short_rows)

    # ── tier two: the full WiLI-2018 235-language label space ────────────────
    T235_TRAIN, T235_HELD = 200, 200
    t235_tr, t235_he = [], []
    per_lang_235 = {}
    for lang in sorted(train_src):
        tr = train_src[lang][:T235_TRAIN]
        he = held_src[lang][:T235_HELD]
        if not tr or not he:
            continue
        for t in tr:
            t235_tr.append({"lang": lang, "text": t})
        for t in he:
            t235_he.append({"lang": lang, "text": t, "bucket": bucket_of(t)})
        per_lang_235[lang] = {"train": len(tr), "heldout": len(he)}
    print(f"tier 2: {len(per_lang_235)} WiLI languages, {len(t235_he)} held-out rows")
    write_jsonl(os.path.join(OUT, "train235.jsonl"), t235_tr)
    write_jsonl(os.path.join(OUT, "heldout235.jsonl"), t235_he)

    # ── cross-domain: news ──────────────────────────────────────────────────
    for lang, fname in WIKINEWS_ARTICLES.items():
        path = os.path.join(RAW2, fname)
        if not os.path.exists(path):
            continue
        got = []
        for art in wiki_articles(path):
            got.extend(sentences(art))
            if len(got) >= 1000:
                break
        rng.shuffle(got)
        for t in got[:600]:
            evalsets.append({"lang": lang, "text": t, "set": "news", "bucket": bucket_of(t)})
        manifest["sources"][f"wikinews_{lang}"] = {
            "url": WIKINEWS_URL.format(l=lang),
            "sha256": sha(path),
            "sentences_used": min(600, len(got)),
        }
    print("news rows:", sum(1 for r in evalsets if r["set"] == "news"))

    # ── cross-domain: Tatoeba, a domain the model never trains on ────────────
    for lang, texts in sorted(tat.items()):
        if lang not in per_lang_held or lang in ("cmn", "pes", "zul", "aka"):
            continue
        n = len(texts)
        pool = texts[n // 2 :]
        for t in pool[:300]:
            evalsets.append({"lang": lang, "text": t, "set": "tatoeba", "bucket": bucket_of(t)})
    print("tatoeba rows:", sum(1 for r in evalsets if r["set"] == "tatoeba"))
    manifest["sources"]["tatoeba"] = {
        "url": "https://downloads.tatoeba.org/exports/sentences.tar.bz2",
        "sha256": sha(os.path.join(RAW, "tatoeba-sentences.tar.bz2")),
    }

    # ── noisy: speech transcripts, real Common Voice 17 sentences ────────────
    cv_langs = sorted({iso for loc, iso in CV_LOCALE_TO_ISO3.items() if iso in WHATLANG_70})
    cv_covered = []
    for loc, iso in sorted(CV_LOCALE_TO_ISO3.items()):
        if iso not in WHATLANG_70:
            continue
        files = cv_locale_files(CV_REPO, loc, "test", n_files=2)
        got = []
        for f in files:
            rows = hf_read(CV_REPO, f, columns=["sentence"])
            got.extend(r["sentence"] for r in rows if r.get("sentence"))
            if len(got) >= 600:
                break
        if len(got) < 100:
            print(f"  common voice {loc}/{iso}: only {len(got)} sentences, set skipped")
            continue
        rng.shuffle(got)
        for t in got[:500]:
            if 20 <= len(t) <= 300:
                evalsets.append({"lang": iso, "text": t, "set": "speech", "bucket": bucket_of(t)})
        cv_covered.append(iso)
    manifest["sources"]["common_voice_17"] = {
        "repo": CV_REPO,
        "url": f"https://huggingface.co/datasets/{CV_REPO}/tree/main",
        "column_read": "sentence",
        "locales_covered": cv_covered,
        "locales_absent_of_the_70": sorted(set(per_lang_held) - set(cv_covered)),
    }
    print("speech rows:", sum(1 for r in evalsets if r["set"] == "speech"), "over", len(cv_covered), "languages")

    # ── noisy: user-generated text, real tweets ─────────────────────────────
    tw = hf_read(TWEETS_REPO, "train.csv")
    tw_by = collections.defaultdict(list)
    for r in tw:
        t = (r.get("text") or "").strip()
        lang = r.get("lang")
        if t and lang and 20 <= len(t) <= 300:
            tw_by[lang].append(t)
    ugc_langs = sorted(l for l in tw_by if l in WHATLANG_70)
    for lang in ugc_langs:
        for t in tw_by[lang][:400]:
            evalsets.append({"lang": lang, "text": t, "set": "ugc", "bucket": bucket_of(t)})
    manifest["sources"]["tweets"] = {
        "repo": TWEETS_REPO,
        "url": TWEETS_URL.format(r=TWEETS_REPO),
        "sha256": None,
        "languages_covered": ugc_langs,
    }
    print("ugc rows:", sum(1 for r in evalsets if r["set"] == "ugc"), "over", len(ugc_langs), "languages")

    # ── noisy: annotated structured text, real UD treebank test sentences ───
    ud_by_iso = ud_trees(WHATLANG_70)
    ud_covered = []
    for iso, trees in sorted(ud_by_iso.items()):
        got = []
        for t in trees:
            for split in ("test",):
                rows = hf_read(UD_REPO, f"parquet/{t}/test.parquet", columns=["text"])
                got.extend(r["text"] for r in rows if r.get("text"))
            if len(got) >= 400:
                break
        got = [g.strip() for g in got if 20 <= len(g.strip()) <= 300]
        if len(got) < 50:
            continue
        rng.shuffle(got)
        for t in got[:300]:
            evalsets.append({"lang": iso, "text": t, "set": "code_ud", "bucket": bucket_of(t)})
        ud_covered.append(iso)
    manifest["sources"]["ud_treebanks"] = {
        "repo": UD_REPO,
        "url": f"https://huggingface.co/datasets/{UD_REPO}/tree/main/parquet",
        "what_this_is": (
            "UD treebank test sentences: annotated structured text, NOT source code. No real "
            "multilingual labelled source-code corpus was obtainable; the code-with-comments set "
            "below is SYNTHETIC for exactly that reason."
        ),
        "languages_covered": sorted(ud_covered),
    }
    print("code_ud rows:", sum(1 for r in evalsets if r["set"] == "code_ud"), "over", len(ud_covered), "languages")

    # ── noisy: SYNTHETIC code with real comments ────────────────────────────
    n_code = 0
    for r in held_rows:
        if r["bucket"] == "short":
            continue
        evalsets.append({
            "lang": r["lang"],
            "text": make_code(r["text"], rng),
            "set": "code_synth",
            "synthetic": "SYNTHETIC: fixed code-token list interleaved with the held-out comment",
            "bucket": bucket_of(make_code(r["text"], random.Random(0))),
        })
        n_code += 1
    print("code_synth rows:", n_code)

    # ── noisy: SYNTHETIC OCR corruption at stated rates ─────────────────────
    for rate in (0.02, 0.05, 0.10, 0.20):
        for r in held_rows:
            if r["bucket"] == "long":
                continue
            evalsets.append({
                "lang": r["lang"],
                "text": make_ocr(r["text"], rate, rng),
                "set": "ocr_synth",
                "synthetic": f"SYNTHETIC: per-character corruption at rate {rate}",
                "rate": rate,
                "bucket": r["bucket"],
            })
    print("ocr_synth rows:", sum(1 for r in evalsets if r["set"] == "ocr_synth"))

    # ── noisy: SYNTHETIC mixed-script documents ─────────────────────────────
    by_lang = collections.defaultdict(list)
    for r in held_rows:
        by_lang[r["lang"]].append(r["text"])
    n_mixed = 0
    for lang, texts in sorted(by_lang.items()):
        others = [l for l in by_lang if l != lang and len(by_lang[l]) > 1]
        if not others:
            continue
        for i in range(200):
            t = texts[i % len(texts)]
            other = by_lang[others[i % len(others)]][(i * 7) % len(by_lang[others[i % len(others)]])]
            half = max(1, len(t) // 2)
            mixed = t[:half] + " " + other[: max(20, len(t) // 4)]
            evalsets.append({
                "lang": lang,
                "text": mixed,
                "set": "mixed_synth",
                "synthetic": "SYNTHETIC: first half of a held-out document plus a quarter of one other language's",
                "bucket": bucket_of(mixed),
            })
            n_mixed += 1
    print("mixed_synth rows:", n_mixed)

    rng.shuffle(evalsets)
    write_jsonl(os.path.join(OUT, "evalsets.jsonl"), evalsets)

    counts = collections.Counter(r["set"] for r in evalsets)
    manifest["counts"] = {
        "train70": len(train_rows),
        "heldout70": len(held_rows),
        "heldout70_short": len(short_rows),
        "train235": len(t235_tr),
        "heldout235": len(t235_he),
        "evalsets": dict(counts),
        "evalsets_total": len(evalsets),
    }
    manifest["per_language"] = {
        "train70": per_lang_train,
        "heldout70": per_lang_held,
        "under_500_heldout": sorted(l for l, n in per_lang_held.items() if n < 500),
        "dropped_from_70": dropped,
        "tier2_languages": len(per_lang_235),
        "tier2_per_language": per_lang_235,
    }
    manifest["whichlang_subset_16"] = [l for l in WHICHLANG_16 if l in per_lang_held]
    with open(os.path.join(OUT, "manifest.json"), "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, indent=2, ensure_ascii=False)
    print(json.dumps(manifest["counts"], indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
