#!/usr/bin/env python3
"""Licensed Tasmania place inventory, including missing website fields."""
import argparse, collections, concurrent.futures, hashlib, json, re, unicodedata
from pathlib import Path
from urllib.parse import urlsplit
import pyarrow.parquet as pq
from bounded_parquet import RangeReader
from collect_overture import BOUND, ASSET_PREFIX, ALLOWED, TAS_CODES, locality, selects
from collect_osm import host, SHARED

COLS=['id','names.primary','confidence','websites','socials','addresses.list.element.locality','addresses.list.element.region','addresses.list.element.country','basic_category','taxonomy.primary','taxonomy.hierarchy','operating_status','bbox','sources.list.element.dataset','sources.list.element.license']
SECTORS=[
 ('Aged care',r'aged_care|nursing_home|retirement_home|elder_care|assisted_living|senior_care|retirement_community|agedcare'),
 ('Disability support',r'disability|disabled|special_needs|ndis'),
 ('Allied health',r'physiother|physical_therap|occupational_therap|speech_therap|podiatr|optometr|dietiti|audiolog|chiropract|psycholog|osteopath|allied_health|rehabilitation'),
 ('GP and medical',r'general_practi|family_medicine|medical_clinic|doctor|physician|health_clinic|medical_center|medical_centre|hospital|dental|dentist|pharmac|medical_service|healthcare'),
 ('Charity and community',r'charity|nonprofit|non_profit|not_for_profit|ngo|community|social_service|food_bank|volunteer|religious_organization|religious_society'),
 ('Surveying and planning',r'surveyor|surveying|land_survey|town_planning|urban_planning|geospatial|cartograph'),
 ('Engineering',r'engineer|structural_design|civil_design|geotechnic'),
 ('Construction and trades',r'construction|builder|building_contractor|plumb|electrician|roofing|carpent|masonry|contractor|home_service|home_improvement|architect'),
 ('Agriculture and agtech',r'agricultur|agritech|agtech|farm|livestock|horticultur|orchard|vineyard|aquaculture|dairy|forestry|agronom'),
 ('Mining and industrial',r'quarr|mining|industrial|manufactur|industrial_equipment'),
 ('Restaurants and hospitality',r'restaurant|cafe|coffee_shop|bar_and|pub|food_service|fast_food|hotel|motel|lodging|accommodation|brewery|winery|hospitality'),
 ('Hair and beauty',r'hairdress|hair_salon|barber|beauty_salon|beauty_service|personal_or_beauty|nail_salon|spa'),
 ('Technology and agencies',r'software|information_technology|computer|it_service|web_design|digital_marketing|marketing_agency|advertis|telecommunicat|technology'),
 ('Finance and professional',r'account|finance|financial|bank|insurance|lawyer|legal_service|recruit|professional_service|business_consult|management_consult|real_estate'),
 ('Transport and automotive',r'auto|truck|transport|logistic|freight|mechanic|car_dealer'),
 ('Education and government',r'school|university|college|education|government|public_service|library'),
 ('Retail and other services',r'shop|retail|store|market|personal_service'),
]
def sector(cat, tax):
    ss=' '.join([cat,tax.get('primary') or '',*(tax.get('hierarchy') or [])])
    for key,rx in SECTORS:
        if re.search(rx,ss,re.I):return key
    return 'Other organisations'
def label(v):
    v=unicodedata.normalize('NFKC',v or '')
    v=' '.join(v.split())
    if not 2<=len(v)<=160 or '@' in v or '://' in v or any(unicodedata.category(c).startswith('C') for c in v):return None
    return v
def platform(v):
    try:
        h=(urlsplit(v if '://' in v else 'https://'+v).hostname or '').lower().rstrip('.')
        return bool(h and any(h==s or h.endswith('.'+s) for s in SHARED))
    except (ValueError,TypeError):return False
def convert(r,ct):
    b=r.get('bbox')
    if not b or not (BOUND[0]<=b['xmin']<=BOUND[2] and BOUND[1]<=b['ymin']<=BOUND[3]):return
    addresses=[x for x in (r.get('addresses') or []) if x and x.get('country')=='AU' and x.get('region') in TAS_CODES]
    if not addresses:return
    ct['explicit_tas_places']+=1
    if r.get('operating_status') in ('permanently_closed','closed'):ct['closed']+=1;return
    name=label((r.get('names') or {}).get('primary'));cat=r.get('basic_category') or '';tax=r.get('taxonomy') or {}
    if not name or not re.fullmatch(r'[a-z0-9_]{1,80}',cat) or cat in {'residential','residence','house','home','private_residence','unknown','individual_person','person','private_household'}:
        ct['unnamed_or_unclassified']+=1;return
    src={(x.get('dataset'),x.get('license')) for x in (r.get('sources') or []) if x}
    if not src or any(not d or l not in ALLOWED for d,l in src):ct['license_excluded']+=1;return
    place=r.get('id')
    if not isinstance(place,str) or not place or len(place)>128:return
    local=sorted({v for x in addresses if (v:=locality(x.get('locality')))})
    town=local[0] if len(local)==1 else 'Unassigned locality'
    websites=sorted({h for w in (r.get('websites') or []) if isinstance(w,str) and (h:=host(w))})
    presence='website_listed' if websites else 'platform_listed' if any(platform(w) for w in (r.get('websites') or [])) or bool(r.get('socials')) else 'website_not_listed'
    return {'id':place,'name':name,'locality':town,'sector':sector(cat,tax),'category':cat,'hosts':websites,'presence':presence,'audit_status':'not_audited','sources':[{'dataset':d,'license':l} for d,l in sorted(src)]}
def main():
    ap=argparse.ArgumentParser();ap.add_argument('--items',type=Path,required=True);ap.add_argument('--out',type=Path,required=True);a=ap.parse_args()
    items=json.loads(a.items.read_text())
    if len(items)!=1:raise ValueError('unexpected asset layout')
    asset=items[0]['assets']['aws'];u=asset['href'];z=asset['file:size']
    if not u.startswith(ASSET_PREFIX) or not u.endswith('.zstd.parquet') or not 0<z<2_000_000_000:raise ValueError('unapproved asset')
    release=u.removeprefix(ASSET_PREFIX).split('/')[0]
    if not re.fullmatch(r'\d{4}-\d{2}-\d{2}\.\d+',release):raise ValueError('invalid release')
    reader=RangeReader(u,z,max_bytes=8_000_000,max_requests=4);p=pq.ParquetFile(reader);groups=selects(p);meta=p.metadata
    def extract(i):
        f=RangeReader(u,z,max_bytes=4_000_000,max_requests=18)
        q=pq.ParquetFile(f,metadata=meta,pre_buffer=True);t=q.read_row_group(i,columns=COLS,use_threads=False);ct=collections.Counter()
        rows=[v for r in t.to_pylist() if (v:=convert(r,ct))]
        return rows,ct,f.bytes,f.requests
    rows=[];ct=collections.Counter();nbytes=reader.bytes;nreq=reader.requests
    with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
        for i,(r,c,b,n) in zip(groups,pool.map(extract,groups)):
            rows.extend(r);ct.update(c);nbytes+=b;nreq+=n;print('group',i,len(r),b,flush=True)
    if nbytes>56_000_000 or len({r['id'] for r in rows})!=len(rows):raise ValueError('budget or duplicate violation')
    rows.sort(key=lambda r:(r['name'].casefold(),r['id']));raw=''.join(json.dumps(r,ensure_ascii=False,separators=(',',':'))+'\n' for r in rows).encode()
    a.out.mkdir(parents=True,exist_ok=False);(a.out/'places.ndjson').write_bytes(raw)
    counts=collections.Counter(r['presence'] for r in rows);sectors=collections.Counter(r['sector'] for r in rows);towns=collections.Counter(r['locality'] for r in rows)
    m={'source':'Overture Maps Foundation Places '+release,'source_url':u,'license_url':'https://docs.overturemaps.org/attribution/','release':release,'places':len(rows),'presence':dict(counts),'sector_counts':dict(sectors),'locality_counts':dict(towns),'downloaded_bytes':nbytes,'range_requests':nreq,'filters':dict(ct),'sha256':hashlib.sha256(raw).hexdigest(),'limitations':['Place records may represent branches or duplicate organisations; not ABN entities.','Website not listed is an unknown, NOT confirmed no website.','Presence is source metadata, NOT a live audit.','No emails, phone numbers, addresses, social profile URLs, precise coordinates or individual contact identities.','Only allowed source licences; named public places excluded if licence unclear.']}
    (a.out/'manifest.json').write_text(json.dumps(m,indent=2,sort_keys=True)+'\n');print(json.dumps({k:m[k] for k in ('places','presence','sector_counts','downloaded_bytes','filters')},indent=2))
if __name__=='__main__':main()
