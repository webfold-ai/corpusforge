import engine from "./native.wasm";
const native = new WebAssembly.Instance(engine, {}).exports;
const enc=new TextEncoder(), dec=new TextDecoder("utf-8",{fatal:true}), MAX=2*1024*1024;
const SCHEMA="webfold.au-retrievability.v1";
function run(input){
  const bytes=enc.encode(JSON.stringify(input));if(bytes.length>2*MAX+4096)throw new Error("request exceeds native budget");
  const p=native.allocate(bytes.length);let out=0,n=0;
  try{new Uint8Array(native.memory.buffer,p,bytes.length).set(bytes);const packed=native.call(p,bytes.length);out=Number(packed&0xffffffffn);n=Number(packed>>32n);if(n>MAX+65536)throw new Error("result budget exceeded");
    const r=JSON.parse(dec.decode(new Uint8Array(native.memory.buffer,out,n)));if(!r.ok)throw new Error(r.error);return r.value;
  }finally{if(out)native.deallocate(out,n);native.deallocate(p,bytes.length);}
}
async function getText(bucket,key){
  const o=await bucket.get(key);if(!o||o.size>MAX)throw new Error("snapshot unavailable");return o.text();
}
const hex=s=>typeof s==="string"&&/^[0-9a-f]{64}$/.test(s);
async function execute(env,query){
  const pointer=JSON.parse(await getText(env.LEADERBOARD,"latest.json"));
  if(pointer.schema!==SCHEMA||!hex(pointer.snapshot))throw new Error("invalid snapshot pointer");
  const manifest=JSON.parse(await getText(env.LEADERBOARD,"snapshots/"+pointer.snapshot+"/manifest.json"));
  if(manifest.snapshot!==pointer.snapshot)throw new Error("snapshot mismatch");
  const plan=run({manifest,query,phase:"plan"});
  const object=plan.key?await getText(env.LEADERBOARD,plan.key):null;
  return run({manifest,query,object,phase:"resolve"});
}
const headers={"cache-control":"no-store","x-content-type-options":"nosniff","referrer-policy":"no-referrer"};
const json=(x,status=200)=>Response.json(x,{status,headers});
const tools=[
  {name:"au_leaderboard_status",description:"Snapshot coverage and comparable audit count; discovered hosts are not audited.",inputSchema:{type:"object",properties:{},additionalProperties:false}},
  {name:"au_leaderboard_page",description:"Read a page of receipt-backed rankings; never infer a score for an unranked host.",inputSchema:{type:"object",properties:{page:{type:"integer",minimum:1,default:1}},additionalProperties:false}},
  {name:"au_domain_audit",description:"Exact .au or approved corpus-source host lookup. Unranked and unobserved states are distinct.",inputSchema:{type:"object",properties:{host:{type:"string",maxLength:254}},required:["host"],additionalProperties:false}},
  {name:"au_namespace_cohort",description:"List observed exact hostnames in a DNS namespace (gov.au, edu.au and state/territory namespaces), including unranked. Not registry completeness or verified location.",inputSchema:{type:"object",properties:{cohort:{type:"string",maxLength:24},page:{type:"integer",minimum:1,default:1}},required:["cohort"],additionalProperties:false}}
].map(x=>({...x,annotations:{readOnlyHint:true,destructiveHint:false,idempotentHint:true,openWorldHint:false}}));
function queryFor(name,args={}){
  if(!args||typeof args!=="object"||Array.isArray(args))throw new Error("invalid arguments");
  if(name===tools[0].name&&Object.keys(args).length===0)return {op:"status"};
  if(name===tools[1].name&&Object.keys(args).every(k=>k==="page")&&Number.isSafeInteger(args.page??1)&&(args.page??1)>0)return {op:"leaderboard",page:args.page??1};
  if(name===tools[2].name&&Object.keys(args).length===1&&typeof args.host==="string"&&args.host.length<=254)return {op:"domain",host:args.host};
  if(name===tools[3].name&&Object.keys(args).every(k=>["cohort","page"].includes(k))&&typeof args.cohort==="string"&&args.cohort.length<=24&&Number.isSafeInteger(args.page??1)&&(args.page??1)>0)return {op:"cohort",cohort:args.cohort,page:args.page??1};
  throw new Error("invalid tool or arguments");
}
async function boundedJson(req){if(!req.body)throw new Error("missing body");const reader=req.body.getReader();let chunks=[],n=0;try{while(true){const {done,value}=await reader.read();if(done)break;n+=value.byteLength;if(n>16384){await reader.cancel();throw new Error("request too large");}chunks.push(value);}}finally{reader.releaseLock();}const body=new Uint8Array(n);let i=0;for(const c of chunks){body.set(c,i);i+=c.length;}return JSON.parse(dec.decode(body));}
async function mcp(req,env){
  let msg;try{msg=await boundedJson(req);}catch{return json({jsonrpc:"2.0",id:null,error:{code:-32700,message:"Invalid or oversized request"}},400);}
  const id=msg?.id;if(!msg||Array.isArray(msg)||msg.jsonrpc!=="2.0"||typeof msg.method!=="string"||("id" in msg&&typeof id!=="string"&&!Number.isSafeInteger(id)))return json({jsonrpc:"2.0",id:null,error:{code:-32600,message:"Invalid request"}},400);
  if(!("id" in msg))return new Response(null,{status:202,headers});
  const ok=result=>json({jsonrpc:"2.0",id,result}), err=(code,message)=>json({jsonrpc:"2.0",id,error:{code,message}});
  if(msg.method==="initialize")return ok({protocolVersion:["2025-03-26","2025-06-18","2025-11-25"].includes(msg.params?.protocolVersion)?msg.params.protocolVersion:"2025-03-26",capabilities:{tools:{}},serverInfo:{name:"webfold-au-retrievability",version:"0.1.0"}});
  if(msg.method==="ping")return ok({});
  if(msg.method==="tools/list")return ok({tools});
  if(msg.method!=="tools/call")return err(-32601,"Method not found");
  try{const q=queryFor(msg.params?.name,msg.params?.arguments);const result=await execute(env,q);return ok({content:[{type:"text",text:JSON.stringify(result)}],isError:false});}catch{return ok({content:[{type:"text",text:"Invalid query or snapshot unavailable. No result generated."}],isError:true});}
}
const escape=s=>String(s).replace(/[&<>"']/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c]));
function page(data,kind){
  const a=data.data;let main=kind==="domain"?`<h2>Exact host result</h2><p>${escape(a.host)}: ${escape(a.state)}</p>${a.result?.rank==null?"<p>No comparable audit result in this snapshot.</p>":`<p>Rank ${a.result.rank}; score ${a.result.score_bps/100}/100</p>`}`:
  `<p>${a.discovered.toLocaleString("en-AU")} observed hosts; ${a.ranked.toLocaleString("en-AU")} comparable audited hosts.</p><p>${a.au_hosts.toLocaleString("en-AU")} AU hosts; ${a.corpus_hosts.toLocaleString("en-AU")} from the approved corpus inventory (overlapping cohorts).</p>${a.items.length?`<table><caption>Receipt-backed rankings</caption><thead><tr><th scope="col">Rank</th><th scope="col">Host</th><th scope="col">Score / 100</th></tr></thead><tbody>${a.items.map(r=>`<tr><td>${r.rank}</td><td>${escape(r.host)}</td><td>${r.score_bps/100}</td></tr>`).join("")}</tbody></table>`:"<p>No comparable audit receipts have been published to this snapshot yet. Hosts are not scored or ranked based on inventory membership.</p>"}${a.page>1?`<a href="/?page=${a.page-1}">Previous page</a> `:""}${a.page<a.rank_pages?`<a href="/?page=${a.page+1}">Next page</a>`:""}`;
  return new Response(`<!doctype html><html lang="en-AU"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Australian website retrievability | Webfold</title><style>body{font:1rem system-ui;line-height:1.65;background:#fafafa;color:#0a0a0a;margin:auto;padding:1.25rem;max-width:48rem}input,button{font:inherit;padding:.65rem;border:1px solid #4d4d4d}a{color:inherit;text-decoration:underline}a:focus-visible,input:focus-visible,button:focus-visible{outline:3px solid #0a0a0a;outline-offset:3px}table{border-collapse:collapse;width:100%}th,td{text-align:left;padding:.5rem;border-bottom:1px solid #a3a3a3}code{overflow-wrap:anywhere}</style></head><body><header><a href="/">Webfold · Australian retrievability</a></header><main><h1>Australian website leaderboard</h1><p>Versioned evidence, not a registry or a WCAG certificate.</p><form action="/domain"><label for="host">Find an exact hostname</label><br><input name="host" id="host" required maxlength="254" placeholder="example.com.au"><button type="submit">Check host</button></form>${main}<h2>Machine-readable data</h2><ul><li><a href="/v1/status">Snapshot status</a></li><li><a href="/v1/leaderboard">Leaderboard JSON</a></li><li><a href="/v1/cohort?cohort=tas.gov.au">Tasmanian government observed hosts</a></li><li><a href="/v1/cohort?cohort=tas.edu.au">Tasmanian education observed hosts</a></li><li><a href="/v1/cohort?cohort=gov.au">Government namespace</a></li><li><a href="/v1/cohort?cohort=edu.au">Education namespace</a></li></ul><p>MCP: <code>/mcp</code> (read-only Streamable HTTP).</p><p>Source: <code>${escape(data.source)}</code></p><p>Snapshot: <code>${escape(data.snapshot)}</code></p></main></body></html>`,{headers:{...headers,"content-type":"text/html; charset=utf-8","content-security-policy":"default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'"}});
}
export default {async fetch(req,env){
  const url=new URL(req.url);const origin=req.headers.get("origin");if(origin&&origin!==url.origin)return json({error:"origin not allowed"},403);
  if(url.pathname==="/mcp"){if(req.method!=="POST")return json({error:"use POST"},405);return mcp(req,env);}
  if(req.method!=="GET"&&req.method!=="HEAD")return json({error:"read-only"},405);
  try {
    if(url.pathname==="/v1/cohort"){const c=url.searchParams.get("cohort"),p=url.searchParams.get("page")??"1";if(!c||c.length>24||!(/^[1-9][0-9]{0,5}$/).test(p))return json({error:"invalid cohort or page"},400);return json(await execute(env,{op:"cohort",cohort:c,page:Number(p)}));}
    if(url.pathname==="/v1/status")return json(await execute(env,{op:"status"}));
    if(["/v1/leaderboard","/"].includes(url.pathname)){const p=url.searchParams.get("page")??"1";if(!/^[1-9][0-9]{0,5}$/.test(p))return json({error:"invalid page"},400);const r=await execute(env,{op:"leaderboard",page:Number(p)});return url.pathname==="/"?page(r,"leaderboard"):json(r);}
    if(["/v1/domain","/domain"].includes(url.pathname)){const host=url.searchParams.get("host");if(!host||host.length>254)return json({error:"invalid host"},400);const r=await execute(env,{op:"domain",host});return url.pathname==="/domain"?page(r,"domain"):json(r);}
    return json({error:"not found"},404);
  }catch{return json({error:"Invalid query or snapshot unavailable. No result generated."},503);}
}};
