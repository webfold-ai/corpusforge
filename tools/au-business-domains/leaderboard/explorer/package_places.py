#!/usr/bin/env python3
"""Compact immutable public place directory; never an audit or business-register count."""
import argparse, base64, collections, gzip, hashlib, json, os, re, shutil, tempfile
from pathlib import Path

FORMAT = 'webfold.place-pack.v2'
IDENTITY = 'overture-place-sha256-v1'
PRESENCE = ['website_listed', 'platform_listed', 'website_not_listed']
VERSION_RE = re.compile(r'\d{4}-\d{2}-\d{2}\.\d+-[a-f0-9]{12}-p2')
KEY_RE = re.compile(r'ovp_[A-Za-z0-9_-]{43}')
MAX_ROWS, MAX_SHARDS, MAX_COMPRESSED, MAX_RAW = 100000, 40, 45000, 300000
LICENSES={'CC0-1.0','CDLA-Permissive-2.0'}
SOURCE_PREFIX='https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com/release/'

def attribution(m):
    if m.get('license_url')!='https://docs.overturemaps.org/attribution/' or not isinstance(m.get('source_url'),str) or not m['source_url'].startswith(SOURCE_PREFIX+m['release']+'/') or not m['source_url'].endswith('.zstd.parquet'):
        raise ValueError('unapproved source attribution')
    for name in ('towns','sectors'):
        values=m.get(name)
        if not isinstance(values,list) or not values or any(not isinstance(v,str) or not v for v in values) or len(set(values))!=len(values):raise ValueError('invalid dictionary')
    srcs=m.get('sources')
    if not isinstance(srcs,list) or not srcs or any(not isinstance(x,list) or len(x)!=2 or not isinstance(x[0],str) or not x[0] or x[1] not in LICENSES for x in srcs):raise ValueError('invalid source attribution')

def dump(x): return json.dumps(x, ensure_ascii=False, separators=(',', ':')).encode()

def canonical(x):
    if isinstance(x,dict):return '{'+','.join(dump(k).decode()+':'+canonical(x[k]) for k in sorted(x,key=lambda k:k.encode('utf-16-be')))+'}'
    if isinstance(x,list):return '['+','.join(canonical(v) for v in x)+']'
    return dump(x).decode()

def pack_digest(m):
    return hashlib.sha256(canonical({k:v for k,v in m.items() if k not in ('version','pack_sha256')}).encode()).hexdigest()

def source_key(value):
    # Opaque, source-namespaced identity; no ABN/company or name matching.
    if not isinstance(value, str) or not value or len(value) > 128 or any(ord(c) < 32 or ord(c) == 127 for c in value):
        raise ValueError('invalid source place ID')
    digest = hashlib.sha256(b'overture:places:v1\0' + value.encode('utf-8')).digest()
    return 'ovp_' + base64.urlsafe_b64encode(digest).rstrip(b'=').decode('ascii')

def town(r): return r['locality'].strip().title().replace('St. ', 'St ').replace('Saint ', 'St ')

def validate_pack(path):
    raw = (path/'manifest.json').read_bytes()
    if len(raw) > 50000: raise ValueError('manifest size')
    m = json.loads(raw)
    if m.get('format') != FORMAT or m.get('identity') != IDENTITY or not VERSION_RE.fullmatch(m.get('version', '')):
        raise ValueError('manifest identity/version')
    if not 0 < m['total'] <= MAX_ROWS or not 0 < len(m['shards']) <= MAX_SHARDS:
        raise ValueError('manifest bounds')
    if m['version'] != m['release']+'-'+m['pack_sha256'][:12]+'-p2' or not re.fullmatch('[a-f0-9]{64}',m['source_sha256']) or m['pack_sha256']!=pack_digest(m):
        raise ValueError('source version mismatch')
    attribution(m)
    keys=set(); presence=collections.Counter(); sectors=collections.Counter(); towns=collections.Counter()
    for i,s in enumerate(m['shards']):
        expected=f'places-{i:03d}.json'
        if s['file']!=expected or not 0<s['bytes']<=MAX_COMPRESSED or not 0<s['count']<=1900:
            raise ValueError('shard descriptor')
        zipped=(path/expected).read_bytes()
        if len(zipped)!=s['bytes'] or hashlib.sha256(zipped).hexdigest()!=s['sha256']:
            raise ValueError('shard digest')
        with gzip.open(path/expected,'rb') as f: data=f.read(MAX_RAW+1)
        if len(data)>MAX_RAW: raise ValueError('shard expanded bound')
        rows=json.loads(data)
        if not isinstance(rows,list) or len(rows)!=s['count']: raise ValueError('shard count')
        for r in rows:
            if not isinstance(r,list) or len(r)!=7 or not isinstance(r[0],str) or not r[0] or len(r[0])>160:
                raise ValueError('place row')
            if type(r[1]) is not int or not 0<=r[1]<len(m['towns']) or type(r[2]) is not int or not 0<=r[2]<len(m['sectors']):
                raise ValueError('place dictionary index')
            if not isinstance(r[3],list) or any(not isinstance(h,str) or not h or len(h)>253 for h in r[3]):
                raise ValueError('host list')
            if type(r[4]) is not int or not 0<=r[4]<len(PRESENCE) or not isinstance(r[5],list) or not r[5] or any(type(j) is not int or not 0<=j<len(m['sources']) for j in r[5]):
                raise ValueError('presence or attribution')
            if not isinstance(r[6],str) or not KEY_RE.fullmatch(r[6]) or r[6] in keys: raise ValueError('duplicate or invalid place identity')
            keys.add(r[6]);presence[PRESENCE[r[4]]]+=1;sectors[m['sectors'][r[2]]]+=1;towns[m['towns'][r[1]]]+=1
    if len(keys)!=m['total'] or dict(presence)!=m['presence'] or dict(sectors)!=m['sector_counts'] or dict(towns)!=m['town_counts']:
        raise ValueError('manifest aggregate mismatch')
    return {'schema':'webfold.place-pack-validation.v1','version':m['version'],'manifest_sha256':hashlib.sha256(raw).hexdigest(),'total':len(keys),'shards':len(m['shards']),'identity':IDENTITY,'state':'validated_local_not_promoted'}

def pack(source,out):
    m=json.loads((source/'manifest.json').read_text())
    raw=(source/'places.ndjson').read_bytes()
    if hashlib.sha256(raw).hexdigest()!=m['sha256']: raise ValueError('raw source digest')
    rows=[json.loads(s) for s in raw.splitlines()]
    if not 0<len(rows)<=MAX_ROWS or len(rows)!=m['places']: raise ValueError('source row count')
    keys=[source_key(r['id']) for r in rows]
    if len(set(keys))!=len(keys): raise ValueError('duplicate source identity')
    if not re.fullmatch(r'\d{4}-\d{2}-\d{2}\.\d+',m['release']): raise ValueError('source release')
    for r in rows:
        if not isinstance(r['sources'],list) or not r['sources'] or any(not x.get('dataset') or x.get('license') not in LICENSES for x in r['sources']):
            raise ValueError('missing or unapproved attribution')
    towns=sorted({town(r) for r in rows},key=lambda x:(x.casefold(),x))
    sectors=sorted({r['sector'] for r in rows})
    srcs=sorted({(s['dataset'],s['license']) for r in rows for s in r['sources']})
    ti={x:i for i,x in enumerate(towns)};si={x:i for i,x in enumerate(sectors)};ai={x:i for i,x in enumerate(srcs)}
    data=[[r['name'],ti[town(r)],si[r['sector']],r['hosts'],PRESENCE.index(r['presence']),[ai[(s['dataset'],s['license'])] for s in r['sources']],key] for r,key in zip(rows,keys)]
    presence=dict(collections.Counter(r['presence'] for r in rows))
    sector_counts=dict(collections.Counter(r['sector'] for r in rows))
    if presence!=m['presence'] or sector_counts!=m['sector_counts']: raise ValueError('source aggregate mismatch')
    if out.exists(): raise FileExistsError('immutable output already exists')
    out.parent.mkdir(parents=True,exist_ok=True)
    stage=Path(tempfile.mkdtemp(prefix='.place-pack-',dir=out.parent))
    shards=[]
    try:
        def write(group):
            b=dump(group);z=gzip.compress(b,mtime=0)
            if len(z)>MAX_COMPRESSED or len(b)>MAX_RAW:
                k=len(group)//2
                if not k: raise ValueError('oversized row')
                write(group[:k]);write(group[k:]);return
            if len(shards)>=MAX_SHARDS: raise ValueError('shard bound')
            name=f'places-{len(shards):03d}.json'
            (stage/name).write_bytes(z)
            shards.append({'file':name,'count':len(group),'bytes':len(z),'sha256':hashlib.sha256(z).hexdigest()})
        for i in range(0,len(data),1900):write(data[i:i+1900])
        manifest={'format':FORMAT,'identity':IDENTITY,'release':m['release'],'source_sha256':m['sha256'],'source':m['source'],'source_url':m['source_url'],'license_url':m['license_url'],'total':len(rows),'presence':presence,'towns':towns,'sectors':sectors,'sources':srcs,'sector_counts':sector_counts,'town_counts':dict(collections.Counter(town(r) for r in rows)),'shards':shards,'limitations':m['limitations']}
        manifest['pack_sha256']=pack_digest(manifest)
        version=m['release']+'-'+manifest['pack_sha256'][:12]+'-p2'
        manifest['version']=version
        (stage/'manifest.json').write_bytes(dump(manifest))
        validated=validate_pack(stage)
        (stage/'validation-receipt.json').write_bytes(dump(validated))
        if out.exists(): raise FileExistsError('immutable output already exists')
        os.rename(stage,out)
        print(version,len(rows),len(shards),sum(s['bytes'] for s in shards))
        return validated
    finally:
        if stage.exists(): shutil.rmtree(stage)

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('source',type=Path);p.add_argument('out',type=Path,nargs='?');p.add_argument('--validate-only',action='store_true');a=p.parse_args()
    if a.validate_only:
        if a.out is not None:p.error('--validate-only takes a single package path')
        print(json.dumps(validate_pack(a.source),sort_keys=True))
    elif a.out is None:p.error('output directory required')
    else:pack(a.source,a.out)
