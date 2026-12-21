'use strict';
const assert=require('node:assert/strict');

// In browser.cjs once synthetic video is moving:
// await require('./input-timing.cjs').measureInputTiming(p,call);
// Measures JS send to JS pong on the ordered WebRTC channel. Includes host
// handling of the burst, not Windows input injection or screen presentation.
async function measureInputTiming(p,call,{samples=120,moves=4,gapMs=16}={}){
 const state=await call('status');
 assert(state.lab===true&&state.address==='127.0.0.1'&&state.peer==='127.0.0.1','Loopback lab required');
 for(const [n,min,max] of [[samples,20,500],[moves,1,12],[gapMs,8,100]])
  assert(Number.isInteger(n)&&n>=min&&n<=max,'Invalid timing parameters');

 const report=await p.evaluate(async({samples,moves,gapMs})=>{
  const peer=pc,channel=ch;
  const hosts=peer?.remoteDescription?.sdp.split(/\r?\n/).filter(s=>s.startsWith('a=candidate:'));
  if(!hosts?.length||!hosts.every(line=>line.split(/\s+/)[4]==='127.0.0.1')||
     !started||!channel?.ordered||channel.label!=='control')throw Error('Expected a live, loopback-only lab stream');
  const wait=ms=>new Promise(resolve=>setTimeout(resolve,ms));
  const results=[[],[]],pending=new Map(),warmup=6;
  const move=JSON.stringify({t:'move',dx:0,dy:0});
  let rejected=0;
  function receive(event){
   const now=performance.now(),msg=JSON.parse(event.data);
   // Keep the real heartbeat and all other application traffic intact.
   if(msg.t==='error'&&msg.message==='Input disabled during local test'){
    event.stopImmediatePropagation();rejected++;return;
   }
   if(msg.t!=='pong'||!pending.has(msg.id))return;
   event.stopImmediatePropagation();
   const {at,mode,measure}=pending.get(msg.id);
   pending.delete(msg.id);
   if(measure)results[mode].push(now-at);
  }
  function check(){
   if(pc!==peer||ch!==channel||channel.readyState!=='open'||peer.connectionState!=='connected')
    throw Error('Lab stream changed during timing');
   const oldest=pending.values().next().value;
   if(oldest&&performance.now()-oldest.at>3000)throw Error('Missing lab pong, timing sample discarded');
  }
  const video={transport:stats.transport,width:stats.width,height:stats.height};
  const begin=performance.now(),framesBefore=shown+decoded;
  channel.addEventListener('message',receive,true);
  try{
   // Alternate AB then BA. Keep the same gap independently of pong time so
   // slow probes do not reduce the offered traffic or hide queuing delays.
   for(let pair=0;pair<samples+warmup;pair++)for(let j=0;j<2;j++){
    await wait(gapMs);check();
    const mode=(pair+j)%2,id=-(2*pair+j+1);
    const ping=JSON.stringify({t:'ping',id});
    pending.set(id,{mode,measure:pair>=warmup,at:performance.now()});
    if(mode)for(let i=0;i<moves;i++)channel.send(move);
    channel.send(ping);
   }
   while(pending.size){await wait(5);check()}
   check();
  }finally{channel.removeEventListener('message',receive,true)}
  const elapsed=performance.now()-begin,framesSeen=shown+decoded-framesBefore;
  if(framesSeen<2)throw Error('No moving video during timing');
  function summarize(data){
   if(data.length!==samples)throw Error('Incomplete timing sample');
   data.sort((a,b)=>a-b);
   const middle=(data[Math.floor((samples-1)/2)]+data[Math.floor(samples/2)])/2;
   return {samples,medianMs:+middle.toFixed(3),p95Ms:+data[Math.ceil(.95*samples)-1].toFixed(3)};
  }
  return {video:{...video,framesSeen,elapsedMs:Math.round(elapsed)},gapMs,movesPerBurst:moves,
   warmupPairs:warmup,labMoveRejectionsIncludingWarmup:rejected,pingOnly:summarize(results[0]),moveBurst:summarize(results[1])};
 },{samples,moves,gapMs});
 console.log('Synthetic loopback control RTT',JSON.stringify(report));
 return report;
}
module.exports={measureInputTiming};
