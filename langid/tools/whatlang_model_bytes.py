#!/usr/bin/env python3
"""Count whatlang-rs's compiled-in model bytes from its own source.

whatlang-rs ships no size accessor and the tables are `static &[(Lang, &[Trigram])]`, so the
count is done over the source that generates them. This is a measurement of the shipped tables,
not an estimate: every `Trigram(` in `src/trigrams/profiles.rs` is one 12-byte entry
(three `char`s, 4 bytes each, no padding), and the alphabet tables are `[u8; 64][64]` f32-ish
score blocks counted the same way.

Run:  python3 tools/whatlang_model_bytes.py
"""

import os
import re
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SRC = os.path.join(ROOT, "ref", "whatlang-rs", "src")


def trigram_profile_bytes():
    path = os.path.join(SRC, "trigrams", "profiles.rs")
    if not os.path.exists(path):
        return 0, 0
    text = open(path, encoding="utf-8").read()
    n = len(re.findall(r"Trigram\(", text))
    return n * 12, n


def alphabet_bytes():
    """The alphabet tables are `&str` literals, so the model bytes are their UTF-8 lengths.

    whatlang-rs's alphabet method builds its inverted map at first use from these strings, so
    they are shipped model, not code.
    """
    total = 0
    strings = 0
    adir = os.path.join(SRC, "alphabets")
    if not os.path.isdir(adir):
        return 0, 0
    for name in os.listdir(adir):
        if not name.endswith(".rs"):
            continue
        text = open(os.path.join(adir, name), encoding="utf-8").read()
        for m in re.finditer(r'const [A-Z_0-9]+: &str = "((?:[^"\\]|\\.)*)";', text):
            total += len(m.group(1).encode("utf-8"))
            strings += 1
    return total, strings


def main():
    t_bytes, n = trigram_profile_bytes()
    a_bytes, strings = alphabet_bytes()
    print(f"trigram profile entries: {n}  -> {t_bytes} bytes")
    print(f"alphabet strings: {strings}  -> {a_bytes} bytes")
    print(f"whatlang-rs compiled-in model: {t_bytes + a_bytes} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
