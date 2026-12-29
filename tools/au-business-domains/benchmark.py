"""Reproducible, synthetic ingest benchmark: excludes network, extraction and registry scale."""
import argparse
import json
import pathlib
import sqlite3
import tempfile
import time
import resolve
from test_resolve import xml, record, A

p = argparse.ArgumentParser()
p.add_argument("--rows", type=int, default=100_000)
args = p.parse_args()
if args.rows < 1:
    p.error("positive row count required")
with tempfile.TemporaryDirectory() as d:
    p = pathlib.Path(d)
    with sqlite3.connect(p / "resolver.db") as db:
        db.executescript(resolve.SCHEMA)
        (p / "abr.xml").write_text(xml([record(A)]))
        resolve.import_abr(db, [p / "abr.xml"], "synthetic", partial=True)
        with (p / "captures.ndjson").open("w") as f:
            for i in range(args.rows):
                f.write(json.dumps({
                    "url": f"https://synthetic-{i}.example.au/",
                    "captured_at": "2026-12-28T05:00:00Z", "source": "webfold",
                    "text": ("ABN " + A) if i % 10 == 0 else "No labelled business number"
                }) + "\n")
        start = time.perf_counter()
        with (p / "captures.ndjson").open("rb") as f:
            report = resolve.ingest(db, f)
        elapsed = time.perf_counter() - start
        print(json.dumps({"rows": args.rows, "seconds": round(elapsed, 3),
                          "rows_per_sec": round(args.rows / elapsed),
                          "sqlite_bytes": (p / "resolver.db").stat().st_size,
                          "result": report, "coverage": resolve.summary(db)}))
