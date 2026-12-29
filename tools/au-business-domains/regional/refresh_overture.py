#!/usr/bin/env python3
"""Bounded STAC discovery and release-gated candidate collection."""
import argparse, concurrent.futures, gzip, hashlib, json, re, subprocess, sys, tempfile
from pathlib import Path
from urllib.parse import urlsplit
ROOT='https://stac.overturemaps.org/'
VERSION=re.compile(r'\d{4}-\d{2}-\d{2}\.\d+')
def get(url):
    u=urlsplit(url)
    if u.scheme!='https' or u.netloc!='stac.overturemaps.org' or u.query or u.fragment or not u.path.endswith('.json') or '..' in u.path:raise ValueError('unapproved STAC URL')
    return json.loads(subprocess.check_output(['curl','-fsS','--proto','=https','--connect-timeout','10','--max-time','20','--max-filesize','1000000',url]))
def discover(release):
    collection=get(ROOT+release+'/places/place/collection.json')
    links=[l['href'] for l in collection['links'] if l['rel']=='item']
    if not 1<=len(links)<=32:raise ValueError('unexpected number of STAC items')
    def item(url):
        if not url.startswith(ROOT+release+'/places/place/'):raise ValueError('wrong release path')
        a=get(url);b=a['bbox']
        if b[0]<=149 and b[2]>=143 and b[1]<=-39.5 and b[3]>=-44:return {'bbox':b,'id':a['id'],'assets':a['assets'],'num_row_groups':a['properties']['num_row_groups']}
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:return [a for a in pool.map(item,links) if a]
def main():
    p=argparse.ArgumentParser();p.add_argument('--out',required=True,type=Path);p.add_argument('--previous',required=True,type=Path);a=p.parse_args()
    previous=json.loads(a.previous.read_text());catalog=get(ROOT+'catalog.json')
    versions=[]
    for l in catalog['links']:
        if l['rel']=='child' and l['href'].startswith(ROOT):
            v=l['href'].removeprefix(ROOT).split('/')[0]
            if VERSION.fullmatch(v):versions.append(v)
    release=max(versions);old=previous['source'].rsplit(' ',1)[-1]
    if not VERSION.fullmatch(old) or release<old:raise ValueError('release regression')
    if a.out.exists():raise ValueError('output exists')
    if release==old:
        a.out.mkdir(parents=True);(a.out/'manifest.json').write_text(json.dumps(previous,indent=2,sort_keys=True)+'\n');(a.out/'refresh.json').write_text(json.dumps({'status':'unchanged','source_release':release,'publish':False})+'\n');print('unchanged '+release);return
    items=discover(release)
    with tempfile.TemporaryDirectory() as t:
        t=Path(t);(t/'items.json').write_text(json.dumps(items));subprocess.run([sys.executable,str(Path(__file__).with_name('collect_overture.py')),'--items',str(t/'items.json'),'--out',str(t/'candidate')],check=True,timeout=300)
        m=json.loads((t/'candidate/manifest.json').read_text());b=(t/'candidate/observations.ndjson').read_bytes()
        if not 0.8*previous['distinct_hosts']<=m['distinct_hosts']<=1.5*previous['distinct_hosts'] or hashlib.sha256(b).hexdigest()!=m['observations_sha256']:raise ValueError('candidate failed quality gate')
        subprocess.run([sys.executable,str(Path(__file__).with_name('package_overture.py')),str(t/'candidate'),str(a.out)],check=True,timeout=60)
        (a.out/'refresh.json').write_text(json.dumps({'status':'candidate','source_release':release,'publish':False})+'\n')
if __name__=='__main__':main()
