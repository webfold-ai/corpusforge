#!/usr/bin/env python3
"""One bounded download, candidate-only output, reproducible integrity gates."""
import argparse, gzip, hashlib, json, subprocess, sys, tempfile
from pathlib import Path
from datetime import datetime, timezone
SOURCE='https://download.geofabrik.de/australia-oceania/australia/tasmania-latest.osm.pbf'
MAX_BYTES=80_000_000
def require(cond,msg):
    if not cond: raise ValueError(msg)
def digest(data): return hashlib.sha256(data).hexdigest()
def validate(out, previous):
    m=json.loads((out/'manifest.json').read_text())
    b=(out/'observations.ndjson').read_bytes()
    rows=[json.loads(l) for l in b.splitlines()]
    require(digest(b)==m['observations_sha256'],'observation digest mismatch')
    require(len(rows)==m['observations'],'row count mismatch')
    require(len({r['host'] for r in rows})==m['distinct_hosts'],'host count mismatch')
    require(m['license']=='ODbL-1.0','unexpected licence')
    require(m['distinct_hosts']>=800,'unexpectedly small regional coverage')
    issue=datetime.fromisoformat(m['source_replication_timestamp'].replace('Z','+00:00'))
    age=(datetime.now(timezone.utc)-issue).total_seconds()
    require(-86400 <= age <= 14*86400,'stale or future source')
    if previous:
        require(m['distinct_hosts']>=0.8*previous['distinct_hosts'],'coverage decreased >20%; review needed')
        require(m['distinct_hosts']<=1.5*previous['distinct_hosts'],'coverage increased >50%; review needed')
        require(m['source_replication_timestamp']>=previous['source_replication_timestamp'],'source timestamp regressed')
        if m['source_sha256']==previous['source_sha256']:
            require(m['observations_sha256']==previous['observations_sha256'],'same source but different extraction')
            return m,'unchanged'
    return m,'candidate'
def main():
    p=argparse.ArgumentParser();p.add_argument('--out',required=True,type=Path);p.add_argument('--previous',type=Path);p.add_argument('--local-pbf',type=Path);a=p.parse_args()
    require(not a.out.exists(),'output exists; use a fresh candidate path')
    prior=json.loads(a.previous.read_text()) if a.previous else None
    with tempfile.TemporaryDirectory() as tmp:
        f=a.local_pbf or Path(tmp)/'tasmania.pbf'
        if not a.local_pbf:
            subprocess.run(['curl','--fail','--silent','--show-error','--location','--max-redirs','2','--proto','=https','--proto-redir','=https','--max-filesize',str(MAX_BYTES),'--connect-timeout','15','--max-time','180',SOURCE,'-o',str(f)],check=True)
        require(0<f.stat().st_size<=MAX_BYTES,'source exceeds byte budget')
        candidate=Path(tmp)/'candidate'
        subprocess.run([sys.executable,str(Path(__file__).with_name('collect_osm.py')),str(f),str(candidate)],check=True,stdout=subprocess.DEVNULL,timeout=180)
        m,status=validate(candidate,prior)
        compressed=gzip.compress((candidate/'observations.ndjson').read_bytes(),mtime=0)
        m.update(gzip_sha256=digest(compressed),gzip_bytes=len(compressed))
        a.out.mkdir(parents=True)
        (a.out/'manifest.json').write_text(json.dumps(m,indent=2,sort_keys=True)+'\n')
        (a.out/'observations.ndjson.gz').write_bytes(compressed)
        (a.out/'refresh.json').write_text(json.dumps({'status':status,'source_bytes':f.stat().st_size,'publish':False})+'\n')
        print(json.dumps({'status':status,'hosts':m['distinct_hosts'],'au_hosts':m['distinct_au_hosts'],'source_bytes':f.stat().st_size,'output_bytes':len(compressed),'publish':False}))
if __name__=='__main__':main()
