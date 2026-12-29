#!/usr/bin/env python3
"""Rebuild the published host inventory from immutable, attributed host observations."""
import argparse, hashlib, json
from pathlib import Path
def main():
 p=argparse.ArgumentParser();p.add_argument('--base',type=Path,required=True);p.add_argument('--observations',type=Path,required=True);p.add_argument('--out',type=Path,required=True);a=p.parse_args()
 m=json.loads((a.observations/'sources.json').read_bytes())
 assert hashlib.sha256(a.base.read_bytes()).hexdigest()==m['base_corpus']['sha256']
 base=[json.loads(x) for x in a.base.read_text().splitlines() if x.strip()]
 rows={r['host']:r for r in base};assert len(rows)==len(base)==m['base_corpus']['hosts']
 for k,v in m['sources'].items():
  assert k.replace('-','').isalnum()
  data=(a.observations/(k+'.txt')).read_bytes()
  assert hashlib.sha256(data).hexdigest()==v['host_list_sha256']
  hs=data.decode().splitlines();assert hs==sorted(set(hs)) and len(hs)==v['observed_hosts']
  for h in hs:rows.setdefault(h,{'host':h,'audit':None})
 assert len(rows)==m['total_hosts']
 for ns,n in m['namespace_counts'].items():assert sum(h==ns or h.endswith('.'+ns) for h in rows)==n
 a.out.write_text(''.join(json.dumps(rows[h],separators=(',',':'))+'\n' for h in sorted(rows)))
if __name__=='__main__':main()
