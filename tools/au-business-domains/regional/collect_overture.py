#!/usr/bin/env python3
"""Fetch only Tasmania-intersecting Parquet row groups; keep public website facts."""
import argparse, collections, concurrent.futures, hashlib, json, math, re
from pathlib import Path
import pyarrow.parquet as pq
from bounded_parquet import RangeReader
from collect_osm import host
BOUND=(143,-44,149,-39.5)
COLS=['id','confidence','websites','addresses.list.element.locality','addresses.list.element.region','addresses.list.element.country','basic_category','operating_status','bbox','sources.list.element.dataset','sources.list.element.license','sources.list.element.property']
ALLOWED={'CDLA-Permissive-2.0','CC0-1.0'}
# Foursquare/Apache data omitted until its NOTICE is packaged.
TAS_CODES={'AU-TAS','TAS','Tasmania'}
ASSET_PREFIX='https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com/release/'
def selects(p):
    groups=[]
    for i in range(p.metadata.num_row_groups):
        rg=p.metadata.row_group(i); cols={rg.column(j).path_in_schema:rg.column(j) for j in range(rg.num_columns)}
        b={k:cols['bbox.'+k].statistics for k in ['xmin','ymin','xmax','ymax']}
        if not all(s and s.has_min_max for s in b.values()): raise ValueError('missing bbox statistics')
        if b['xmin'].min<=BOUND[2] and b['xmax'].max>=BOUND[0] and b['ymin'].min<=BOUND[3] and b['ymax'].max>=BOUND[1]:groups.append(i)
    if not groups or len(groups)>12:raise ValueError('unexpected row group selection')
    return groups
def locality(a):
    s=' '.join((a or '').split())
    return s if 1<=len(s)<=64 and re.fullmatch(r"[A-Za-z][A-Za-z .’'\-]*",s) else None
def convert(r,counters):
    b=r['bbox']
    if not b or not (BOUND[0]<=b['xmin']<=BOUND[2] and BOUND[1]<=b['ymin']<=BOUND[3]):return []
    a=[a for a in (r['addresses'] or []) if a and a['country']=='AU' and a['region'] in TAS_CODES]
    if not a:return []
    counters['tas_explicit_region_records']+=1
    if r['operating_status'] in ('permanently_closed','closed'):return []
    s=r['basic_category']
    if not s or not re.fullmatch(r'[a-z0-9_]{1,80}',s) or s in {'residential','residence','house','home','private_residence','unknown'}:return []
    websites={h for w in (r['websites'] or []) if (h:=host(w))}
    if not websites:return []
    sources={(x['dataset'],x['license']) for x in (r['sources'] or []) if x}
    if not sources or any(not d or l not in ALLOWED for d,l in sources):
        counters['license_excluded_website_records']+=1;return []
    towns=sorted({l for x in a if (l:=locality(x['locality']))})
    region=towns[0] if len(towns)==1 else 'Tasmania / locality unassigned'
    if not r['id'] or not isinstance(r['id'],str) or len(r['id'])>128:return []
    confidence=r['confidence']; confidence=confidence if isinstance(confidence,(int,float)) and math.isfinite(confidence) and 0<=confidence<=1 else None
    return [{'host':h,'locality':region,'region_basis':'explicit-source-region-and-bbox','category':s,'place_id':r['id'],'source_confidence':confidence,'sources':[{'dataset':d,'license':l} for d,l in sorted(sources)]} for h in sorted(websites)]
def main():
    ap=argparse.ArgumentParser();ap.add_argument('--items',required=True,type=Path);ap.add_argument('--out',required=True,type=Path);a=ap.parse_args()
    items=json.loads(a.items.read_text())
    if len(items)!=1:raise ValueError('expected exactly one Tasmania-intersecting asset; review release layout')
    asset=items[0]['assets']['aws']; u=asset['href'];z=asset['file:size']
    if not u.startswith(ASSET_PREFIX) or not u.endswith('.zstd.parquet') or not 0<z<2_000_000_000:raise ValueError('unapproved asset')
    release=u.removeprefix(ASSET_PREFIX).split('/')[0]
    if not re.fullmatch(r'\d{4}-\d{2}-\d{2}\.\d+',release):raise ValueError('invalid release')
    reader=RangeReader(u,z,max_bytes=8_000_000,max_requests=4);p=pq.ParquetFile(reader);groups=selects(p);meta=p.metadata
    def extract(i):
        f=RangeReader(u,z,max_bytes=2_500_000,max_requests=10)
        q=pq.ParquetFile(f,metadata=meta,pre_buffer=True)
        table=q.read_row_group(i,columns=COLS,use_threads=False);counts=collections.Counter();rows=[]
        for r in table.to_pylist():rows.extend(convert(r,counts))
        return rows,counts,f.bytes,f.requests
    rows=[];counts=collections.Counter();nbytes=reader.bytes;nreq=reader.requests
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        for i,(r,c,b,n) in zip(groups,pool.map(extract,groups)):
            rows.extend(r);counts.update(c);nbytes+=b;nreq+=n
            print('row_group',i,'observations',len(r),'download_bytes',b,flush=True)
    if nbytes>40_000_000:raise ValueError('global source budget exceeded')
    rows.sort(key=lambda r:(r['host'],r['place_id']))
    if len({(r['host'],r['place_id']) for r in rows})!=len(rows):raise ValueError('unexpected duplicate')
    observations=''.join(json.dumps(r,separators=(',',':'))+'\n' for r in rows).encode()
    hs={r['host'] for r in rows}; towns=collections.defaultdict(set); cats=collections.defaultdict(set);src=collections.Counter()
    for r in rows:
        towns[r['locality']].add(r['host']);cats[r['category']].add(r['host'])
        for s in r['sources']:src[(s['dataset'],s['license'])]+=1
    m={'source':'Overture Maps Foundation, Places, '+release,'source_url':u,'source_object_bytes':z,'source_license_url':'https://docs.overturemaps.org/attribution/','source_stac':'https://stac.overturemaps.org/'+release+'/places/place/collection.json','selected_row_groups':groups,'downloaded_bytes':nbytes,'range_requests':nreq,'observations_sha256':hashlib.sha256(observations).hexdigest(),'observations':len(rows),'distinct_hosts':len(hs),'distinct_au_hosts':sum(h.endswith('.au') for h in hs),'distinct_places':len({r['place_id'] for r in rows}),'filter_counts':dict(counts),'locality_host_counts':{k:len(v) for k,v in sorted(towns.items())},'category_host_counts':{k:len(v) for k,v in sorted(cats.items())},'source_licenses':[{'dataset':d,'license':l,'observation_count':n} for (d,l),n in sorted(src.items())],'limitations':['Only explicit Tasmania region plus geographic bounding box and website-bearing categorized places.','Source confidence is not business ownership or current operation verification.','Only CDLA-Permissive-2.0 and CC0-1.0 rows admitted. Apache/unknown licence rows excluded pending packaging.','No names, contact fields, exact coordinates or addresses output.','Locality is a source label, not verified ASGS boundary or registered address.']}
    a.out.mkdir(parents=True,exist_ok=False);(a.out/'observations.ndjson').write_bytes(observations);(a.out/'manifest.json').write_text(json.dumps(m,indent=2,sort_keys=True)+'\n')
    print(json.dumps({k:m[k] for k in ['downloaded_bytes','range_requests','observations','distinct_hosts','distinct_au_hosts','distinct_places','filter_counts','source_licenses']},indent=2))
if __name__=='__main__':main()
