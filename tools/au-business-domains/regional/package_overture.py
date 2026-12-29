#!/usr/bin/env python3
"""Build deterministic, bounded R2 objects partitioned by exact host."""
import argparse, gzip, hashlib, json
from pathlib import Path
def digest(b):return hashlib.sha256(b).hexdigest()
def main():
    p=argparse.ArgumentParser();p.add_argument('source',type=Path);p.add_argument('out',type=Path);a=p.parse_args()
    m=json.loads((a.source/'manifest.json').read_text());raw=(a.source/'observations.ndjson').read_bytes()
    if digest(raw)!=m['observations_sha256']:raise ValueError('source digest mismatch')
    lines=raw.splitlines(keepends=True);a.out.mkdir(parents=True,exist_ok=False);files=[]
    # Don't split identical host observations across chunks. At most 700 typical rows.
    groups=[]
    for l in lines:
        h=json.loads(l)['host']
        if not groups or groups[-1][0]!=h:groups.append((h,[l]))
        else:groups[-1][1].append(l)
    chunk=[];lo=None;prev=None
    def flush(chunk,lo,prev):
        if not chunk:return
        b=b''.join(chunk);z=gzip.compress(b,mtime=0);key=f'hosts-{len(files):04}.ndjson.gz'
        if len(z)>60_000:raise ValueError('shard >60 KB; lower chunk target')
        (a.out/key).write_bytes(z)
        files.append({'key':key,'first_host':lo,'last_host':prev,'rows':len(chunk),'gzip_sha256':digest(z),'raw_sha256':digest(b),'bytes':len(z)})
    for h,rows in groups:
        if chunk and len(chunk)+len(rows)>700:flush(chunk,lo,prev);chunk=[];lo=None
        if lo is None:lo=h
        chunk.extend(rows);prev=h
    flush(chunk,lo,prev)
    if sum(x['rows'] for x in files)!=m['observations']:raise ValueError('row mismatch')
    m['storage']={'format':'host-sorted NDJSON, independent gzip objects','objects':files,'bytes':sum(x['bytes'] for x in files)}
    (a.out/'manifest.json').write_text(json.dumps(m,indent=2,sort_keys=True)+'\n')
    print(len(files),m['storage']['bytes'])
if __name__=='__main__':main()
