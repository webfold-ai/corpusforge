#!/usr/bin/env python3
"""Merge observed public website URLs only. Never use email, DNS, names or guessed URLs.
Raw export files remain private scratch; publish host facts and source digests only.
"""
import argparse,csv,gzip,hashlib,json,re,subprocess
from collections import Counter
from pathlib import Path
from urllib.parse import urlsplit
from lxml import html
P=Path(__file__).resolve().parent
SOURCES={
 'nsw-alt': ('NSW Department of Education, Master dataset: NSW government school locations and student enrolment numbers; CC BY 4.0, transformed by National Digital/publicdata.au','https://publicdata.au/d/nsw-public-schools/v/2026-10-02/','https://publicdata.au/d/nsw-public-schools/v/2026-10-02/data.csv.gz','2026-10-02','NSW','education','csv.gz','website'),
 'qld-csv': ('Queensland Department of Education, State and non-state school details; CC BY 4.0','https://www.data.qld.gov.au/dataset/state-and-non-state-school-details/resource/5b39065c-df32-415c-994c-5ff12f8de997','https://www.data.qld.gov.au/dataset/0d7eee4a-2990-4195-9d3b-89f4af818e32/resource/5b39065c-df32-415c-994c-5ff12f8de997/download/centredetails_may_2020.csv','2020-05 (metadata updated 2022-09-12; historical)','QLD','education','csv','Internet Site'),
 'tas-gov': ('Tasmanian Government organisations','https://www.tas.gov.au/government-organisations','https://www.tas.gov.au/government-organisations','2026-12-29','TAS','government','html','//main//a[@href]'),
 'tas-councils': ('Tasmanian Department of Justice, council directory','https://www.justice.tas.gov.au/local-government/tasmanian-council-directory','https://www.justice.tas.gov.au/local-government/tasmanian-council-directory','2026-09-15','TAS','local-government','html','//main//a[@href]'),
 'tas-decyp': ('DECYP, Our websites','https://www.decyp.tas.gov.au/about-us/department-sites/','https://www.decyp.tas.gov.au/about-us/department-sites/','2026-12-29','TAS','education','html','//main//a[@href]'),
 'tas-nre': ('NRE Tasmania, Other NRE Tas and Portfolio Websites','https://nre.tas.gov.au/other-agency-sites','https://nre.tas.gov.au/other-agency-sites','2026-06-03','TAS','government','html','//main//a[@href]'),
 'tas-independent': ('Independent Schools Tasmania, Member Schools','https://independentschools.tas.edu.au/member-schools/','https://independentschools.tas.edu.au/member-schools/','2026-12-29','TAS','education','html','//a[@href][contains(normalize-space(.),"View Website")]'),
 'act-schools': ('ACT Government, List of ACT public schools','https://www.act.gov.au/education-and-training/find-a-school-and-enrol/list-of-act-public-schools','https://www.act.gov.au/education-and-training/find-a-school-and-enrol/list-of-act-public-schools','2026-12-29','ACT','education','html','//main//h2//a[@href] | //main//h3//a[@href] | //main//h4//a[@href]'),
 'universities': ('Austrade, Study Australia, List of Australian universities','https://www.studyaustralia.gov.au/en/plan-your-studies/list-of-australian-universities','https://www.studyaustralia.gov.au/en/plan-your-studies/list-of-australian-universities','2026-12-29','AU','education','html','//a[@href][contains(normalize-space(.),"website")]'),
 'nsw-councils': ('NSW Office of Local Government, Local government directory','https://www.olg.nsw.gov.au/public/local-government-directory','https://www.olg.nsw.gov.au/public/local-government-directory','2026-12-29','NSW','local-government','html','//main//table//a[@href]'),
 'walga-pdf': ('WALGA, Western Australian Local Government Directory 2026; website column in introductory list','https://walga.asn.au/your-local-government/local-government-directory','https://walga.asn.au/awcontent/Web/Documents/Advocacy/The-Western-Australian-Local-Government-Directory.pdf','2026','WA','local-government','pdf','pages 1–7'),
 'qld-gov': ('Queensland Government, Ministers and departments','https://www.qld.gov.au/government/premier-ministers-departments/ministers-departments','https://www.qld.gov.au/government/premier-ministers-departments/ministers-departments','2026-12-29','QLD','government','html','//main//a[@href]'),
}
SOURCES["tas-justice-excerpt"]=("Tasmanian Department of Justice Annual Report 2025-26, section 17, pages 122-123; URL-column transcription via web retrieval","https://www.justice.tas.gov.au/__data/assets/pdf_file/0012/949494/Department-of-Justice-Annual-Report-2025-26-web.pdf#page=122","https://www.justice.tas.gov.au/__data/assets/pdf_file/0012/949494/Department-of-Justice-Annual-Report-2025-26-web.pdf#page=122","2026-06-30","TAS","government","excerpt","URL column; digest covers URL transcription not PDF bytes")
SOURCES["tas-dpac-excerpt"]=("Tasmanian DPAC Annual Report 2025-26, Appendix C, page 164; URL-column transcription via web retrieval","https://www.dpac.tas.gov.au/__data/assets/pdf_file/0019/541810/DPAC-AR-2025-26.pdf#page=164","https://www.dpac.tas.gov.au/__data/assets/pdf_file/0019/541810/DPAC-AR-2025-26.pdf#page=164","2026-06-30","TAS","government","excerpt","URL column; digest covers URL transcription not PDF bytes")
for n in range(2,6):
 url=f'https://independentschools.tas.edu.au/member-schools/?jsf=jet-engine&pagenum={n}'
 SOURCES[f'tas-independent-{n}']=(*SOURCES['tas-independent'][:1],url,url,*SOURCES['tas-independent'][3:])
DNS=re.compile(r'(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+au\Z')
def hostname(value):
 v=str(value or '').strip()
 if '@' in v or v.startswith(('mailto:','javascript:','#','/')): return None
 if '://' not in v: v='https://'+v
 try:
  u=urlsplit(v)
  if u.scheme not in ('http','https') or u.username or u.password: return None
  h=(u.hostname or '').rstrip('.').encode('idna').decode().lower()
  if not DNS.fullmatch(h) or h in ('gov.au','edu.au','com.au','net.au','org.au','asn.au','id.au'):return None
  if re.search(r'(^|\.)(?:intranet|webmail|mail|vpn|smtp|imap|sso|login|auth|staff|test|dev|staging)(\.|-)',h):return None
  return h
 except (ValueError,UnicodeError):return None

def extract(path,kind,selector,key):
 if kind=='excerpt': return path.read_text().splitlines()
 if kind.startswith('csv'):
  op=gzip.open if kind.endswith('.gz') else open
  with op(path,'rt',encoding='utf-8-sig',errors='strict',newline='') as f:
   r=csv.DictReader(f); assert selector in r.fieldnames, (key,r.fieldnames)
   return [x[selector] for x in r if key!='qld-csv' or x['Centre Status'].strip()=='Open']
 if kind=='pdf':
  out=subprocess.check_output(['pdftotext','-f','1','-l','7','-layout',str(path),'-'],text=True)
  return re.findall(r'https?://[^\s]+',out)
 tree=html.parse(str(path))
 values=[]
 for a in tree.xpath(selector):
  t=' '.join(a.text_content().split()); h=a.get('href','')
  if not h.startswith(('http://','https://')) or re.search(r'\b(intranet|staff login|webmail|staff resources)\b',t,re.I):continue
  if key=='nsw-councils' and not t.startswith(('https://','http://','www.')):continue
  if key=='universities' and not re.search(r"university|universities",t,re.I):continue
  values.append(h)
 return values

def main():
 ap=argparse.ArgumentParser();ap.add_argument('--raw',type=Path,default=P/'raw');ap.add_argument('--base',type=Path,required=True);ap.add_argument('--out',type=Path,required=True);a=ap.parse_args()
 a.out.mkdir(parents=True,exist_ok=True)
 rows={v['host']:v for l in a.base.read_text().splitlines() if l.strip() for v in [json.loads(l)]}
 original=len(rows);meta={'as_of':'2026-12-29','base_corpus':{'source':'webfold-ai/au-corpus-inventory@9249154199854cb66c9a492128afb410dd66e7c1:docs/corpus-inventory/urls.txt','sha256':hashlib.sha256(a.base.read_bytes()).hexdigest(),'hosts':original},'sources':{},'limitations':['Listed website observations only, not live reachability, current registrations, completeness, or audit receipts.','Exact hostnames; www and non-www aliases not merged.','Source geography and sector are independent of DNS namespace.','No names, emails, phone numbers, addresses, ABNs, or private report contents are emitted.']}
 for key,(name,landing,url,date,region,sector,kind,selector) in SOURCES.items():
  path=a.raw/key
  if not path.exists():continue
  raw=extract(path,kind,selector,key)
  hosts=sorted({h for v in raw if (h:=hostname(v))})
  if not hosts:continue
  t='\n'.join(hosts)+'\n';(a.out/f'{key}.txt').write_text(t)
  for h in hosts:rows.setdefault(h,{'host':h,'audit':None})
  meta['sources'][key]={'attribution':name,'landing_url':landing,'data_url':url,'source_date':date,'observed_on':'2026-12-29','region':region,'sector':sector,'source_sha256':hashlib.sha256(path.read_bytes()).hexdigest(),'source_digest_basis':'URL-column transcription' if kind=='excerpt' else 'downloaded bytes','host_list_sha256':hashlib.sha256(t.encode()).hexdigest(),'observed_hosts':len(hosts),'source_urls_considered':len(raw)}
 meta['total_hosts']=len(rows);meta['new_hosts']=len(rows)-original
 meta['namespace_counts']={s:sum(h==s or h.endswith('.'+s) for h in rows) for s in ['gov.au','edu.au','tas.gov.au','tas.edu.au','nsw.gov.au','nsw.edu.au','qld.gov.au','qld.edu.au','act.gov.au','act.edu.au','wa.gov.au','wa.edu.au','vic.gov.au','vic.edu.au','sa.gov.au','sa.edu.au','nt.gov.au','nt.edu.au','tas.au']}
 (a.out/'sources.json').write_text(json.dumps(meta,indent=2,sort_keys=True)+'\n')
 (a.out/'seed.ndjson').write_text(''.join(json.dumps(rows[h],separators=(',',':'))+'\n' for h in sorted(rows)))
 print(json.dumps({'sources':{k:v['observed_hosts'] for k,v in meta['sources'].items()},'new_hosts':meta['new_hosts'],'total_hosts':meta['total_hosts'],'namespace_counts':meta['namespace_counts']},indent=2))
if __name__=='__main__':main()
