#!/usr/bin/env python3
"""Read verified local R2-format observations by exact hostname, or aggregate facet."""
import argparse,bisect,gzip,hashlib,json
from pathlib import Path
def query(root,host):
    m=json.loads((root/'manifest.json').read_text());objs=m['storage']['objects']
    starts=[x['first_host'] for x in objs]
    i=bisect.bisect_right(starts,host)-1
    if i<0 or host>objs[i]['last_host']:return []
    x=objs[i];z=(root/x['key']).read_bytes()
    if len(z)!=x['bytes'] or hashlib.sha256(z).hexdigest()!=x['gzip_sha256']:raise ValueError('corrupt compressed shard')
    b=gzip.decompress(z)
    if hashlib.sha256(b).hexdigest()!=x['raw_sha256']:raise ValueError('corrupt raw shard')
    return [r for l in b.splitlines() if (r:=json.loads(l))['host']==host]
def main():
    p=argparse.ArgumentParser();p.add_argument('root',type=Path);g=p.add_mutually_exclusive_group(required=True);g.add_argument('--host');g.add_argument('--localities',action='store_true');g.add_argument('--categories',action='store_true');a=p.parse_args()
    if a.host:
        data=query(a.root,a.host.lower().rstrip('.'))
    else:
        m=json.loads((a.root/'manifest.json').read_text());data=m['locality_host_counts' if a.localities else 'category_host_counts']
    print(json.dumps(data,indent=2,ensure_ascii=False))
if __name__=='__main__':main()
