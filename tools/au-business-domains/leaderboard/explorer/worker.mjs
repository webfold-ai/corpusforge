import html from "./index.html";
import css from "./explorer.css";
import app from "./explorer.js";
import tokens from "./tokens.css";
import cdla from "./CDLA-Permissive-2.0.txt";
import cc0 from "./CC0-1.0.txt";
const PREFIX="/leaderboard", VERSION="2026-12-16.0-fe7ed4597c3b";
// Promotion must explicitly retain the previous verified version here. No arbitrary R2 prefix is addressable.
const ARCHIVED_VERSIONS=["2026-12-16.0-fe7ed4597c3b"];
const versionAllowed=v=>typeof v==="string"&&/^\d{4}-\d{2}-\d{2}\.\d+-[a-f0-9]{12}(?:-p2)?$/.test(v)&&(v===VERSION||ARCHIVED_VERSIONS.includes(v));
const keyFor=v=>"explorer/tasmania/"+v+"/";
const identity=/^ovp_[A-Za-z0-9_-]{43}$/;
const isV2=m=>m.format==="webfold.place-pack.v2"&&m.identity==="overture-place-sha256-v1";
const canonical=v=>Array.isArray(v)?'['+v.map(canonical).join(',')+']':v!==null&&typeof v==='object'?'{'+Object.keys(v).sort().map(k=>JSON.stringify(k)+':'+canonical(v[k])).join(',')+'}':JSON.stringify(v);
const sha256=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),b=>b.toString(16).padStart(2,'0')).join('');
const headers={"x-content-type-options":"nosniff","referrer-policy":"strict-origin-when-cross-origin","content-security-policy":"default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'","permissions-policy":"camera=(), microphone=(), geolocation=()"};
const json=(x,status=200)=>Response.json(x,{status,headers:{...headers,"cache-control":"no-store"}});
const asset=(x,type)=>new Response(x,{headers:{...headers,"content-type":type,"cache-control":"public, max-age=300"}});
const safeJSON=s=>s.replace(/</g,"\\u003c").replace(/>/g,"\\u003e").replace(/&/g,"\\u0026");
async function manifestFor(env,version){
 if(!versionAllowed(version))throw Error("version unavailable");
 const mf=await env.LEADERBOARD.get(keyFor(version)+"manifest.json");
 if(!mf||mf.size>50000)throw Error("manifest missing");
 const raw=await mf.text(),manifest=JSON.parse(raw);
 if(manifest.version!==version||!Array.isArray(manifest.shards)||manifest.shards.length<1||manifest.shards.length>40||
    !Number.isSafeInteger(manifest.total)||manifest.total<1||manifest.total>100000||
    !Array.isArray(manifest.towns)||!Array.isArray(manifest.sectors)||!Array.isArray(manifest.sources)||
    (version.endsWith("-p2")&&!isV2(manifest)))throw Error("snapshot invalid");
 let count=0;
 for(const [i,s] of manifest.shards.entries()){
  if(s.file!=="places-"+String(i).padStart(3,"0")+".json"||!Number.isSafeInteger(s.bytes)||s.bytes<1||s.bytes>50000||
     !Number.isSafeInteger(s.count)||s.count<1||s.count>1900||!/^[a-f0-9]{64}$/.test(s.sha256))throw Error("invalid shard descriptor");
  count+=s.count;
 }
 if(count!==manifest.total)throw Error("manifest count");
 if(typeof manifest.release!=="string"||!version.startsWith(manifest.release+"-")||manifest.license_url!=="https://docs.overturemaps.org/attribution/"||typeof manifest.source_url!=="string"||!manifest.source_url.startsWith("https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com/release/"+manifest.release+"/")||!manifest.source_url.endsWith(".zstd.parquet"))throw Error("source attribution");
 if(isV2(manifest)){
  const payload={...manifest};delete payload.version;delete payload.pack_sha256;
  if(!/^[a-f0-9]{64}$/.test(manifest.source_sha256)||!/^[a-f0-9]{64}$/.test(manifest.pack_sha256)||version!==manifest.release+"-"+manifest.pack_sha256.slice(0,12)+"-p2"||
     await sha256(new TextEncoder().encode(canonical(payload)))!==manifest.pack_sha256)throw Error("package version digest");
 }
 for(const arr of [manifest.towns,manifest.sectors])if(!arr.length||arr.some(x=>typeof x!=="string"||!x)||new Set(arr).size!==arr.length)throw Error("invalid dictionary");
 if(!manifest.sources.length||manifest.sources.some(x=>!Array.isArray(x)||x.length!==2||typeof x[0]!=="string"||!x[0]||!["CC0-1.0","CDLA-Permissive-2.0"].includes(x[1])))throw Error("source licence");
 return {manifest,raw};
}
async function shardFor(env,version,manifest,s){
 const o=await env.LEADERBOARD.get(keyFor(version)+s.file);if(!o||o.size!==s.bytes)throw Error("shard missing");
 const zipped=await o.arrayBuffer();
 const digest=await sha256(zipped);
 if(zipped.byteLength!==s.bytes||digest!==s.sha256)throw Error("shard digest");
 const reader=new Response(zipped).body.pipeThrough(new DecompressionStream("gzip")).getReader();
 const chunks=[];let size=0;
 for(;;){const {value,done}=await reader.read();if(done)break;size+=value.byteLength;if(size>300000){await reader.cancel();throw Error("shard expanded limit")}chunks.push(value)}
 const bytes=new Uint8Array(size);let at=0;for(const chunk of chunks){bytes.set(chunk,at);at+=chunk.byteLength}
 const t=new TextDecoder("utf-8",{fatal:true}).decode(bytes),rows=JSON.parse(t);
 if(!Array.isArray(rows)||rows.length!==s.count)throw Error("shard count");
 for(const r of rows){if(!Array.isArray(r)||r.length!==(isV2(manifest)?7:6)||typeof r[0]!=="string"||
    !Number.isSafeInteger(r[1])||r[1]<0||r[1]>=manifest.towns.length||!Number.isSafeInteger(r[2])||r[2]<0||r[2]>=manifest.sectors.length||
    !Array.isArray(r[3])||r[3].some(h=>typeof h!=="string")||!Number.isSafeInteger(r[4])||r[4]<0||r[4]>2||
    !Array.isArray(r[5])||!r[5].length||r[5].some(i=>!Number.isSafeInteger(i)||i<0||i>=manifest.sources.length)||
    (isV2(manifest)&&(typeof r[6]!=="string"||!identity.test(r[6]))))throw Error("row schema")}
 return {t,rows};
}
async function render(req,env,ctx,version=VERSION){
 const cacheKey=new Request(new URL(PREFIX+"?snapshot="+version+"&active="+VERSION+"&view=6",req.url),{method:"GET"});
 try{const cached=await caches.default.match(cacheKey);if(cached)return req.method==='HEAD'?new Response(null,{status:cached.status,headers:cached.headers}):cached;}catch{}
 const {manifest,raw}=await manifestFor(env,version);
 const loaded=await Promise.all(manifest.shards.map(s=>shardFor(env,version,manifest,s)));
 const seen=new Set(),presence=new Map(),towns=new Map(),sectors=new Map(),names=["website_listed","platform_listed","website_not_listed"];
 const inc=(map,key)=>map.set(key,(map.get(key)||0)+1);
 for(const group of loaded)for(const r of group.rows){
  if(isV2(manifest)){if(seen.has(r[6]))throw Error("duplicate place identity");seen.add(r[6])}
  inc(presence,names[r[4]]);inc(towns,manifest.towns[r[1]]);inc(sectors,manifest.sectors[r[2]]);
 }
 const agrees=(map,record)=>record&&typeof record==="object"&&Object.keys(record).length===map.size&&[...map].every(([k,v])=>record[k]===v);
 if((isV2(manifest)&&seen.size!==manifest.total)||!agrees(presence,manifest.presence)||!agrees(towns,manifest.town_counts)||!agrees(sectors,manifest.sector_counts))throw Error("snapshot aggregates");
 const groups=loaded.map(g=>safeJSON(g.t));
 let ranking=null;if(version===VERSION){try{const r=await env.AUDITS.fetch(new Request("https://audit.service/v1/leaderboard"));if(r.ok)ranking=await r.text();}catch{}}
 const nonce=crypto.randomUUID().replace(/-/g,"");
 let body=html.replace("<!--INLINE_STYLE-->",()=>'<style nonce="'+nonce+'">'+tokens+"\n"+css+"</style>")
 .replace("<!--INLINE_SCRIPT-->",()=>'<script nonce="'+nonce+'" type="module">'+app.replace(/<\/script/gi,"<\\/script")+"</script>")
 .replace("<!--INLINE_DATA-->",()=>'<script nonce="'+nonce+'" id="index-data" type="application/json">{"manifest":'+safeJSON(raw)+',"active_version":'+JSON.stringify(VERSION)+',"ranking":'+(ranking?safeJSON(ranking):"null")+',"groups":['+groups.join(",")+']}</script>');
 const csp="default-src 'none'; script-src 'nonce-"+nonce+"'; style-src 'nonce-"+nonce+"' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
 const response=new Response(req.method==="HEAD"?null:body,{headers:{...headers,"content-security-policy":csp,"content-type":"text/html; charset=utf-8","cache-control":"public,max-age=300"}});
 if(req.method==="GET"){try{ctx.waitUntil(caches.default.put(cacheKey,response.clone()).catch(()=>{}));}catch{}}return response;
}
async function receiptPage(req,env,host,id,raw){
 const obj=await env.LEADERBOARD.get('receipts/public-read-v1/'+host+'/'+id+'.json');
 if(!obj||obj.size>65536)return json({error:'receipt unavailable'},404);
 const r=await obj.json(),a=r.report,signals=a?.static_signals;
 if(r.mode!=='native'||r.status!=='complete'||r.profile!=='public-read-v1'||a?.url!=='https://'+host+'/'||a.fixture_only!==false||signals?.executed!==9||signals.observed?.length!==9||!(/^[a-f0-9-]{36}$/).test(r.run_id)||(id!=='latest'&&id!==r.run_id))return json({error:'invalid receipt'},502);
 if(raw)return json(r);
 const esc=v=>String(v).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
 const link='/leaderboard/checks/'+host+'/'+r.run_id;
 const rows=signals.observed.slice().sort((x,y)=>Number(x.status==='pass')-Number(y.status==='pass')).map(x=>'<article class="dimension"><h3>'+esc(x.group.replaceAll('_',' '))+' <span class="pill">'+esc(x.status)+'</span></h3><p>'+esc(x.message)+'</p>'+(x.fix_prompt?'<strong>'+esc(x.fix_prompt)+'</strong><p>'+esc(x.verification)+'</p>':'')+'</article>').join('');
 const body='<!doctype html><html lang="en-AU"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>'+host+' · Webfold homepage check</title><style>'+tokens+css+'main{max-width:960px!important;padding-block:40px!important}article h3{text-transform:capitalize}a{text-decoration:underline}p{overflow-wrap:anywhere}li{margin:8px 0}</style><main class="wrap"><a href="/leaderboard">← Australian Web Index</a><h1>'+host+'</h1><p class="lede">'+esc(r.generated_at)+' · Webfold SEO '+esc(a.webfold_version)+'</p><section class="report-top"><div class="report-card"><div class="eyebrow">HOMEPAGE CHECKS PASSED</div><div class="score">'+signals.passed+' / 9</div><p>'+signals.warnings+' warnings · '+signals.failed+' failures</p></div><div class="report-card"><h2>What was tested</h2><p>Static HTML and discovery resources. Rendered accessibility, performance and overall readiness remain unscored.</p><a href="'+link+'">Permanent report</a> · <a href="'+link+'.json">JSON receipt</a></div></section><h2>Findings</h2><div class="dim-grid">'+rows+'</div><details><summary>Discovery requests</summary><ul>'+a.discovery.map(x=>'<li>'+esc(x.resource)+' · '+esc(x.status||x.state)+'</li>').join('')+'</ul><p>HTTP responses alone do not establish working integrations.</p></details><p>Run '+esc(r.run_id)+'</p></main></html>';
 return new Response(req.method==='HEAD'?null:body,{headers:{...headers,'content-type':'text/html; charset=utf-8','cache-control':'no-store'}});
}
export default {async fetch(req,env,ctx){
 const u=new URL(req.url);if(!["GET","HEAD"].includes(req.method))return json({error:"read only"},405);
 const match=u.pathname.match(/^\/leaderboard\/checks\/(webfold\.ai|tasmanian\.cloud)(?:\/([a-f0-9-]{36}))?(\.json)?$/);
 if(match)return receiptPage(req,env,match[1],match[2]||'latest',!!match[3]);
 if(u.pathname==="/")return Response.redirect(u.origin+PREFIX,302);
 if(u.pathname===PREFIX||u.pathname===PREFIX+"/"){
  const v=u.searchParams.getAll("v"), requested=(u.searchParams.has("place")||u.searchParams.has("compare"))&&v.length===1&&versionAllowed(v[0])?v[0]:VERSION;
  try{return await render(req,env,ctx,requested)}catch{if(requested!==VERSION){try{return await render(req,env,ctx,VERSION)}catch{}}return json({error:"directory snapshot unavailable"},503)}
 }
 if(u.pathname===PREFIX+"/explorer.css")return asset(css,"text/css; charset=utf-8");
 if(u.pathname===PREFIX+"/tokens.css")return asset(tokens,"text/css; charset=utf-8");
 if(u.pathname===PREFIX+"/explorer.js")return asset(app,"text/javascript; charset=utf-8");
 if(u.pathname===PREFIX+"/license/CDLA-Permissive-2.0.txt")return asset(cdla,"text/plain; charset=utf-8");
 if(u.pathname===PREFIX+"/license/CC0-1.0.txt")return asset(cc0,"text/plain; charset=utf-8");
 if(u.pathname.startsWith(PREFIX+"/data/")){
  const filename=u.pathname.slice((PREFIX+"/data/").length);if(!/^(?:manifest|places-\d{3})\.json$/.test(filename))return json({error:"not found"},404);
  const versions=u.searchParams.getAll("v");const version=versions.length===0?VERSION:versions.length===1?versions[0]:null;
  if(!versionAllowed(version))return json({error:"snapshot unavailable"},404);
  try{
   const {manifest,raw}=await manifestFor(env,version);
   const descriptor=manifest.shards.find(s=>s.file===filename);
   if(filename!=="manifest.json"&&!descriptor)return json({error:"snapshot unavailable"},404);
   const data=filename==="manifest.json"?raw:(await shardFor(env,version,manifest,descriptor)).t;
   return new Response(req.method==="HEAD"?null:data,{headers:{...headers,"content-type":"application/json; charset=utf-8","cache-control":"public,max-age=300"}});
  }catch{return json({error:"snapshot unavailable"},404)}
 }
 const api={"status":"/v1/status","ranking":"/v1/leaderboard","domain":"/v1/domain"}[u.pathname.slice((PREFIX+"/api/").length)];
 if(u.pathname.startsWith(PREFIX+"/api/")&&api){
  const target=new URL("https://audit.service"+api);
  if(api==="/v1/domain"){const h=u.searchParams.get("host");if(!h||h.length>253)return json({error:"invalid host"},400);target.searchParams.set("host",h)}
  try{const r=await env.AUDITS.fetch(new Request(target,{method:req.method}));return new Response(r.body,{status:r.status,headers:{...headers,"content-type":"application/json","cache-control":"no-store"}})}catch{return json({error:"audit unavailable"},503)}
 }
 return json({error:"not found"},404);
}};
