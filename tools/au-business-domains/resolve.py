#!/usr/bin/env python3
"""Offline evidence join: ABR organisation records x already-acquired .au pages."""
import argparse
import collections
import datetime as dt
import hashlib
import json
import os
import re
import sqlite3
import unicodedata
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from urllib.parse import urlsplit, urlunsplit

# Corporate-only pilot; explicitly exclude individual/sole-trader ABRs.
CORPORATE = {"PRV", "PUB", "OIE"}
NS = "{http://business}"
MAX_LINE = 2 * 1024 * 1024
MAX_TEXT = 512 * 1024
WEIGHTS = (10, 1, 3, 5, 7, 9, 11, 13, 15, 17, 19)
LABELLED = re.compile(
    r"(?<![\w])(?:A\.?B\.?N\.?|Australian Business Number)\s*[:#–-]?\s*"
    r"([0-9](?:[ \t\u00a0\u202f-]?[0-9]){10})(?![ \t\u00a0\u202f-]?[0-9]|\w)",
    re.I,
)
# Exact observed host, not a guessed registrable domain. No wildcard suffix logic.
HOST = re.compile(r"(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+au$")
SAFE_PATH = re.compile(
    r"/(?:about(?:-us)?|contact(?:-us)?|privacy(?:-policy)?|terms(?:-and-conditions)?|legal|impressum|index\.html)?/?$",
    re.I,
)
SCHEMA = """
PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS snapshot (id INTEGER PRIMARY KEY CHECK(id=1), name TEXT NOT NULL, extracted_at TEXT NOT NULL, partial INTEGER NOT NULL CHECK(partial IN (0,1)));
CREATE TABLE IF NOT EXISTS abr (
    abn TEXT PRIMARY KEY, entity_type TEXT NOT NULL, names_json TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS abr_location (
    abn TEXT PRIMARY KEY REFERENCES abr(abn),
    state TEXT NOT NULL, postcode TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS abr_location_region ON abr_location(state,postcode,abn);
CREATE TABLE IF NOT EXISTS abr_name (
    normalized TEXT NOT NULL,
    abn TEXT NOT NULL REFERENCES abr(abn),
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY(normalized, abn, kind, name)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS domain (
    host TEXT PRIMARY KEY
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS observation (
    host TEXT NOT NULL REFERENCES domain(host),
    abn TEXT NOT NULL REFERENCES abr(abn),
    url TEXT NOT NULL, captured_at TEXT NOT NULL,
    source TEXT NOT NULL, text_sha256 TEXT NOT NULL,
    PRIMARY KEY(host, abn, url, captured_at, source, text_sha256)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS observation_abn ON observation(abn, host);
"""

def normalize_name(value):
    return " ".join(unicodedata.normalize("NFKC", value).casefold().split())


def valid_abn(value):
    if not re.fullmatch(r"[0-9]{11}", value) or value[0] == "0":
        return False
    digits = [int(c) for c in value]
    digits[0] -= 1
    return sum(a * b for a, b in zip(digits, WEIGHTS)) % 89 == 0


def labelled_abns(text):
    for match in LABELLED.finditer(text):
        abn = re.sub(r"[^0-9]", "", match[1])
        if valid_abn(abn):
            yield abn


def canonical_host(host):
    host = host.rstrip(".").lower()
    # Reject URL credentials, IPs and deceptive suffixes. IDNA must be explicit.
    try:
        host = host.encode("idna").decode("ascii")
    except UnicodeError:
        return None
    return host if HOST.fullmatch(host) else None


def page_url(url):
    if not isinstance(url, str):
        return None
    try:
        p = urlsplit(url)
        if p.scheme not in ("http", "https") or p.username or p.password or p.port is not None:
            return None
        host = canonical_host(p.hostname or "")
        if not host:
            return None
        path = p.path or "/"
        return host, urlunsplit((p.scheme, host, path, "", "")) if (
            SAFE_PATH.fullmatch(path) and not p.query and not p.fragment
        ) else None
    except (TypeError, ValueError):
        return None


def abr_records(stream):
    # Release each top-level ABR record; memory does not grow with the extract.
    context = ET.iterparse(stream, events=("start", "end"))
    _, root = next(context)
    if root.tag not in (NS + "Transfer", "Transfer") or root.get("error", "") not in ("", "0", "none"):
        raise ValueError("invalid ABR transfer root or publisher error")
    ns = NS if root.tag.startswith(NS) else ""
    def path(value):
        return "/".join(ns + tag for tag in value.split("/"))
    count = 0
    expected = None
    sequence = None
    extract_time = None
    for event, elem in context:
        if event != "end":
            continue
        if elem.tag == ns + "TransferInfo":
            expected = int(elem.findtext(path("RecordCount")))
            sequence = int(elem.findtext(path("FileSequenceNumber")))
            extract_time = elem.findtext(path("ExtractTime"))
            root.remove(elem)
        elif elem.tag == ns + "ABR":
            count += 1
            abn = elem.find(path("ABN"))
            kind = elem.findtext(path("EntityType/EntityTypeInd"))
            # Scope to active organisations; never ingest legal individual names.
            if (abn is not None and abn.get("status") == "ACT" and kind in CORPORATE
                    and elem.get("replaced", "N") == "N"):
                number = (abn.text or "").strip()
                names = []
                for entity in elem:
                    if entity.tag not in (ns + "MainEntity", ns + "OtherEntity"):
                        continue
                    for name in entity.findall(path("NonIndividualName")):
                        value = name.findtext(path("NonIndividualNameText"), "").strip()
                        if value and name.get("type") in {"MN", "LGL", "TRD", "OTN", "BN"}:
                            names.append((name.get("type"), value))
                if not valid_abn(number):
                    raise ValueError("invalid active corporate ABN in source")
                if names:
                    yield ("record", (number, kind, json.dumps(sorted(set(names)), ensure_ascii=False)))
                    # Only current main business location; no street or individual data.
                    # Publisher schema places BusinessAddress on the ABR record or MainEntity.
                    locations = set()
                    for parent in (elem, elem.find(path("MainEntity"))):
                        if parent is None:
                            continue
                        for address in parent.findall(path("BusinessAddress/AddressDetails")):
                            state = (address.findtext(path("State")) or "").strip().upper()
                            postcode = (address.findtext(path("Postcode")) or "").strip()
                            if state in {"ACT", "NSW", "NT", "QLD", "SA", "TAS", "VIC", "WA"} and re.fullmatch(r"[0-9]{4}", postcode):
                                locations.add((state, postcode))
                    # Conflicting/missing locations are unknown, not guessed.
                    if len(locations) == 1:
                        yield ("location", (number, *next(iter(locations))))
            root.remove(elem)
    if expected is None or count != expected or sequence is None or not extract_time:
        raise ValueError("ABR transfer metadata/count mismatch")
    yield ("manifest", (sequence, extract_time))


def xml_members(path):
    if zipfile.is_zipfile(path):
        with zipfile.ZipFile(path) as archive:
            for entry in archive.infolist():
                if entry.filename.lower().endswith(".xml") and not entry.is_dir():
                    with archive.open(entry) as stream:
                        yield stream
    else:
        with open(path, "rb") as stream:
            yield stream


def import_abr(db, files, snapshot, *, partial=False):
    if db.execute("SELECT 1 FROM snapshot").fetchone():
        raise ValueError("use a fresh database for each ABR snapshot")
    seen = set()
    time = None
    total = 0
    with db:
        for file in files:
            for stream in xml_members(file):
                for kind, row in abr_records(stream):
                    if kind == "record":
                        db.execute("INSERT INTO abr VALUES (?, ?, ?)", row)
                        db.executemany("INSERT INTO abr_name VALUES (?, ?, ?, ?)",
                                       [(normalize_name(name), row[0], kind, name)
                                        for kind, name in json.loads(row[2])])
                        total += 1
                    elif kind == "location":
                        db.execute("INSERT INTO abr_location VALUES (?, ?, ?)", row)
                    else:
                        seq, stamp = row
                        if seq in seen or (time is not None and stamp[:10] != time[:10]):
                            raise ValueError("duplicate sequence or mixed ABR dates")
                        seen.add(seq)
                        time = stamp
        if not seen or not seen <= set(range(1, 21)) or not total or (not partial and seen != set(range(1, 21))):
            raise ValueError("ABR snapshot incomplete; --partial is for explicit pilot only")
        db.execute("INSERT INTO snapshot VALUES (1, ?, ?, ?)", (snapshot, time, int(partial)))
    return {"organisations": total, "parts": len(seen), "partial": partial}


def ingest(db, stream):
    if not db.execute("SELECT 1 FROM snapshot").fetchone():
        raise ValueError("import ABR snapshot first")
    counts = collections.Counter()
    # Explicit transaction per bounded batch; reruns are idempotent.
    with db:
        while raw := stream.readline(MAX_LINE + 1):
            if len(raw) > MAX_LINE:
                raise ValueError("NDJSON input row exceeds limit")
            counts["rows"] += 1
            try:
                row = json.loads(raw)
                if not isinstance(row, dict):
                    raise ValueError()
                parsed = page_url(row.get("url"))
                if not parsed:
                    counts["non_au_or_invalid_url"] += 1
                    continue
                host, url = parsed
                source = row.get("source")
                if source not in ("commoncrawl", "webfold"):
                    raise ValueError()
                stamp = row["captured_at"]
                if not isinstance(stamp, str) or not stamp.endswith("Z"):
                    raise ValueError()
                captured = dt.datetime.fromisoformat(stamp[:-1] + "+00:00")
                stamp = captured.isoformat(timespec="microseconds").replace("+00:00", "Z")
                text = row["text"]
                if not isinstance(text, str) or len(text.encode("utf-8")) > MAX_TEXT:
                    raise ValueError()
            except (KeyError, TypeError, ValueError, UnicodeError):
                counts["invalid_rows"] += 1
                continue
            db.execute("INSERT OR IGNORE INTO domain VALUES (?)", (host,))
            if not url:
                counts["non_evidence_path"] += 1
                continue
            digest = hashlib.sha256(text.encode("utf-8")).hexdigest()
            for abn in set(labelled_abns(text)):
                if db.execute("SELECT 1 FROM abr WHERE abn=?", (abn,)).fetchone():
                    inserted = db.execute("INSERT OR IGNORE INTO observation VALUES (?, ?, ?, ?, ?, ?)",
                                          (host, abn, url, stamp, source, digest))
                    counts["new_observations"] += inserted.rowcount
                else:
                    counts["not_in_active_corporate_snapshot"] += 1
            if counts["rows"] % 5000 == 0:
                db.commit()
    return dict(counts)


def ingest_domains(db, stream):
    counts = collections.Counter()
    with db:
        for line in stream:
            counts["rows"] += 1
            host = canonical_host(line.strip())
            if host is None:
                counts["invalid_hosts"] += 1
            else:
                counts["new_hosts"] += db.execute(
                    "INSERT OR IGNORE INTO domain VALUES (?)", (host,)
                ).rowcount
            if counts["rows"] % 10000 == 0:
                db.commit()
    return dict(counts)


def lookup(db, *, domain=None, abn=None, limit=1000, offset=0):
    if (domain is None) == (abn is None):
        raise ValueError("provide exactly one domain or ABN")
    if type(limit) is not int or not 1 <= limit <= 1000 or type(offset) is not int or not 0 <= offset <= 10000:
        raise ValueError("invalid pagination")
    snapshot = db.execute("SELECT name,extracted_at,partial FROM snapshot").fetchone()
    if not snapshot:
        raise ValueError("ABR snapshot required")
    if domain is not None:
        host = canonical_host(domain)
        if not host:
            raise ValueError("expected .au hostname")
        where, param = "o.host=?", host
        known = bool(db.execute("SELECT 1 FROM domain WHERE host=?", (host,)).fetchone())
    else:
        if not valid_abn(abn):
            raise ValueError("invalid ABN")
        where, param = "o.abn=?", abn
        registry = db.execute("SELECT entity_type,names_json FROM abr WHERE abn=?", (abn,)).fetchone()
        known = bool(registry)
    result = []
    for host, number, names, url, stamp, source, digest in db.execute(
        f"SELECT o.host,o.abn,a.names_json,o.url,o.captured_at,o.source,o.text_sha256 "
        f"FROM observation o JOIN abr a USING(abn) WHERE {where} "
        f"ORDER BY o.host,o.abn,o.captured_at DESC,o.url,o.source,o.text_sha256 LIMIT ? OFFSET ?",
        (param, limit + 1, offset),
    ):
        result.append({"host": host, "abn": number, "names": json.loads(names),
                       "evidence_url": url, "captured_at": stamp, "source": source,
                       "text_sha256": digest, "relationship": "published_abn_mention"})
    # Never infer exclusive ownership; count independently of result limit.
    has_evidence = bool(db.execute(f"SELECT 1 FROM observation o WHERE {where} LIMIT 1", (param,)).fetchone())
    status = "observed" if has_evidence else "unresolved" if known else "not_in_snapshot"
    if domain is not None and has_evidence:
        distinct = db.execute("SELECT COUNT(DISTINCT abn) FROM observation WHERE host=?", (param,)).fetchone()[0]
        if distinct > 1:
            status = "multiple_observed_abns"
    return {"status": status, "abr_snapshot": snapshot[0], "abr_extracted_at": snapshot[1],
            "partial_abr_snapshot": bool(snapshot[2]), "ownership_verified": False,
            "registry": {"abn": abn, "entity_type": registry[0], "names": json.loads(registry[1])}
            if abn is not None and registry else None,
            "truncated": len(result) > limit, "next_offset": offset + limit if len(result) > limit else None,
            "observations": result[:limit]}


def search_names(db, name, *, limit=25, offset=0):
    normalized = normalize_name(name)
    if not 3 <= len(normalized) <= 200 or any(unicodedata.category(c).startswith("C") for c in normalized):
        raise ValueError("name prefix must have 3–200 characters")
    if type(limit) is not int or not 1 <= limit <= 100 or type(offset) is not int or not 0 <= offset <= 10000:
        raise ValueError("invalid pagination")
    snapshot = db.execute("SELECT name,extracted_at,partial FROM snapshot").fetchone()
    if not snapshot:
        raise ValueError("ABR snapshot required")
    # Range on the ordered primary key; no unbounded LIKE scan or wildcard interpolation.
    rows = db.execute(
        "SELECT n.abn,a.entity_type,n.kind,n.name FROM abr_name n JOIN abr a USING(abn) "
        "WHERE n.normalized>=? AND n.normalized<? "
        "ORDER BY n.normalized,n.abn,n.kind,n.name LIMIT ? OFFSET ?",
        (normalized, normalized + chr(0x10ffff), limit + 1, offset),
    ).fetchall()
    return {"status": "candidates" if rows else "no_candidates_on_page",
            "abr_snapshot": snapshot[0], "abr_extracted_at": snapshot[1],
            "partial_abr_snapshot": bool(snapshot[2]), "ownership_verified": False,
            "match_kind": "normalized_name_prefix", "truncated": len(rows) > limit,
            "next_offset": offset + limit if len(rows) > limit else None,
            "candidates": [{"abn": abn, "entity_type": entity_type,
                            "name_kind": kind, "matched_name": value}
                           for abn, entity_type, kind, value in rows[:limit]]}


def summary(db):
    snapshot = db.execute("SELECT name,extracted_at,partial FROM snapshot").fetchone()
    if not snapshot:
        raise ValueError("ABR snapshot required")
    counts = db.execute(
        "SELECT (SELECT COUNT(*) FROM domain), (SELECT COUNT(*) FROM abr), "
        "(SELECT COUNT(*) FROM observation), "
        "(SELECT COUNT(DISTINCT host) FROM observation), "
        "(SELECT COUNT(DISTINCT abn) FROM observation)"
    ).fetchone()
    return dict(zip(("observed_hosts", "corporate_abns", "observations",
                     "hosts_with_mentions", "abns_with_mentions"), counts),
                unresolved_hosts=counts[0] - counts[3], abr_snapshot=snapshot[0],
                abr_extracted_at=snapshot[1], partial_abr_snapshot=bool(snapshot[2]))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--db", required=True, type=Path)
    cmd = p.add_subparsers(dest="command", required=True)
    a = cmd.add_parser("import-abr")
    a.add_argument("--snapshot", required=True)
    a.add_argument("--partial", action="store_true")
    a.add_argument("files", nargs="+", type=Path)
    a = cmd.add_parser("ingest-domains")
    a.add_argument("file", type=Path)
    a = cmd.add_parser("ingest-pages")
    a.add_argument("file", type=Path)
    cmd.add_parser("summary")
    a = cmd.add_parser("lookup")
    g = a.add_mutually_exclusive_group(required=True)
    g.add_argument("--domain")
    g.add_argument("--abn")
    args = p.parse_args()
    os.umask(0o077)
    readonly = args.command in ("lookup", "summary")
    target = args.db.resolve().as_uri() + "?mode=ro" if readonly else str(args.db)
    with sqlite3.connect(target, uri=readonly) as db:
        if not readonly:
            db.executescript(SCHEMA)
        if args.command == "import-abr":
            result = import_abr(db, args.files, args.snapshot, partial=args.partial)
        elif args.command == "ingest-domains":
            with args.file.open(encoding="utf-8") as stream:
                result = ingest_domains(db, stream)
        elif args.command == "ingest-pages":
            with args.file.open("rb") as stream:
                result = ingest(db, stream)
        elif args.command == "summary":
            result = summary(db)
        else:
            result = lookup(db, domain=args.domain, abn=args.abn)
        print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
