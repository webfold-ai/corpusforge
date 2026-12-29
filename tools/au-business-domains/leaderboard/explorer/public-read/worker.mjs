import { DurableObject } from 'cloudflare:workers';
import kernel from './native_review.wasm';
import {makeRunner} from './runner.mjs';
// One budget authority for this two-target, short-lived public-read pilot.
// Persistent fixed-window caps avoid per-isolate counters/reset on restart.
export class AuditBudget extends DurableObject {
 constructor(ctx,env){super(ctx,env);this.sql=ctx.storage.sql;this.sql.exec('CREATE TABLE IF NOT EXISTS budget (id INTEGER PRIMARY KEY CHECK(id=1), day INTEGER NOT NULL, minute INTEGER NOT NULL, day_count INTEGER NOT NULL, minute_count INTEGER NOT NULL)');}
 ready(){this.sql.exec('SELECT 1').one();return true;}
 admit(){
  const now=Date.now(),day=Math.floor(now/86400000),minute=Math.floor(now/60000);
  const old=this.sql.exec('SELECT day,minute,day_count,minute_count FROM budget WHERE id=1').toArray()[0];
  const d=old?.day===day?old.day_count:0,m=old?.minute===minute?old.minute_count:0;
  if(d>=500||m>=8)return false;
  this.sql.exec('INSERT INTO budget VALUES (1,?,?,?,?) ON CONFLICT(id) DO UPDATE SET day=excluded.day,minute=excluded.minute,day_count=excluded.day_count,minute_count=excluded.minute_count',day,minute,d+1,m+1);
  return true;
 }
}
export default {async fetch(request,env){
 const enabled=env.AUDIT_LIVE_ENABLED==='1'&&!!env.AUDIT_BUDGET;
 const budget=()=>env.AUDIT_BUDGET.getByName('global-owned-public-read-v1');
 const response=await makeRunner(kernel,{enabled,ready:()=>budget().ready(),admit:()=>budget().admit()})(request);
 if(request.method==='POST'&&response.ok){
  const receipt=await response.clone().json();
  const host={'https://webfold.ai/':'webfold.ai','https://tasmanian.cloud/':'tasmanian.cloud'}[receipt.report?.url];
  if(!host||receipt.profile!=='public-read-v1'||receipt.mode!=='native'||receipt.status!=='complete'||receipt.report.fixture_only!==false||!/^[0-9a-f-]{36}$/.test(receipt.run_id))return Response.json({error:{message:'Unexpected native receipt'}},{status:502});
  const prefix='receipts/public-read-v1/'+host+'/', data=JSON.stringify(receipt);
  try{
   await env.RECEIPTS.put(prefix+receipt.run_id+'.json',data,{onlyIf:{etagDoesNotMatch:'*'},httpMetadata:{contentType:'application/json'}});
   for(let i=0;i<4;i++){
    const current=await env.RECEIPTS.get(prefix+'latest.json');
    if(current&&(await current.json()).generated_at>=receipt.generated_at)break;
    if(await env.RECEIPTS.put(prefix+'latest.json',data,{onlyIf:current?{etagMatches:current.etag}:{etagDoesNotMatch:'*'},httpMetadata:{contentType:'application/json'}}))break;
    if(i===3)throw Error('write contention');
   }
  }catch{console.error('public_read_receipt_store_failed');return Response.json({error:{message:'Run storage unavailable'}},{status:503});}
 }
 return response;
}};
