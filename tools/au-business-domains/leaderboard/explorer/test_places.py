#!/usr/bin/env python3
"""Local fixture pack tests. No network, no real businesses."""
import argparse, collections, gzip, hashlib, json, tempfile, unittest
from pathlib import Path
from package_places import pack, validate_pack, source_key, dump, PRESENCE

def row(id,name,host=''):
    return {'id':id,'name':name,'locality':'Hobart','sector':'Technology','hosts':[host] if host else [],'presence':'website_listed' if host else 'website_not_listed','sources':[{'dataset':'fixture','license':'CC0-1.0'}]}

A=[row('fixture-removed','Alpha'),row('fixture-betty','Betty','betty.example.com'),row('fixture-dup-one','Same Name'),row('fixture-dup-two','Same Name')]
B=[row('fixture-new','Aardvark'),row('fixture-dup-two','Same Name'),row('fixture-betty','Betty updated','betty.example.com'),row('fixture-dup-one','Same Name')]

def source(root,release,rows):
    root.mkdir()
    raw=b''.join(dump(r)+b'\n' for r in rows)
    (root/'places.ndjson').write_bytes(raw)
    m={'release':release,'source':'Synthetic place source','source_url':'https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com/release/'+release+'/fixture.zstd.parquet','license_url':'https://docs.overturemaps.org/attribution/','places':len(rows),'presence':dict(collections.Counter(r['presence'] for r in rows)),'sector_counts':dict(collections.Counter(r['sector'] for r in rows)),'sha256':hashlib.sha256(raw).hexdigest(),'limitations':['Synthetic only']}
    (root/'manifest.json').write_bytes(dump(m))
    return m

def fixtures(root):
    root.mkdir(parents=True,exist_ok=False)
    ma=source(root/'raw-a','2026-12-16.0',A)
    source(root/'raw-b','2026-12-30.0',B)
    source(root/'raw-broken','2026-12-17.0',A)
    a=pack(root/'raw-a',root/'pack-a');b=pack(root/'raw-b',root/'pack-b');broken=pack(root/'raw-broken',root/'pack-broken')
    # Reconstruct only the legacy positional format on synthetic rows.
    legacy=root/'legacy';legacy.mkdir()
    v=ma['release']+'-'+ma['sha256'][:12]
    old=json.loads((root/'pack-a'/'manifest.json').read_text())
    old.pop('format');old.pop('identity');old.pop('source_sha256');old.pop('pack_sha256');old['version']=v
    rows=[r[:-1] for shard in old['shards'] for r in json.loads(gzip.decompress((root/'pack-a'/shard['file']).read_bytes()))]
    zipped=gzip.compress(dump(rows),mtime=0)
    (legacy/'places-000.json').write_bytes(zipped)
    old['shards']=[{'file':'places-000.json','count':len(rows),'bytes':len(zipped),'sha256':hashlib.sha256(zipped).hexdigest()}]
    (legacy/'manifest.json').write_bytes(dump(old))
    (root/'fixtures.json').write_bytes(dump({'a':a['version'],'b':b['version'],'broken':broken['version'],'legacy':v,'betty':source_key('fixture-betty'),'removed':source_key('fixture-removed'),'dupOne':source_key('fixture-dup-one'),'dupTwo':source_key('fixture-dup-two')}))

class PackTests(unittest.TestCase):
    def test_stable_identity_and_validation(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)/'fixtures';fixtures(root)
            def rows(name):
                p=root/name;m=json.loads((p/'manifest.json').read_bytes())
                return [r for s in m['shards'] for r in json.loads(gzip.decompress((p/s['file']).read_bytes()))]
            a,b=rows('pack-a'),rows('pack-b')
            self.assertEqual(a[1][6],b[2][6]);self.assertNotEqual(a[1][0],b[2][0])
            self.assertNotIn(a[0][6],{r[6] for r in b});self.assertNotEqual(a[2][6],a[3][6])
            self.assertEqual(validate_pack(root/'pack-b')['state'],'validated_local_not_promoted')
            with self.assertRaises(FileExistsError):pack(root/'raw-a',root/'pack-a')
    def test_version_addresses_pack_bytes_not_only_raw_source(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);source(root/'raw','2026-12-16.0',A)
            one=pack(root/'raw',root/'one')
            m=json.loads((root/'raw'/'manifest.json').read_bytes());m['source']='Synthetic corrected attribution label'
            (root/'raw'/'manifest.json').write_bytes(dump(m))
            two=pack(root/'raw',root/'two')
            self.assertNotEqual(one['version'],two['version'])
            modified=json.loads((root/'two'/'manifest.json').read_bytes());modified['source']='tampered attribution label'
            (root/'two'/'manifest.json').write_bytes(dump(modified))
            with self.assertRaises(ValueError):validate_pack(root/'two')

    def test_corrupt_source_and_duplicate(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d)
            source(root/'duplicate','2026-12-16.0',[A[0],A[0]])
            with self.assertRaises(ValueError):pack(root/'duplicate',root/'out')
            source(root/'raw','2026-12-16.0',A)
            (root/'raw'/'places.ndjson').write_bytes(b'corrupt')
            with self.assertRaises(ValueError):pack(root/'raw',root/'out')
            self.assertFalse((root/'out').exists())
    def test_license_and_corrupt_pack(self):
        with tempfile.TemporaryDirectory() as d:
            root=Path(d);bad={**A[0],'sources':[{'dataset':'fixture','license':'unknown'}]}
            source(root/'bad','2026-12-16.0',[bad])
            with self.assertRaises(ValueError):pack(root/'bad',root/'out')
            source(root/'raw','2026-12-16.0',A);pack(root/'raw',root/'pack')
            shard=root/'pack'/'places-000.json';z=bytearray(shard.read_bytes());z[-1]^=1;shard.write_bytes(z)
            with self.assertRaises(ValueError):validate_pack(root/'pack')

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--fixtures',type=Path);a=p.parse_args()
    if a.fixtures:fixtures(a.fixtures)
    else:unittest.main(argv=[__file__])
