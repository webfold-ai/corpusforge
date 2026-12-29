#!/usr/bin/env python3
"""Read-only staging/promotion verification; never uploads or moves a pointer."""
import argparse, datetime, hashlib, json, re, urllib.parse, urllib.request
from pathlib import Path
from package_places import validate_pack, dump

PUBLIC='https://webfold.ai/leaderboard/data/manifest.json'
VERSION=re.compile(r'\d{4}-\d{2}-\d{2}\.\d+-[a-f0-9]{12}(?:-p2)?$')
def now():return datetime.datetime.now(datetime.timezone.utc).isoformat()

def verify_staged(candidate,readback):
    wanted=validate_pack(candidate);observed=validate_pack(readback)
    if wanted!=observed:raise ValueError('staged package identity mismatch')
    m=json.loads((candidate/'manifest.json').read_bytes())
    for name in ['manifest.json',*(s['file'] for s in m['shards'])]:
        if (candidate/name).read_bytes()!=(readback/name).read_bytes():raise ValueError('staged object byte mismatch')
    return {'schema':'webfold.place-stage-readback.v1','state':'verified_readback_not_promoted','version':wanted['version'],
            'manifest_sha256':wanted['manifest_sha256'],'prefix':'explorer/tasmania/'+wanted['version']+'/',
            'total':wanted['total'],'checked_at':now()}

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self,*args,**kwargs):return None

def fetch_manifest(version=None):
    url=PUBLIC if version is None else PUBLIC+'?'+urllib.parse.urlencode({'v':version})
    opener=urllib.request.build_opener(NoRedirect)
    with opener.open(urllib.request.Request(url,headers={'Cache-Control':'no-cache','Accept':'application/json'}),timeout=15) as r:
        if r.status!=200 or r.geturl()!=url:raise ValueError('public manifest unavailable')
        b=r.read(50001)
        if len(b)>50000:raise ValueError('public manifest too large')
        return b

def verify_promotion(candidate,readback,previous_manifest,fetch=fetch_manifest):
    staged=verify_staged(candidate,readback)
    old=previous_manifest.read_bytes()
    if len(old)>50000:raise ValueError('previous manifest bound')
    prior=json.loads(old)['version']
    if not isinstance(prior,str) or not VERSION.fullmatch(prior) or prior==staged['version']:
        raise ValueError('invalid previous release')
    current=fetch()
    archived=fetch(prior)
    if current!=(candidate/'manifest.json').read_bytes():raise ValueError('public current manifest mismatch')
    if archived!=old:raise ValueError('public prior manifest unavailable or changed')
    # This receipt attests exact readbacks only; browser route and rollback
    # checks remain required by the operator before claiming a full launch.
    return {'schema':'webfold.place-promotion-readback.v1','state':'verified_public_manifests',
            'version':staged['version'],'manifest_sha256':staged['manifest_sha256'],
            'previous_version':prior,'previous_manifest_sha256':hashlib.sha256(old).hexdigest(),
            'staged':staged,'checked_at':now()}

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('candidate',type=Path);p.add_argument('readback',type=Path)
    p.add_argument('--previous-manifest',type=Path);a=p.parse_args()
    result=verify_promotion(a.candidate,a.readback,a.previous_manifest) if a.previous_manifest else verify_staged(a.candidate,a.readback)
    print(json.dumps(result,sort_keys=True))
