const $=id=>document.getElementById(id), base='/leaderboard', fmt=n=>Number(n).toLocaleString('en-AU');
const el=(tag,props={},...children)=>{const e=document.createElement(tag);for(const[k,v]of Object.entries(props)){if(k==='class')e.className=v;else if(k.startsWith('on'))e.addEventListener(k.slice(2),v);else if(k==='checked')e.checked=v;else if(v!==null&&v!==undefined)e.setAttribute(k,String(v));}e.append(...children.flat().filter(x=>x!==null&&x!==undefined).map(x=>x instanceof Node?x:document.createTextNode(String(x))));return e};
const present=['Website listed','Platform listed','No website listed'];
const descriptions=['Website hostname appears in the licensed directory. It has not been independently verified as the organisation’s current website.','A shared platform or social listing is present in the source; an independent website was not established.','The source does not list a website. This does not establish that the organisation has no website.'];
const dims=[
 ['Discoverability','SEO, metadata, sitemap and indexing signals.','Verify page titles, canonical URLs, robots directives, sitemap and structured data.'],
 ['Human accessibility','Keyboard, semantics, contrast and rendered WCAG checks.','Run rendered accessibility checks and manual keyboard and screen-reader testing. Automated checks alone do not certify WCAG conformance.'],
 ['AI retrievability','Readability, content structure, provenance and machine-readable representations.','Check clean content extraction, heading structure, linked evidence, machine-readable metadata and Markdown availability.'],
 ['Performance','Rendered Lighthouse and field-performance evidence.','Collect rendered Lighthouse performance results under a fixed device/network profile; distinguish lab from field data.'],
 ['Agent integration','Machine-readable tools, API schemas, authentication and MCP discovery where applicable.','Check documented public API and MCP capabilities only where relevant; do not assume every local business needs an API.'],
 ['Task success','Can humans and AI find the information they came for?','Use defined, consented scenarios with expected evidence and record the observed outcomes.']
];
let m,activeVersion,records=[],recordsByKey=new Map(),page=1,selected=new Set(),kind='directory',ready=false,rankData=null,view='browse',generation=0;
const stableKey=k=>typeof k==='string'&&/^ovp_[A-Za-z0-9_-]{43}$/.test(k);
const archive=()=>Boolean(activeVersion&&m&&m.version!==activeVersion);
function placeURL(r,pinned=false){return base+'?place='+encodeURIComponent(r[6])+((!stableKey(r[6])||pinned||archive())?'&v='+encodeURIComponent(m.version):'')}
function compareURL(rows,pinned=false){return base+'?compare='+rows.map(r=>encodeURIComponent(r[6])).join(',')+((rows.some(r=>!stableKey(r[6]))||pinned||archive())?'&v='+encodeURIComponent(m.version):'')}
function directoryNotice(){return el('p',{class:'fine'},(archive()?'Archived directory snapshot: ':'Directory snapshot: ')+m.release+'. Place identity is a source record, not a company or ABN.');}
const pagesize=24;
const validHost=h=>typeof h==='string'&&h.length<=253&&/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$/i.test(h)&&!/(?:\.internal|\.local|\.test|\.example|\.invalid|\.localhost|\.onion|\.arpa)$/i.test(h);
function switchView(v,scroll=true){view=v;for(const x of ['browse','report','compare','method'])$(x).hidden=x!==v;if(scroll)window.scrollTo({top:0,behavior:'instant'});}
function historyURL(url){history.pushState({},'',url)}
function setTab(t){kind=t;$('directory-panel').hidden=t!=='directory';$('rank-panel').hidden=t!=='ranked';$('tab-directory').setAttribute('aria-pressed',String(t==='directory'));$('tab-ranked').setAttribute('aria-pressed',String(t==='ranked'));if(t==='ranked')showRanks();}
function updateControls(){if(!m)return;
 $('total').textContent=fmt(m.total);$('release').textContent=(archive()?'Archived · ':'')+m.release.split('.')[0];
 for(const[k,id]of [['website_listed','site'],['platform_listed','platform'],['website_not_listed','none']]){$('cnt-'+id).textContent=fmt(m.presence[k]||0);$('bar-'+id).style.width=(100*(m.presence[k]||0)/m.total)+'%'}
 for(const [i,t] of m.towns.entries())$('town').append(el('option',{value:i},t+' ('+fmt(m.town_counts[t]||0)+')'));
 for(const [i,t] of m.sectors.entries())$('sector').append(el('option',{value:i},t+' ('+fmt(m.sector_counts[t]||0)+')'));
 $('regions').replaceChildren(...['Hobart','Launceston','Devonport','Burnie','Ulverstone','St Helens'].map(t=>el('button',{'aria-pressed':'false',onclick:()=>{let i=m.towns.indexOf(t);if(i<0)return;$('town').value=String(i);page=1;setTab('directory');render();$('bench-title').scrollIntoView({block:'start'});}},el('b',{},t),el('span',{},fmt(m.town_counts[t]||0)+' records'))));
 $('method-content').replaceChildren(...dims.map(([a,b,c])=>el('article',{class:'dimension'},el('h3',{},a),el('p',{},b),el('p',{},c))));
}
function filtered(){const q=$('query').value.trim().toLocaleLowerCase(),town=$('town').value,sector=$('sector').value,p=$('presence').value;const a=records.filter(r=>(town===''||r[1]===+town)&&(sector===''||r[2]===+sector)&&(p===''||r[4]===+p)&&(!q||[r[0],m.towns[r[1]],...r[3]].some(v=>v.toLocaleLowerCase().includes(q))));if($('sort').value==='name-desc')a.reverse();else if($('sort').value==='presence')a.sort((a,b)=>a[4]-b[4]||a[0].localeCompare(b[0]));return a;}
function selectRow(i,checked){if(checked){if(selected.size>=2){render();return;}selected.add(i)}else selected.delete(i);renderCompareBar();}
function renderCompareBar(){ $('compare-bar').hidden=!selected.size;$('compare-status').textContent=selected.size+' of 2 selected';$('compare-open').disabled=selected.size!==2;}
function render(){if(!ready)return;const a=filtered();const last=Math.max(1,Math.ceil(a.length/pagesize));page=Math.max(1,Math.min(page,last));const i=(page-1)*pagesize;
 $('result-count').textContent=fmt(a.length)+' matching records';$('page-caption').textContent=a.length?fmt(i+1)+'–'+fmt(Math.min(i+pagesize,a.length))+' of '+fmt(a.length):'No matches';$('prev').disabled=page===1;$('next').disabled=page===last;
 for(const b of $('regions').children)b.setAttribute('aria-pressed',String(m.towns[+$('town').value]===b.firstChild.textContent&&$('town').value!==''));
 $('rows').replaceChildren(...a.slice(i,i+pagesize).map(r=>{const id=r[6],h=r[3][0],name=r[0];return el('tr',{},
 el('td',{},el('div',{class:'org'},el('span',{class:'org-icon','aria-hidden':'true'},name.replace(/[^\p{L}\p{N}]/gu,'').slice(0,2).toUpperCase()||'WF'),el('div',{},el('a',{href:placeURL(r),onclick:e=>{e.preventDefault();openReport(r,true);}},name),el('span',{class:'sub'},h||'No independent hostname listed')))),
 el('td',{},m.sectors[r[2]],el('span',{class:'sub'},m.towns[r[1]])),
 el('td',{},el('span',{class:'pill'+(r[4]===0?' dark':'')},present[r[4]])),
 el('td',{},el('span',{class:'sub'},'Not ranked')),
 el('td',{},el('input',{class:'check',type:'checkbox','aria-label':'Compare '+name,checked:selected.has(id),onchange:e=>selectRow(id,e.target.checked)})));}));
 if(!a.length)$('rows').append(el('tr',{},el('td',{colspan:'5'},'No matching organisations. Try a different search or local filter.')));
 renderCompareBar();
}
function showRanks(){const dest=$('rank-content');if(!rankData){dest.replaceChildren(el('h3',{},'Rankings unavailable'),el('p',{},'The native audit snapshot could not be read. No scores have been generated.'));return}
 if(!rankData.items?.length){dest.replaceChildren(el('h3',{},'Comparable scores are being built'),el('p',{},'There are '+fmt(rankData.discovered)+' observed hosts in the native inventory. No comparable receipt-backed scores have been published in its current snapshot. Explore the directory to see source observations.'),el('button',{class:'primary',onclick:()=>setTab('directory')},'Explore directory'));return;}
 const table=el('table',{},el('thead',{},el('tr',{},...['Rank','Website','Score / 100'].map(x=>el('th',{scope:'col'},x)))),el('tbody',{},...rankData.items.map(r=>el('tr',{},el('td',{},r.rank),el('td',{},el('a',{href:base+'?host='+encodeURIComponent(r.host),onclick:e=>{e.preventDefault();openReport(null,true,r.host)}},r.host)),el('td',{},r.score_bps/100)))));
 dest.className='table-wrap';dest.replaceChildren(table,el('p',{class:'fine'},'Native Australian snapshot; a distinct Tasmania leaderboard will require region-attributed comparable receipts.'));
}
async function readJSON(url){let r=await fetch(url,{credentials:'omit'});if(!r.ok)throw Error('Unavailable');return r.json();}
function reportDimensions(){return el('div',{class:'dim-grid'},...dims.map(([a,b,c])=>el('article',{class:'dimension'},el('h3',{},a,el('span',{class:'pill'},'Not measured')),el('p',{},b),el('details',{},el('summary',{},'What an assessment checks'),el('p',{},c)))));}
function evidenceCard(r){return el('div',{class:'report-card'},el('div',{class:'eyebrow'},'WEBSITE PRESENCE'),el('h3',{},r?present[r[4]]:'Direct domain lookup'),el('p',{},r?descriptions[r[4]]:'No regional place attribution is asserted for this hostname.'),r?el('p',{class:'fine'},'ABN: not resolved in this release.'):null,r&&r[3].length?el('div',{},...r[3].filter(validHost).map(h=>el('p',{},el('a',{href:'https://'+h+'/',target:'_blank',rel:'noopener noreferrer'},h+' ↗')))):null);}
function copyText(s,label){return navigator.clipboard.writeText(s).then(()=>label.textContent='Copied').catch(()=>label.textContent='Copy unavailable');}
function auditTools(host){const box=el('div',{class:'report-card'},el('div',{class:'eyebrow'},'NEXT STEP'),el('h3',{},'Turn the evidence into a plan'),el('p',{},'Open the Webfold assessment tools to inspect permitted websites, or use the checklist for a site you own.'),el('a',{class:'primary',href:'https://webfold.ai/'},'Open website audit tools ↗'));
 const notice=el('span',{class:'fine',role:'status'});box.append(el('div',{class:'report-actions'},el('button',{onclick:()=>copyText('Assess '+(host||'an independently verified website')+' using Webfold. Only proceed with authorised public resources. Collect comparable receipts for:\n'+dims.map(([a,b,c])=>'- '+a+': '+c).join('\n')+'\nDo not claim scores for unmeasured checks. Produce an evidence-linked report, remediation plan and regression tests. Do not deploy changes.',notice)},'Copy assessment checklist'),notice));return box;}
async function openReport(r,push,explicitHost,pinned=false){const ticket=++generation;const host=explicitHost||r?.[3]?.[0];const snapshotOnly=Boolean(r&&(archive()||(pinned&&stableKey(r[6]))));switchView('report');if(push)historyURL(r?placeURL(r,pinned):base+'?host='+encodeURIComponent(host));if(!snapshotOnly&&['webfold.ai','tasmanian.cloud'].includes(host)){location.replace('/leaderboard/checks/'+host);return}const title=r?r[0]:(host||'Website');
 const score=el('div',{class:'score'},'—'),auditNote=el('p',{},snapshotOnly?'This is a preserved directory observation. No historical audit receipt is attached.':host?'Checking the native audit snapshot…':'No independent hostname is listed. A website audit cannot be linked yet.');
 const rankCard=el('div',{class:'report-card'},el('div',{class:'eyebrow'},'WEB READINESS'),score,el('h3',{},'Evidence-backed assessment'),auditNote,host&&validHost(host)?el('a',{href:base+'/api/domain?host='+encodeURIComponent(host)},'View native receipt status (JSON) ↗'):null);
 const note=el('span',{class:'fine',role:'status'});
 const share=el('button',{onclick:()=>copyText(r?new URL(placeURL(r,pinned),location.origin).href:location.href,note)},'Copy report link');
 const snapshotShare=r&&stableKey(r[6])&&!snapshotOnly?el('button',{onclick:()=>copyText(new URL(placeURL(r,true),location.origin).href,note)},'Copy snapshot link'):null;
 const header=el('div',{class:'report-heading'},el('div',{},el('div',{class:'eyebrow'},r?'TASMANIA / '+m.sectors[r[2]].toUpperCase():'DOMAIN LOOKUP'),el('h1',{id:'report-name'},title),el('span',{class:'sub'},[r?m.towns[r[1]]:null,host].filter(Boolean).join(' · '))),el('div',{class:'report-actions'},share,snapshotShare,note));
 const source=el('div',{class:'report-source'},'Source: ',r?m.source:'Webfold native audit snapshot',r?' · Source datasets: '+r[5].map(i=>m.sources[i].join(' / ')).join(', '):'',r?' · ':'',r?el('a',{href:m.license_url},'Attribution'):null,el('p',{},'Missing measurements are not zero scores. A directory record is not a business-register entry or an audit receipt.'));
 $('report-content').replaceChildren(header,...(r?[directoryNotice()]:[]),el('div',{class:'report-top'},rankCard,evidenceCard(r)),el('h2',{},'Assessment dimensions'),reportDimensions(),auditTools(host),source);
 if(snapshotOnly||!host||!validHost(host))return;
 if(rankData?.ranked===0){auditNote.textContent='No comparable audit receipts have been published in the current native snapshot.';return;}
 try{const result=await readJSON(base+'/api/domain?host='+encodeURIComponent(host));if(ticket!==generation||view!=='report')return;let d=result.data;if(d?.result?.rank!=null&&Number.isFinite(d.result.score_bps)){score.textContent=(d.result.score_bps/100).toFixed(0)+' / 100';auditNote.textContent='Native comparable rank #'+fmt(d.result.rank)+'. Snapshot '+String(result.snapshot).slice(0,12)+'. Individual dimension receipts are not exposed by this summary.';}else{auditNote.textContent=d?.state==='unranked'?'Observed hostname; no comparable audit receipt.':'No comparable receipt for this exact hostname.';}}catch{if(ticket===generation)auditNote.textContent='Audit lookup currently unavailable. No score inferred.';}
}
function openCompare(push,pinned=false){if(selected.size!==2)return;const a=[...selected].map(i=>recordsByKey.get(String(i))).filter(Boolean);if(a.length!==2)return;switchView('compare');if(push)historyURL(compareURL(a,pinned));const cellRows=[['Website',...a.map(r=>r[3].join(', ')||'Not listed')],['Locality',...a.map(r=>m.towns[r[1]])],['Industry',...a.map(r=>m.sectors[r[2]])],['Presence',...a.map(r=>present[r[4]])],['Comparable score','Not yet measured','Not yet measured'],...dims.map(([d])=>[d,'Not measured','Not measured'])];
 $('compare-content').replaceChildren(directoryNotice(),el('div',{class:'table-wrap compare-table'},el('table',{},el('thead',{},el('tr',{},el('th',{scope:'col'},'Evidence'),...a.map(r=>el('th',{scope:'col'},el('a',{href:placeURL(r,pinned),onclick:e=>{e.preventDefault();openReport(r,true,undefined,pinned)}},r[0]+' ↗'))))),el('tbody',{},...cellRows.map(rr=>el('tr',{},...rr.map((x,i)=>el(i?'td':'th',i?{}:{scope:'row'},x))))))),el('p',{class:'fine'},'Presence is independent of audit quality; compare actual scores only when equivalent measurements are published.'));
}
function unavailable(message){
 generation++;selected.clear();renderCompareBar();switchView('report',false);
 $('report-content').replaceChildren(el('div',{class:'report-card'},el('h1',{id:'report-name'},'Report unavailable'),el('p',{},message),el('p',{},'No other organisation was substituted for this link.'),el('a',{class:'primary',href:base},'Search the current directory')));
}
function resolvePlace(value,version){
 if(stableKey(value))return recordsByKey.get(value);
 // A positional link is meaningful only in the exact legacy release.
 if(version===m.version&&!m.format&&/^(?:0|[1-9]\d*)$/.test(value)&&Number.isSafeInteger(Number(value)))return recordsByKey.get(value);
 return undefined;
}
function applyURL(){
 if(!ready)return;
 const p=new URLSearchParams(location.search);generation++;
 if(location.hash==='#method'){switchView('method',false);return}
 if(p.has('host')&&validHost(p.get('host'))&&!p.has('place')&&!p.has('compare')){openReport(null,false,p.get('host'));return}
 if(p.has('place')||p.has('compare')){
  const v=p.get('v'),pinned=p.has('v');
  if(p.getAll('v').length>1||p.getAll('place').length>1||p.getAll('compare').length>1||p.has('host')||(p.has('place')&&p.has('compare')))return unavailable('This report link is ambiguous.');
  if(pinned&&v!==m.version)return unavailable('The exact archived snapshot is unavailable.');
  if(p.has('place')){
   const r=resolvePlace(p.get('place'),v);
   if(!r)return unavailable(pinned?'The place cannot be verified in this snapshot.':'This source place is no longer in the current directory or the link is invalid.');
   openReport(r,false,undefined,pinned);return;
  }
  const ids=(p.get('compare')||'').split(',');
  const pair=ids.length===2&&ids[0]!==ids[1]?ids.map(id=>resolvePlace(id,v)):[];
  if(pair.length!==2||pair.some(r=>!r))return unavailable('One or both comparison places are unavailable in this snapshot.');
  selected=new Set(pair.map(r=>r[6]));openCompare(false,pinned);return;
 }
 switchView('browse',false);if(p.has('q'))$('query').value=p.get('q');render();
}
$('market-browse').addEventListener('click',()=>{$('bench-title').scrollIntoView({block:'start'});$('query').focus({preventScroll:true});});
$('hero-form').addEventListener('submit',e=>{e.preventDefault();const q=$('hero-input').value.trim();if(!q)return;let host=q.replace(/^https?:\/\//i,'').replace(/\/$/,'').toLowerCase();if(validHost(host)&&ready){const r=records.find(r=>r[3].includes(host)||r[3].includes('www.'+host)||r[3].includes(host.replace(/^www\./,'')));openReport(r||null,true,host);return;}$('query').value=q;page=1;setTab('directory');switchView('browse',false);historyURL(base+'?q='+encodeURIComponent(q));render();$('bench-title').scrollIntoView({block:'start'});});
for(const id of ['query','town','sector','presence','sort'])$(id).addEventListener(id==='query'?'input':'change',()=>{page=1;render()});
$('clear').addEventListener('click',()=>{for(const i of ['query','town','sector','presence'])$(i).value='';$('sort').value='name';page=1;render()});
$('prev').addEventListener('click',()=>{page--;render()});$('next').addEventListener('click',()=>{page++;render()});
$('tab-directory').addEventListener('click',()=>setTab('directory'));$('tab-ranked').addEventListener('click',()=>setTab('ranked'));$('clear-compare').addEventListener('click',()=>{selected.clear();render()});$('compare-open').addEventListener('click',()=>openCompare(true));
for(const a of document.querySelectorAll('[data-view="method"]'))a.addEventListener('click',e=>{e.preventDefault();historyURL(base+'#method');switchView('method')});
window.addEventListener('popstate',applyURL);
async function init(){
 if(!$('index-data'))readJSON(base+'/api/ranking').then(r=>{rankData=r.data;$('rank-count').textContent=fmt(rankData?.ranked||0);if(kind==='ranked')showRanks()}).catch(()=>{$('rank-count').textContent='—'});
 try{const embedded=$('index-data');let groups;if(embedded){const data=JSON.parse(embedded.textContent);m=data.manifest;activeVersion=data.active_version||m.version;groups=data.groups;rankData=data.ranking?.data||rankData;if(rankData)$('rank-count').textContent=fmt(rankData.ranked||0);}else{m=await readJSON(base+'/data/manifest.json');groups=await Promise.all(m.shards.map(s=>readJSON(base+'/data/'+s.file)));}activeVersion=activeVersion||m.version;const v2=m.format==='webfold.place-pack.v2'&&m.identity==='overture-place-sha256-v1';records=groups.flat().map((r,i)=>{if(v2){if(r.length!==7||!stableKey(r[6]))throw Error('Invalid identity');return r}if(r.length!==6)throw Error('Invalid legacy row');return [...r,i]});recordsByKey=new Map(records.map(r=>[String(r[6]),r]));if(records.length!==m.total||recordsByKey.size!==m.total)throw Error('Incomplete or duplicate snapshot');updateControls();ready=true;$('loading').textContent=archive()?'Archived snapshot ready':'Index ready';applyURL();}catch{$('loading').textContent='Index unavailable';$('result-count').textContent='Unable to load the directory; retry later.'}
}
init();
