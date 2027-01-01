#!/usr/bin/env python3
"""Private evidence-backed corpus batch admission; no outreach or contact data."""
import argparse
import csv
import json
import re
import sqlite3
import sys
from pathlib import Path

def region(state, postcode, metro):
    if state == "TAS":
        return (0, "Tasmania")
    # City requires the operator's licensed postcode-to-region correspondence;
    # ambiguous postcode assignments must be omitted by the exporter.
    candidate = metro.get((state, postcode))
    if candidate == "Greater Melbourne" and state == "VIC":
        return (1, candidate)
    if candidate == "Greater Sydney" and state == "NSW":
        return (2, candidate)
    return (3 if state else 4, state or "unknown")

def load_metro(path):
    if not path:
        return {}
    seen, conflicts = {}, set()
    with path.open(newline="", encoding="utf-8") as stream:
        for r in csv.DictReader(stream):
            key = (r["state"], r["postcode"])
            value = r["region"]
            if key in seen and seen[key] != value:
                conflicts.add(key)
            seen[key] = value
    return {k:v for k,v in seen.items() if k not in conflicts}

def load_industry(path):
    # Optional licensed and verified entity-level assignments only.
    # ABS aggregate counts are never an entity-level industry assignment.
    if not path:
        return {}
    seen, conflicts = {}, set()
    with path.open(newline="", encoding="utf-8") as stream:
        for r in csv.DictReader(stream):
            abn, div, ref = r["abn"], r["division"], r["evidence_ref"]
            if not re.fullmatch("[0-9]{11}", abn) or not re.fullmatch("[A-S]", div) or not ref.strip() or len(ref)>512:
                raise ValueError("invalid industry evidence row")
            if abn in seen and seen[abn][0] != div:
                conflicts.add(abn)
            seen[abn] = (div, ref)
    return {k:v for k,v in seen.items() if k not in conflicts}

def rows(db, metro, industry, cohort="all"):
    snapshot = db.execute("SELECT name,extracted_at,partial FROM snapshot WHERE id=1").fetchone()
    if snapshot is None:
        raise ValueError("ABR snapshot required")
    # State/postcode index avoids national scans for the initial Tasmania cohort.
    base = ("SELECT a.abn,l.state,l.postcode,EXISTS(SELECT 1 FROM observation o WHERE o.abn=a.abn) "
            "FROM abr_location l JOIN abr a USING(abn) WHERE l.state=? ORDER BY l.postcode,l.abn")
    unknown = ("SELECT a.abn,NULL,NULL,EXISTS(SELECT 1 FROM observation o WHERE o.abn=a.abn) "
               "FROM abr a LEFT JOIN abr_location l USING(abn) WHERE l.abn IS NULL ORDER BY a.abn")
    if cohort == "all":
        phases = [(0, ["TAS"]), (1, ["VIC"]), (2, ["NSW"]),
                  (3, ["ACT","NSW","NT","QLD","SA","VIC","WA"]), (4, [None])]
    else:
        wanted, state = {"Tasmania":(0,"TAS"),"Greater Melbourne":(1,"VIC"),"Greater Sydney":(2,"NSW")}[cohort]
        phases = [(wanted,[state])]
    for wanted, states in phases:
        for selected in states:
            cursor = db.execute(unknown) if selected is None else db.execute(base,(selected,))
            for abn,state,postcode,observed in cursor:
                priority, name = region(state,postcode,metro)
                if priority != wanted:
                    continue
                division, evidence = industry.get(abn, ("unknown", None))
                yield {"abn":abn,"region":name,"priority":priority,"state":state,
                       "postcode":postcode,"industry":division,"industry_evidence":evidence,
                       "location_evidence":"ABR main business location" if state else None,
                       "snapshot":snapshot[0],"extracted_at":snapshot[1],"partial":bool(snapshot[2]),
                       "has_published_abn_mention":bool(observed),"action":"audit_existing_evidence" if observed else "resolve_from_existing_corpus"}

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--db",required=True,type=Path)
    ap.add_argument("--metro",type=Path,help="approved state,postcode,region CSV")
    ap.add_argument("--industry",type=Path,help="approved abn,division,evidence_ref CSV")
    ap.add_argument("--limit",type=int,default=50000)
    ap.add_argument("--cohort",choices=["Tasmania","Greater Melbourne","Greater Sydney","all"],default="Tasmania")
    args=ap.parse_args()
    if not 1<=args.limit<=5000000: ap.error("limit out of range")
    metro,industry=load_metro(args.metro),load_industry(args.industry)
    with sqlite3.connect(args.db.resolve(strict=True).as_uri()+"?mode=ro",uri=True) as db:
        db.execute("PRAGMA query_only=ON")
        count=0
        for r in rows(db,metro,industry,args.cohort):
            if args.cohort!="all" and r["region"]!=args.cohort: continue
            print(json.dumps(r,separators=(",",":")))
            count+=1
            if count>=args.limit: break
    print(f"private queue emitted {count} admitted corporate records; no outreach",file=sys.stderr)
if __name__=="__main__":main()
