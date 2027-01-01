import test from 'node:test'
import assert from 'node:assert/strict'
import {readFile,stat} from 'node:fs/promises'
import {resolve,sep} from 'node:path'
import {registerHooks} from 'node:module'
const base=new URL('../',import.meta.url)
registerHooks({
  resolve(specifier,context,next){if(specifier.endsWith('native.wasm'))return {url:new URL('native.wasm',base).href,shortCircuit:true};return next(specifier,context)},
  load(url,context,next){if(url.endsWith('native.wasm'))return {format:'module',shortCircuit:true,source:"import {readFileSync} from 'node:fs';export default new WebAssembly.Module(readFileSync(new URL("+JSON.stringify(url)+")));"};return next(url,context)}
})
const {default:worker}=await import('../worker.mjs')
const root=resolve(new URL('../pilot',import.meta.url).pathname)
const env={LEADERBOARD:{async get(k){let f=resolve(root,k);assert(f.startsWith(root+sep));try{return {size:(await stat(f)).size,text:()=>readFile(f,'utf8')}}catch{return null}}}}
const req=(path,opts)=>worker.fetch(new Request('https://preview.example'+path,opts),env)
test('real Rust WASM resolves R2-format inventory',async()=>{let r=await req('/v1/status');assert.equal(r.status,200);assert.equal((await r.json()).data.discovered,917);let d=await req('/v1/domain?host=abr.business.gov.au');assert.equal((await d.json()).data.state,'observed_unranked');let l=await req('/v1/leaderboard');assert.deepEqual((await l.json()).data.items,[]);let h=await req('/');assert.match(await h.text(),/917 observed hosts; 0 comparable audited hosts/);})
test('actual HTTP MCP handshake, list, call',async()=>{const call=async(method,params)=>await (await req('/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:1,method,params})})).json();assert.equal((await call('initialize',{protocolVersion:'2025-03-26'})).result.serverInfo.name,'webfold-au-retrievability');assert.equal((await call('tools/list',{})).result.tools.length,4);let r=await call('tools/call',{name:'au_domain_audit',arguments:{host:'abr.business.gov.au'}});assert.equal(JSON.parse(r.result.content[0].text).data.state,'observed_unranked');let x=await call('tools/call',{name:'au_domain_audit',arguments:{host:'../../latest.json'}});assert.equal(x.result.isError,true);})
test('writes and foreign origins denied, corruption fails closed',async()=>{assert.equal((await req('/v1/status',{method:'POST'})).status,405);assert.equal((await req('/v1/status',{headers:{origin:'https://evil.example'}})).status,403);const bad={LEADERBOARD:{async get(k){if(k.endsWith('hosts/all.json'))return {size:2,text:async()=> '[]'};return env.LEADERBOARD.get(k)}}};assert.equal((await worker.fetch(new Request('https://preview.example/v1/domain?host=abr.business.gov.au'),bad)).status,503);})

test('namespace index returns paginated evidence and refuses invalid cohorts',async()=>{
  const sectorRoot=process.env.WEBFOLD_SECTOR_SNAPSHOT;
  if(!sectorRoot)return;
  const root=resolve(sectorRoot);const env={LEADERBOARD:{async get(k){const f=resolve(root,k);assert(f.startsWith(root+sep));try{return {size:(await stat(f)).size,text:()=>readFile(f,'utf8')}}catch{return null}}}};
  const request=(path,o)=>worker.fetch(new Request('https://preview.example'+path,o),env);
  const status=await (await request('/v1/status')).json();
  const response=await request('/v1/cohort?cohort=tas.gov.au&page=1');assert.equal(response.status,200);
  const a=(await response.json()).data;assert.equal(a.discovered,status.data.cohorts['tas.gov.au']);assert(a.items.length<=100);assert(a.items.every(r=>r.host==='tas.gov.au'||r.host.endsWith('.tas.gov.au')));
  const second=await request('/v1/cohort?cohort=tas.gov.au&page=2');assert.equal(second.status,200);
  const mcp=await (await request('/mcp',{method:'POST',body:JSON.stringify({jsonrpc:'2.0',id:2,method:'tools/call',params:{name:'au_namespace_cohort',arguments:{cohort:'edu.au',page:1}}})})).json();assert.equal(mcp.result.isError,false);assert.equal(JSON.parse(mcp.result.content[0].text).data.discovered,status.data.cohorts['edu.au']);
  assert.equal((await request('/v1/cohort?cohort=../foo&page=1')).status,503);
});
