import { readFile, stat } from 'node:fs/promises'
import { resolve, sep } from 'node:path'
import { registerHooks } from 'node:module'
import { performance } from 'node:perf_hooks'
import assert from 'node:assert/strict'
const base=new URL('../',import.meta.url)
registerHooks({
  resolve(specifier,context,next){if(specifier.endsWith('native.wasm'))return {url:new URL('native.wasm',base).href,shortCircuit:true};return next(specifier,context)},
  load(url,context,next){if(url.endsWith('native.wasm'))return {format:'module',shortCircuit:true,source:"import {readFileSync} from 'node:fs';export default new WebAssembly.Module(readFileSync(new URL("+JSON.stringify(url)+")));"};return next(url,context)}
})
const {default:worker}=await import('../worker.mjs')
const root=resolve(process.argv[2]); const ranked=process.argv.includes("--ranked")
let gets=0
const env={LEADERBOARD:{async get(k){gets++;let f=resolve(root,k);assert(f.startsWith(root+sep));try{return {size:(await stat(f)).size,text:()=>readFile(f,'utf8')}}catch{return null}}}}
const t=[]
for(let i=0;i<30;i++){
  const k='fixture-'+String((i*131071)%4000000).padStart(7,'0')+'.scale-test.au'
  gets=0;const start=performance.now()
  const r=await worker.fetch(new Request('https://example.invalid/v1/domain?host='+k),env)
  assert.equal(r.status,200);const result=await r.json();assert.equal(result.data.host,k);assert.equal(result.data.state,ranked?'ranked':'observed_unranked');if(ranked)assert.equal(result.data.result.score_bps,((i*131071)%4000000)%101*100);assert.equal(gets,3);t.push(performance.now()-start)
}
if(ranked)for(const page of [1,10,11,20000,40000]){
  gets=0;const r=await worker.fetch(new Request('https://example.invalid/v1/leaderboard?page='+page),env);
  assert.equal(r.status,200);const data=(await r.json()).data;assert.equal(data.items.length,100);assert.equal(data.items[0].rank,(page-1)*100+1);assert.equal(data.items.at(-1).rank,page*100);assert.equal(gets,3);
  for(let i=1;i<data.items.length;i++)assert(data.items[i-1].score_bps>=data.items[i].score_bps)
}
t.sort((a,b)=>a-b)
console.log(JSON.stringify({queries:t.length,rank_pages_checked:ranked?5:0,object_gets_per_query:3,median_ms:t[15],p95_ms:t[28],scope:'local filesystem adapter plus actual Worker/WASM, not Cloudflare timing'}))
