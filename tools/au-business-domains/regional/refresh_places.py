#!/usr/bin/env python3
"""Stage a separate Tasmania place package; never promote or crawl websites."""
import argparse, json, os, shutil, subprocess, sys, tempfile
from pathlib import Path
from refresh_overture import ROOT, VERSION, get, discover

EXPLORER=Path(__file__).resolve().parent.parent/'leaderboard'/'explorer'
sys.path.insert(0,str(EXPLORER))
from package_places import pack, validate_pack, dump

def release_key(value):
    date, revision=value.rsplit('.',1)
    return date,int(revision)

def latest_release():
    catalog=get(ROOT+'catalog.json')
    versions=[x['href'].removeprefix(ROOT).split('/')[0] for x in catalog['links']
        if x['rel']=='child' and x['href'].startswith(ROOT)]
    versions=[v for v in versions if VERSION.fullmatch(v)]
    if not versions:raise ValueError('no approved source release')
    return max(versions,key=release_key)

def collect(release,raw):
    items=discover(release)
    with tempfile.TemporaryDirectory() as t:
        selection=Path(t)/'items.json';selection.write_bytes(dump(items))
        subprocess.run([sys.executable,str(Path(__file__).with_name('collect_places.py')),
                        '--items',str(selection),'--out',str(raw)],check=True,timeout=300)

def refresh(baseline,previous,out,release,collector=collect):
    if out.exists():raise FileExistsError('candidate already exists')
    prior=json.loads(baseline.read_text())
    if previous:
        validate_pack(previous)
        prior=json.loads((previous/'manifest.json').read_text())
    if not VERSION.fullmatch(release) or not VERSION.fullmatch(prior['release']) or release_key(release)<release_key(prior['release']):
        raise ValueError('release regression')
    if not 0<prior['total']<=100000:raise ValueError('prior count')
    if previous and release==prior['release']:
        # Carry the complete validated candidate forward, not just a watermark.
        # This stages nothing new and never changes the served release.
        out.parent.mkdir(parents=True,exist_ok=True)
        stage=Path(tempfile.mkdtemp(prefix='.place-refresh-',dir=out.parent))
        try:
            shutil.copyfile(previous/'manifest.json',stage/'manifest.json')
            for s in prior['shards']:shutil.copyfile(previous/s['file'],stage/s['file'])
            verified=validate_pack(stage)
            (stage/'validation-receipt.json').write_bytes(dump(verified))
            if out.exists():raise FileExistsError('candidate already exists')
            os.rename(stage,out)
        finally:
            if stage.exists():shutil.rmtree(stage)
        status='unchanged_candidate'
    else:
        with tempfile.TemporaryDirectory() as t:
            raw=Path(t)/'raw';collector(release,raw)
            observed=json.loads((raw/'manifest.json').read_text())
            if observed['release']!=release or not .8*prior['total']<=observed['places']<=1.5*prior['total']:
                raise ValueError('place coverage gate')
            verified=pack(raw,out)
        status='new_candidate'
    # This is a candidate receipt, not a public promotion receipt.
    receipt={'schema':'webfold.place-refresh.v1','state':status,'source_release':release,
             'version':verified['version'],'manifest_sha256':verified['manifest_sha256'],
             'total':verified['total'],'publish':False}
    (out/'refresh-receipt.json').write_bytes(dump(receipt))
    return receipt

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--baseline',required=True,type=Path)
    p.add_argument('--previous',type=Path);p.add_argument('--out',required=True,type=Path);a=p.parse_args()
    print(json.dumps(refresh(a.baseline,a.previous,a.out,latest_release()),sort_keys=True))
