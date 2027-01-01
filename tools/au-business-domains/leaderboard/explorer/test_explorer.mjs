// Actual Workerd/R2 and browser DOM fixture; no live scans, writes or customer data.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { JSDOM } from 'jsdom';
const require=createRequire(process.env.MINIFLARE_PACKAGE||import.meta.url);
const {Miniflare}=require('miniflare');
const root=new URL('.',import.meta.url).pathname;
const fixtureRoot=fs.mkdtempSync(path.join(os.tmpdir(),'web-index-fixture-'));
const fixtures=path.join(fixtureRoot,'packs');
execFileSync('python3',[root+'test_places.py','--fixtures',fixtures]);
const ids=JSON.parse(fs.readFileSync(path.join(fixtures,'fixtures.json'),'utf8'));
const brokenVersion=ids.broken;
const textModules=['index.html','explorer.css','explorer.js','tokens.css','CDLA-Permissive-2.0.txt','CC0-1.0.txt'];
const code=fs.readFileSync(root+'worker.mjs','utf8')
  .replace(/VERSION="[^"]+"/,'VERSION='+JSON.stringify(ids.b))
  .replace(/const ARCHIVED_VERSIONS=\[[^\n]*\];/,'const ARCHIVED_VERSIONS='+JSON.stringify([ids.a,ids.legacy,brokenVersion])+';');
assert.ok(code.includes('VERSION='+JSON.stringify(ids.b)));
const moduleEntries=Object.fromEntries(textModules.map(name=>[name,{type:'text',contents:fs.readFileSync(root+name,'utf8')}]));
const workers=[
  {config:{name:'explorer',compatibilityDate:'2026-12-29',manifest:{mainModule:'worker.mjs',modulesRoot:root,modules:{'worker.mjs':{type:'esm',contents:code},...moduleEntries}},env:{LEADERBOARD:{type:'r2',name:'fixture-places'},AUDITS:{type:'worker',worker:'audit-fixture'}}}},
  {config:{name:'audit-fixture',compatibilityDate:'2026-12-29',manifest:{mainModule:'audit.mjs',modulesRoot:root,modules:{'audit.mjs':{type:'esm',contents:'export default {fetch(){return Response.json({data:{ranked:0,discovered:0,items:[]}})}}'}}}}}
];
const mf=new Miniflare({workers,resourcePersistencePath:path.join(fixtureRoot,'state'),enableDevRegistry:false,telemetry:{enabled:false}});
let n=0;
try{
 const bucket=await mf.getR2Bucket('LEADERBOARD','explorer');
 async function upload(directory,version,corrupt=false){
  const dir=path.join(fixtures,directory),manifest=JSON.parse(fs.readFileSync(path.join(dir,'manifest.json'),'utf8'));
  assert.equal(manifest.version,version);
  for(const s of manifest.shards){
   const bytes=fs.readFileSync(path.join(dir,s.file));
   if(corrupt)bytes[bytes.length-1]^=1;
   await bucket.put('explorer/tasmania/'+version+'/'+s.file,bytes);
  }
  await bucket.put('explorer/tasmania/'+version+'/manifest.json',JSON.stringify(manifest));
 }
 await upload('pack-a',ids.a);await upload('pack-b',ids.b);await upload('legacy',ids.legacy);await upload('pack-broken',brokenVersion,true);
 const app=fs.readFileSync(root+'explorer.js','utf8');
 async function render(query,expectedSnapshot){
  const url='http://localhost/leaderboard'+query;
  const r=await mf.dispatchFetch(url);assert.equal(r.status,200);const body=await r.text();
  const dom=new JSDOM(body,{url,runScripts:'outside-only',pretendToBeVisual:true});
  const win=dom.window;if(!win.document.getElementById('index-data'))throw Error('missing embedded index');
  const data=JSON.parse(win.document.getElementById('index-data').textContent);assert.equal(data.manifest.version,expectedSnapshot);assert.equal(data.active_version,ids.b);
  win.scrollTo=()=>{};win.HTMLElement.prototype.scrollIntoView=()=>{};
  win.fetch=async()=>Response.json({data:{state:'unranked'}});win.navigator.clipboard={writeText:async value=>{win.__copiedReport=value}};
  win.eval(app);await new Promise(resolve=>setTimeout(resolve,15));n++;return dom;
 }
 const report=dom=>dom.window.document.querySelector('#report-name')?.textContent;
 const content=dom=>dom.window.document.querySelector('#report-content').textContent;
 const compare=dom=>dom.window.document.querySelector('#compare-content').textContent;
 let d=await render('?place='+ids.betty,ids.b);assert.equal(report(d),'Betty updated');assert.match(content(d),/Directory snapshot: 2026-12-30/);const actions=[...d.window.document.querySelectorAll('button')];actions.find(b=>b.textContent==='Copy report link').click();await Promise.resolve();assert.equal(new URL(d.window.__copiedReport).searchParams.get('place'),ids.betty);assert.equal(new URL(d.window.__copiedReport).searchParams.has('v'),false);actions.find(b=>b.textContent==='Copy snapshot link').click();await Promise.resolve();assert.equal(new URL(d.window.__copiedReport).searchParams.get('v'),ids.b);d.window.close();
 d=await render('?place='+ids.removed,ids.b);assert.equal(report(d),'Report unavailable');assert.match(content(d),/No other organisation was substituted/);d.window.close();
 d=await render('?place='+ids.betty+'&v='+ids.a,ids.a);assert.equal(report(d),'Betty');assert.match(content(d),/Archived directory snapshot/);assert.match(content(d),/No historical audit receipt/);d.window.close();
 d=await render('?place=1&v='+ids.legacy,ids.legacy);assert.equal(report(d),'Betty');assert.match(content(d),/Archived directory snapshot/);d.window.close();
 d=await render('?place=1&v='+ids.b,ids.b);assert.equal(report(d),'Report unavailable');d.window.close();
 d=await render('?place=1',ids.b);assert.equal(report(d),'Report unavailable');d.window.close();
 d=await render('?compare='+ids.dupOne+','+ids.dupTwo,ids.b);assert.equal(d.window.document.getElementById('compare').hidden,false);
 const links=[...d.window.document.querySelectorAll('#compare-content th a')].map(a=>new URL(a.href).searchParams.get('place'));assert.deepEqual(links,[ids.dupOne,ids.dupTwo]);assert.match(compare(d),/Same Name/);d.window.close();
 d=await render('?compare='+ids.betty+','+ids.removed,ids.b);assert.equal(report(d),'Report unavailable');d.window.close();
 d=await render('?compare=0,1&v='+ids.legacy,ids.legacy);assert.equal(d.window.document.getElementById('compare').hidden,false);assert.match(compare(d),/Betty/);assert.match(compare(d),/Alpha/);d.window.close();
 d=await render('?place=1&v=2026-01-01.0-123456789abc',ids.b);assert.equal(report(d),'Report unavailable');assert.match(content(d),/exact archived snapshot/);d.window.close();
 d=await render('?place='+ids.betty+'&v='+brokenVersion,ids.b);assert.equal(report(d),'Report unavailable');d.window.close();
 d=await render('?place='+ids.betty+'&place='+ids.dupOne,ids.b);assert.equal(report(d),'Report unavailable');d.window.close();
 const old=await mf.dispatchFetch('http://localhost/leaderboard/data/manifest.json?v='+ids.legacy);assert.equal(old.status,200);assert.equal((await old.json()).version,ids.legacy);n++;
 const bad=await mf.dispatchFetch('http://localhost/leaderboard/data/places-000.json?v='+brokenVersion);assert.equal(bad.status,404);n++;
 const traversal=await mf.dispatchFetch('http://localhost/leaderboard/data/manifest.json?v=../private');assert.equal(traversal.status,404);n++;
 const badArchive=await mf.dispatchFetch('http://localhost/leaderboard/data/manifest.json?v=2026-01-01.0-123456789abc');assert.equal(badArchive.status,404);n++;
 console.log('PASS '+n+' Workerd/R2 + DOM identity cases');
}finally{await mf.dispose();fs.rmSync(fixtureRoot,{recursive:true,force:true})}
