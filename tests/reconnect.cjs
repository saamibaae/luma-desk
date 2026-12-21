'use strict';
const assert=require('node:assert/strict');

// The caller has an active synthetic session with synchronized audio. Keep
// one page and its CDP authenticator through every lifecycle transition.
async function testReconnect(p,cdp,call,pause){
 const first=await call('status');
 assert(first.lab&&first.paired&&first.peer==='127.0.0.1','Expected paired loopback lab');
 const steps=[];
 let assertions=0,rejoins=0;
 const asserted=()=>assertions++;
 const response=r=>{
  const path=new URL(r.url()).pathname;
  if(r.ok()&&['/api/register','/api/login','/api/finish','/api/offer'].includes(path))steps.push(path);
 };
 cdp.on('WebAuthn.credentialAsserted',asserted);
 p.on('response',response);

 async function clean(expectExit=true){
  await p.waitForFunction(()=>!pc&&!ch&&!frames&&!syncChannel&&!syncPlayer&&audioRoute==='laptop'&&
   !video.srcObject&&!sound.srcObject&&document.getElementById('session').hidden,null,{polling:75});
  if(!expectExit)return;
  let state=await call('status');
  for(let i=0;state.peer&&i<60;i++){await pause(100);state=await call('status')}
  assert(state.lab&&state.paired&&state.peer===null&&!state.tab,'Previous lab worker or tab invitation survived');
 }
 async function reconnect(stage){
  await p.locator('#connect:enabled').waitFor();
  assert.equal(assertions,rejoins,'Page restoration unexpectedly used the passkey');
  assert.deepEqual(steps,[],'Restoration started authentication before Connect');
  await p.locator('#connect').click();
  await p.waitForFunction(()=>pc?.connectionState==='connected'&&ch?.readyState==='open'&&
   started&&shown+decoded>=3&&!document.getElementById('session').hidden&&document.getElementById('loading').hidden,
   null,{timeout:25000,polling:100});
  rejoins++;
  assert.equal(assertions,rejoins,'A reconnect must use exactly one fresh passkey assertion');
  assert.deepEqual(steps.splice(0),['/api/login','/api/finish','/api/offer']);
  assert(await p.evaluate(()=>audioRoute==='laptop'&&!syncPlayer),'An old audio choice carried over');
  assert.equal((await call('status')).peer,'127.0.0.1');
  console.log('PASS fresh passkey and video after',stage);
 }
 async function transition(name,persisted){
  await p.evaluate(([type,saved])=>window.dispatchEvent(new PageTransitionEvent(type,{persisted:saved})),[name,persisted]);
 }
 async function visible(value){
  await p.evaluate(visible=>{
   if(visible){
    delete document.hidden;delete document.visibilityState;
   }else{
    Object.defineProperties(document,{
     hidden:{value:true,configurable:true},visibilityState:{value:'hidden',configurable:true}
    });
   }
   document.dispatchEvent(new Event('visibilitychange'));
  },value);
 }
 try{
  // Override visibility only in the lab. Switching headless tabs is unreliable.
  await visible(false);await clean();await visible(true);
  await reconnect('background and foreground');

  await transition('pagehide',true);await clean();
  await transition('pageshow',true);await reconnect('persisted page restoration');

  await p.locator('#end').click();await clean();
  await p.reload();await reconnect('reload with the same paired browser');

  // A suspended page missed pagehide. Freeze the watchdog so only the
  // foreground handler can clear the frozen picture and old peer.
  await p.evaluate(()=>{
   clearInterval(feedback);
   lastPong=performance.now()-12000;
   window.dispatchEvent(new PageTransitionEvent('pageshow',{persisted:false}));
  });
  await clean();

  // A native passkey prompt can stay unresolved after app switching. A new
  // tap must still use the virtual authenticator and replace that prompt.
  await p.locator('#connect:enabled').waitFor();
  await p.evaluate(()=>{
   Object.defineProperty(navigator.credentials,'get',{
    configurable:true,value:()=>new Promise((_,reject)=>{window.__labDismiss=reject})
   });
  });
  await p.locator('#connect').click();
  await p.waitForFunction(()=>typeof window.__labDismiss==='function');
  await p.evaluate(()=>{delete navigator.credentials.get});
  assert.deepEqual(steps.splice(0),['/api/login']);
  await visible(false);await visible(true);
  await reconnect('missed hide and abandoned passkey prompt');
  await p.evaluate(()=>{
   window.__labDismiss(new DOMException('Stale prompt','AbortError'));delete window.__labDismiss;
  });
  assert(await p.evaluate(()=>pc?.connectionState==='connected'),'Stale prompt closed a newer connection');

  // A paired binding and an unanswered challenge confer no authority to
  // replace a running session. Use the real offer, so malformed SDP cannot
  // accidentally make a missing authorization check look successful.
  const rejected=await p.evaluate(async()=>{
   const post=(name,body)=>fetch('/api/'+name,{method:'POST',
    headers:{'Content-Type':'application/json'},body:JSON.stringify({binding,...body})});
   const sdp=pc.localDescription.sdp,invalid='x'.repeat(43);
   const challenge=await api('login');
   const codes=[];
   for(const [name,data] of [
    ['offer',{binding:invalid,grant:invalid,sdp}],
    ['offer',{grant:challenge.id,sdp}],
    ['finish',{id:challenge.id,response:{}}],
    ['offer',{grant:invalid,sdp}]
   ])codes.push((await post(name,data)).status);
   return codes;
  });
  assert.deepEqual(rejected,[403,403,403,403]);
  assert.deepEqual(steps.splice(0),['/api/login']);
  const previous=await p.evaluate(()=>{send({t:'ping',id:performance.now()});return [lastPong,shown+decoded]});
  await p.waitForFunction(([t,count])=>lastPong>t&&shown+decoded>count&&pc?.connectionState==='connected',previous,{timeout:4000});
  assert.equal((await call('status')).peer,'127.0.0.1');

  // Model an orphaned tab. Its final bye and close never reach the worker.
  // Keep a real channel heartbeat so a passive timeout cannot pass the test.
  await p.evaluate(()=>{
   const old=window.__labOrphan={pc,ch,pongs:0};
   const deliver=ch.send.bind(ch);
   ch.send=data=>{
    if(['release','bye'].includes(JSON.parse(data).t)){
     old.dropped=true;
     throw new DOMException('Transport closed during send','InvalidStateError');
    }
    deliver(data);
   };
   pc.close=()=>{};
   ch.addEventListener('message',e=>{
    const msg=JSON.parse(e.data);
    if(msg.t==='pong'&&msg.id===-1)old.pongs++;
   });
   old.timer=setInterval(()=>{if(old.ch.readyState==='open')deliver(JSON.stringify({t:'ping',id:-1}))},250);
  });
  await transition('pagehide',false);await clean(false);
  await p.waitForFunction(()=>window.__labOrphan.dropped&&window.__labOrphan.pongs>=2,null,{timeout:5000,polling:75});
  await transition('pageshow',false);
  await reconnect('verified takeover of a live orphaned worker');
  const count=await p.evaluate(()=>window.__labOrphan.pongs);
  await pause(900);
  assert.equal(await p.evaluate(()=>window.__labOrphan.pongs),count,'Old worker still answered heartbeats');
  assert(await p.evaluate(()=>pc!==window.__labOrphan.pc&&pc?.connectionState==='connected'));
 }finally{
  cdp.off('WebAuthn.credentialAsserted',asserted);
  p.off('response',response);
  if(!p.isClosed())await p.evaluate(()=>{
   delete document.hidden;delete document.visibilityState;
   delete navigator.credentials.get;
   window.__labDismiss?.(new DOMException('Test ended','AbortError'));delete window.__labDismiss;
   const old=window.__labOrphan;
   if(old){
    clearInterval(old.timer);delete old.pc.close;old.pc.close();
    delete window.__labOrphan;
   }
  });
 }
}
module.exports={testReconnect};
