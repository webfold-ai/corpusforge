#!/usr/bin/env python3
"""Separate ODbL regional website observations; no contact or precise location data."""
import argparse, collections, hashlib, ipaddress, json, math, re
from pathlib import Path
from urllib.parse import urlsplit
import osmium

SOURCE = 'https://download.geofabrik.de/australia-oceania/australia/tasmania.html'
LICENCE = 'https://www.openstreetmap.org/copyright'
HUBS = {'Hobart':35,'Launceston':25,'Devonport':16,'Ulverstone':14,'Burnie':18,
        'St Helens':25,'Scottsdale':20,'Smithton':25,'Wynyard':15,'Queenstown':25,
        'Strahan':18,'New Norfolk':16,'Deloraine':20,'Oatlands':25,'Swansea':20,
        'Bicheno':18,'Triabunna':18,'Geeveston':17,'Huonville':18,'Latrobe':12,
        'George Town':17,'Longford':14,'Campbell Town':18,'Penguin':10,'Sheffield':15,
        'Rosebery':15,'Zeehan':18,'Bridport':15,'Bothwell':18,'Currie':25,'Whitemark':25}
PUBLIC_AMENITIES = {
 'restaurant':'food','cafe':'food','fast_food':'food','pub':'food','bar':'food','biergarten':'food',
 'pharmacy':'health','clinic':'health','doctors':'health','dentist':'health','hospital':'health',
 'veterinary':'health','bank':'finance','fuel':'automotive','car_rental':'automotive',
 'car_wash':'automotive','cinema':'culture','theatre':'culture','arts_centre':'culture',
 'marketplace':'retail','childcare':'education','kindergarten':'education','school':'education',
 'college':'education','university':'education','library':'public-service','townhall':'public-service',
 'community_centre':'community','post_office':'public-service','police':'public-service',
 'fire_station':'public-service','social_facility':'community','sports_centre':'recreation',
}
SHARED = {'facebook.com','instagram.com','linkedin.com','twitter.com','x.com','youtube.com','tiktok.com',
          'google.com','google.com.au','maps.app.goo.gl','linktr.ee','tripadvisor.com','tripadvisor.com.au',
          'booking.com','airbnb.com','airbnb.com.au','wikipedia.org','wikimedia.org','bit.ly','tinyurl.com'}
DNS = re.compile(r'(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{1,62}\Z')
def host(v):
    try:
        if not v or '@' in v or any(c.isspace() for c in v): return None
        u=urlsplit(v if '://' in v else 'https://'+v)
        if u.scheme not in ('http','https') or u.username or u.password: return None
        h=(u.hostname or '').lower().rstrip('.').encode('idna').decode()
        if not DNS.fullmatch(h) or h.endswith(('.local','.internal','.onion','.test','.invalid','.example')): return None
        if any(h==s or h.endswith('.'+s) for s in SHARED): return None
        if h.split('.')[0] in {'localhost','intranet','vpn','mail','webmail','auth','staff','sso','login','dev','staging','test'}: return None
        return h
    except (ValueError,UnicodeError): return None

def sector(t):
    if t.get('shop') not in (None,'no','vacant','closed'): return 'retail'
    if t.get('craft') not in (None,'no'): return 'trades'
    if t.get('office') not in (None,'no','vacant'): 
        return {'government':'public-service','insurance':'finance','financial':'finance','educational_institution':'education','estate_agent':'property','it':'technology','company':'business-services'}.get(t.get('office'),'business-services')
    if t.get('tourism') in ('hotel','motel','hostel','guest_house','apartment','chalet','caravan_site','camp_site','attraction','museum','gallery','information','theme_park','zoo','aquarium'): return 'tourism'
    if t.get('leisure') in ('fitness_centre','sports_centre','golf_course','water_park','marina','sports_hall'): return 'recreation'
    return PUBLIC_AMENITIES.get(t.get('amenity'))

def dist(a,b):
    x,y=map(math.radians,a); u,v=map(math.radians,b)
    return 6371*2*math.asin(min(1,math.sqrt(math.sin((x-u)/2)**2+math.cos(x)*math.cos(u)*math.sin((y-v)/2)**2)))
def location(o):
    if o.is_node() and o.location.valid(): return o.location.lat,o.location.lon
    if o.is_way():
        for n in o.nodes:
            if n.location.valid(): return n.location.lat,n.location.lon
    return None

def classify(t,point,anchors):
    # Approximate geographic cohort, never a registered business address.
    for key in ('addr:city','addr:town','addr:village','addr:suburb'):
        value=t.get(key,'')
        if value in HUBS and value in anchors and point and dist(point,anchors[value])<=HUBS[value]:
            return value,'explicit-locality-tag'
    if point:
        candidates=sorted((dist(point,p),name) for name,p in anchors.items())
        for d,name in candidates:
            if d<=HUBS[name]: return name,'near-town-centre'
    return 'Other Tasmania / unassigned','state-extract-only'

def main():
    p=argparse.ArgumentParser();p.add_argument('pbf',type=Path);p.add_argument('out',type=Path);a=p.parse_args()
    a.out.mkdir(parents=True,exist_ok=False)
    reader=osmium.io.Reader(str(a.pbf)); header=reader.header(); stamp=header.get('osmosis_replication_timestamp'); reader.close()
    if not stamp: raise ValueError('missing source replication timestamp')
    anchors={}
    for o in osmium.FileProcessor(str(a.pbf),osmium.osm.NODE).with_filter(osmium.filter.KeyFilter("place")):
        if o.tags.get('place') in ('city','town','village') and o.tags.get('name') in HUBS and o.location.valid():
            anchors[o.tags['name']]=location(o)
    if not {'Hobart','Launceston','Devonport','Ulverstone','St Helens'} <= anchors.keys(): raise ValueError('expected Tasmania town anchors missing')
    rows=[]; skipped=collections.Counter()
    for o in osmium.FileProcessor(str(a.pbf)).with_locations().with_filter(osmium.filter.KeyFilter("website","contact:website")):
        t=o.tags; s=sector(t)
        if not s: continue
        if any(t.get(k) in ('yes','private') for k in ('disused','abandoned','demolished','private')) or t.get('access')=='private': continue
        links={}
        for key in ('website','contact:website'):
            for val in (t.get(key,'') or '').split(';'):
                if h:=host(val.strip()): links.setdefault(h,key)
        if not links: continue
        region,basis=classify(t,location(o),anchors)
        for h,key in sorted(links.items()):
            rows.append({'host':h,'sector':s,'region':region,'region_basis':basis,'osm_type':o.type_str(),'osm_id':o.id,'website_tag':key})
    rows.sort(key=lambda r:(r['host'],r['osm_type'],r['osm_id']))
    records=''.join(json.dumps(r,separators=(',',':'))+'\n' for r in rows).encode()
    (a.out/'observations.ndjson').write_bytes(records)
    counts=collections.defaultdict(set); places=collections.defaultdict(set); sectors=collections.defaultdict(set)
    for r in rows:
        counts[r['region']].add(r['host']);places[r['region']].add((r['osm_type'],r['osm_id']));sectors[r['sector']].add(r['host'])
    allhosts={r['host'] for r in rows}
    meta={'source':SOURCE,'source_replication_timestamp':stamp,'source_sha256':hashlib.sha256(a.pbf.read_bytes()).hexdigest(),
          'attribution':'© OpenStreetMap contributors; Tasmania extract supplied by Geofabrik','license':'ODbL-1.0','license_url':LICENCE,
          'observations_sha256':hashlib.sha256(records).hexdigest(),'observations':len(rows),'distinct_hosts':len(allhosts),
          'distinct_au_hosts':sum(h.endswith('.au') for h in allhosts),'distinct_osm_objects':len({(r['osm_type'],r['osm_id']) for r in rows}),
          'regional_counts':{k:{'hosts':len(v),'mapped_objects':len(places[k]),'approximate_locality':k!='Other Tasmania / unassigned'} for k,v in sorted(counts.items())},
          'sector_host_counts':{k:len(v) for k,v in sorted(sectors.items())},'town_anchors_found':sorted(anchors),
          'limitations':['Listed website observations, not confirmed ownership, registration, active business, availability or lead.','Map objects may duplicate companies and hosts may be shared; counts overlap across regions and sectors.','Town proximity is approximate, not a statutory boundary or address.','No names, contact details, precise coordinates or URL paths extracted.','Separate ODbL dataset; do not silently merge into proprietary snapshots.']}
    (a.out/'manifest.json').write_text(json.dumps(meta,indent=2,sort_keys=True)+'\n')
    print(json.dumps(meta,indent=2))
if __name__=='__main__': main()
