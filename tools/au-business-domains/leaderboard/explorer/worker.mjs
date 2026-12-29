import html from "./index.html";
import css from "./explorer.css";
import app from "./explorer.js";
import tokens from "./tokens.css";
import cdla from "./CDLA-Permissive-2.0.txt";
import cc0 from "./CC0-1.0.txt";
const PREFIX="/leaderboard", VERSION="2026-12-16.0-fe7ed4597c3b", KEY="explorer/tasmania/"+VERSION+"/";
const headers={"x-content-type-options":"nosniff","referrer-policy":"strict-origin-when-cross-origin","content-security-policy":"default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'","permissions-policy":"camera=(), microphone=(), geolocation=()"};
const json=(x,status=200)=>Response.json(x,{status,headers:{...headers,"cache-control":"no-store"}});
const asset=(x,type)=>new Response(x,{headers:{...headers,"content-type":type,"cache-control":"public, max-age=300"}});
const safeJSON=s=>s.replace(/</g,"\\u003c").replace(/>/g,"\\u003e").replace(/&/g,"\\u0026");
async function render(req,env,ctx){
 const cacheKey=new Request(new URL(PREFIX+"?snapshot="+VERSION+"&view=4",req.url),{method:"GET"});
 // The document contains only public snapshot data; the query is interpreted client-side.
 try{const cached=await caches.default.match(cacheKey);if(cached)return cached;}catch{}
 const mf=await env.LEADERBOARD.get(KEY+"manifest.json");if(!mf||mf.size>50000)throw Error("manifest missing");
 const raw=await mf.text(),manifest=JSON.parse(raw);
 if(manifest.version!==VERSION||manifest.shards.length>40||manifest.total>100000)throw Error("snapshot invalid");
 const groups=await Promise.all(manifest.shards.map(async s=>{
  if(!/^places-\d{3}\.json$/.test(s.file)||s.bytes>50000)throw Error("invalid shard");
  const o=await env.LEADERBOARD.get(KEY+s.file);if(!o||o.size!==s.bytes)throw Error("shard missing");
  const t=await new Response(o.body.pipeThrough(new DecompressionStream("gzip"))).text();
  if(t.length>300000)throw Error("shard limit");return safeJSON(t);
 }));
 let ranking=null;try{const r=await env.AUDITS.fetch(new Request("https://audit.service/v1/leaderboard"));if(r.ok)ranking=await r.text();}catch{}
 const nonce=crypto.randomUUID().replace(/-/g,"");
 let body=html.replace("<!--INLINE_STYLE-->",()=>'<style nonce="'+nonce+'">'+tokens+"\n"+css+"</style>")
 .replace("<!--INLINE_SCRIPT-->",()=>'<script nonce="'+nonce+'" type="module">'+app.replace(/<\/script/gi,"<\\/script")+"</script>")
 .replace("<!--INLINE_DATA-->",()=>'<script nonce="'+nonce+'" id="index-data" type="application/json">{"manifest":'+safeJSON(raw)+',"ranking":'+(ranking?safeJSON(ranking):"null")+',"groups":['+groups.join(",")+']}</script>');
 const csp="default-src 'none'; script-src 'nonce-"+nonce+"'; style-src 'nonce-"+nonce+"' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; font-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";
 const response=new Response(body,{headers:{...headers,"content-security-policy":csp,"content-type":"text/html; charset=utf-8","cache-control":"public,max-age=300"}});
 try{ctx.waitUntil(caches.default.put(cacheKey,response.clone()).catch(()=>{}));}catch{}return response;
}
export default {async fetch(req,env,ctx){
 const u=new URL(req.url);if(!["GET","HEAD"].includes(req.method))return json({error:"read only"},405);
 if(u.pathname==="/")return Response.redirect(u.origin+PREFIX,302);
 if(u.pathname===PREFIX||u.pathname===PREFIX+"/"){try{return await render(req,env,ctx)}catch{return json({error:"directory snapshot unavailable"},503)}}
 if(u.pathname===PREFIX+"/explorer.css")return asset(css,"text/css; charset=utf-8");
 if(u.pathname===PREFIX+"/tokens.css")return asset(tokens,"text/css; charset=utf-8");
 if(u.pathname===PREFIX+"/explorer.js")return asset(app,"text/javascript; charset=utf-8");
 if(u.pathname===PREFIX+"/license/CDLA-Permissive-2.0.txt")return asset(cdla,"text/plain; charset=utf-8");
 if(u.pathname===PREFIX+"/license/CC0-1.0.txt")return asset(cc0,"text/plain; charset=utf-8");
 if(u.pathname.startsWith(PREFIX+"/data/")){
  const filename=u.pathname.slice((PREFIX+"/data/").length);if(!/^(?:manifest|places-\d{3})\.json$/.test(filename))return json({error:"not found"},404);
  const o=await env.LEADERBOARD.get(KEY+filename);if(!o||o.size>50000)return json({error:"snapshot unavailable"},404);
  // R2 stores independently compressed JSON shards. Stream through standard decompression;
  // callers receive ordinary JSON and Cloudflare may apply transport compression.
  const body=filename==="manifest.json"?o.body:o.body.pipeThrough(new DecompressionStream("gzip"));
  return new Response(req.method==="HEAD"?null:body,{headers:{...headers,"content-type":"application/json; charset=utf-8","cache-control":"public,max-age=300"}});
 }
 const api={"status":"/v1/status","ranking":"/v1/leaderboard","domain":"/v1/domain"}[u.pathname.slice((PREFIX+"/api/").length)];
 if(u.pathname.startsWith(PREFIX+"/api/")&&api){
  const target=new URL("https://audit.service"+api);
  if(api==="/v1/domain"){const h=u.searchParams.get("host");if(!h||h.length>253)return json({error:"invalid host"},400);target.searchParams.set("host",h)}
  try{const r=await env.AUDITS.fetch(new Request(target,{method:req.method}));return new Response(r.body,{status:r.status,headers:{...headers,"content-type":"application/json","cache-control":"no-store"}})}catch{return json({error:"audit unavailable"},503)}
 }
 return json({error:"not found"},404);
}};
