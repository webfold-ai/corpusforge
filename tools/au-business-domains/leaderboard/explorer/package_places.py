#!/usr/bin/env python3
"""Compact versioned public directory, never an audit or a business-register count."""
import argparse, collections, gzip, hashlib, json
from pathlib import Path

def dump(x): return json.dumps(x,ensure_ascii=False,separators=(',',':')).encode()
def pack(source,out):
    m=json.loads((source/'manifest.json').read_text())
    rows=[json.loads(s) for s in (source/'places.ndjson').read_text().splitlines()]
    def town(r):return r['locality'].strip().title().replace('St. ','St ').replace('Saint ','St ')
    towns=sorted({town(r) for r in rows},key=str.casefold)
    sectors=sorted({r['sector'] for r in rows})
    srcs=sorted({(s['dataset'],s['license']) for r in rows for s in r['sources']})
    pnames=['website_listed','platform_listed','website_not_listed']
    data=[[r['name'],towns.index(town(r)),sectors.index(r['sector']),r['hosts'],pnames.index(r['presence']),[srcs.index((s['dataset'],s['license'])) for s in r['sources']]] for r in rows]
    release=m['release']+'-'+m['sha256'][:12]
    out.mkdir(parents=True,exist_ok=True)
    shards=[]
    def write(group):
        z=gzip.compress(dump(group),mtime=0)
        if len(z)>45000:
            k=len(group)//2
            if not k: raise ValueError('oversized row')
            write(group[:k]);write(group[k:]);return
        name=f'places-{len(shards):03d}.json'
        (out/name).write_bytes(z)
        shards.append({'file':name,'count':len(group),'bytes':len(z),'sha256':hashlib.sha256(z).hexdigest()})
    for i in range(0,len(data),1900):write(data[i:i+1900])
    manifest={'version':release,'release':m['release'],'source':m['source'],'source_url':m['source_url'],'license_url':m['license_url'],'total':len(rows),'presence':m['presence'],'towns':towns,'sectors':sectors,'sources':srcs,'sector_counts':m['sector_counts'],'town_counts':dict(collections.Counter(town(r) for r in rows)),'shards':shards,'limitations':m['limitations']}
    (out/'manifest.json').write_bytes(dump(manifest))
    print(release,len(rows),len(shards),sum(s['bytes'] for s in shards))
if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('source',type=Path);p.add_argument('out',type=Path);a=p.parse_args();pack(a.source,a.out)
