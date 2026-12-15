'use strict';

// A fresh instance belongs to one explicit request for synchronized playback.
// All times crossing the control channel are monotonic milliseconds.
class DeskSync {
 constructor(sendControlFn,onErrorFn){
  this.send=sendControlFn;
  this.onError=onErrorFn;
  this.state='new';
  this.nextProbe=0;
  this.probes=new Set();
  this.samples=[];
  this.outputs=[];
  this.generation=null;
  this.counters={played:0,late:0,received:0};
  this.sent=0;
  this.dropped=0;
 }

 async start(){
  if(this.state!=='new')throw Error('Start a new audio session.');
  this.state='starting';
  return new Promise((resolve,reject)=>{
   this.resolve=resolve;
   this.reject=reject;
   this.deadline=setTimeout(()=>this.fail('Timed audio did not start. Try again.'),5000);
   try{
    if(!window.AudioContext||!window.AudioWorkletNode)throw Error();
    // The device may use 44.1 kHz. The worklet handles conversion from 48 kHz.
    const ctx=this.ctx=new AudioContext({latencyHint:'interactive'});
    if(!ctx.audioWorklet)throw Error();
    // Call resume synchronously within the button gesture on iOS.
    const running=ctx.resume();
    Promise.all([running,ctx.audioWorklet.addModule('/sync-player.js')]).then(()=>{
     if(this.state!=='starting')return;
     const node=this.node=new AudioWorkletNode(ctx,'desk-sync-player',{
      numberOfInputs:0,numberOfOutputs:1,outputChannelCount:[2]
     });
     node.onprocessorerror=()=>this.fail('Timed audio stopped. Reconnect audio.');
     node.port.onmessage=({data})=>{
      if(this.generation!==null&&data.generation===this.generation){
       if(data.played>this.counters.played)this.lastProgress=this.sent+this.dropped;
       this.counters=data;
      }
     };
     node.connect(ctx.destination);
     this.timer=setInterval(()=>this.tick(),80);
     this.tick();
    }).catch(()=>this.fail('Timed audio is unavailable in this browser.'));
   }catch{this.fail('Timed audio is unavailable in this browser.')}
  });
 }

 tick(){
  if(this.state==='stopped')return;
  const now=performance.now();
  if(this.state==='ready'){
   if(this.ctx.state!=='running')return this.fail('Audio playback was interrupted.');
   if(now-this.lastPong>10000)return this.fail('Lost the laptop audio clock.');
   this.updateClock();
  }
  // A brief burst establishes the clock. Continue slowly to follow drift.
  if(now<this.nextProbe)return;
  this.nextProbe=now+(this.state==='starting'?80:2000);
  for(const id of this.probes)if(now-id>1000)this.probes.delete(id);
  this.probes.add(now);
  try{this.send({t:'syncPing',id:now})}catch{this.fail('Audio control channel closed.')}
 }

 pong({id,recv,send}){
  if(![id,recv,send].every(Number.isFinite)||send<recv)return;
  // JSON number round-tripping can change the last decimal of a probe ID.
  const sent=[...this.probes].find(t=>Math.abs(t-id)<.001);
  if(sent===undefined)return;
  this.probes.delete(sent);
  const now=performance.now();
  const rtt=(now-sent)-(send-recv);
  if(rtt < -1||rtt>120)return;
  // Four timestamps exclude the worker's own processing time. Prefer probes
  // that spent the least time queued, then take a median to suppress spikes.
  const offset=((recv-sent)+(send-now))/2;
  if(!Number.isFinite(offset))return;
  this.lastPong=now;
  this.samples.push({now,rtt:Math.max(0,rtt),offset});
  this.samples=this.samples.filter(s=>now-s.now<12000).slice(-12);
  const best=this.samples.slice().sort((a,b)=>a.rtt-b.rtt).slice(0,3);
  this.rtt=best[0].rtt;
  this.offset=best.map(s=>s.offset).sort((a,b)=>a-b)[best.length>>1];
  if(this.state==='starting'&&this.samples.length>=5&&this.ctx.state==='running'){
   this.updateClock();
   if(!Number.isFinite(this.hostZero))return;
   clearTimeout(this.deadline);clearInterval(this.timer);
   this.state='ready';
   this.timer=setInterval(()=>this.tick(),250);
   this.resolve();
   this.reject=this.resolve=null;
  }
 }

 updateClock(){
  const ctx=this.ctx,now=performance.now();
  let zero;
  try{
   const t=ctx.getOutputTimestamp();
   // This pair maps the audible output to performance.now(). Adding
   // outputLatency here would count the same output path twice.
   if(t.contextTime>0&&t.performanceTime>0&&Math.abs(t.performanceTime-now)<500){
    zero=t.performanceTime-1000*t.contextTime;
    const ahead=zero+1000*ctx.currentTime-now;
    if(!Number.isFinite(ahead)||ahead < -25||ahead>1000)zero=undefined;
   }
  }catch{}
  this.timing=zero===undefined?'estimate':'timestamp';
  if(zero===undefined){
   const latency=(ctx.baseLatency||0)+(ctx.outputLatency||0);
   zero=now+1000*(latency-ctx.currentTime);
  }
  if(!Number.isFinite(zero))return;
  this.outputs.push(zero);
  if(this.outputs.length>5)this.outputs.shift();
  const sorted=this.outputs.slice().sort((a,b)=>a-b);
  this.hostZero=sorted[sorted.length>>1]+this.offset;
  this.node.port.postMessage({clock:this.hostZero});
 }

 begin(generation){
  if(this.state!=='ready'||this.generation===generation)return;
  if(!Number.isInteger(generation)||generation<0||generation>0xffffffff)return this.fail('Invalid audio stream identifier.');
  this.generation=generation;
  this.counters={played:0,late:0,received:0};
  this.lastProgress=this.dropped=this.sent=0;
  this.node.port.postMessage({generation});
 }

 packet(buffer){
  if(this.state!=='ready'||this.generation===null||!(buffer instanceof ArrayBuffer)||buffer.byteLength!==972)return;
  const data=new DataView(buffer);
  if(data.getUint32(0,true)!==this.generation||!Number.isFinite(data.getFloat64(4,true)))return;
  // A slow Bluetooth sink or stalled renderer can miss every deadline.
  // Count incoming audio, so a paused video does not trigger a rollback.
  if(this.sent+this.dropped-this.lastProgress>=300){
   return this.fail('Phone playback is too far behind. Try the built-in speaker or play both without sync.');
  }
  // Bound the worklet port as well as its renderer queue when iOS suspends.
  if(this.sent-this.counters.received>=64){this.dropped++;return}
  try{
   this.node.port.postMessage(buffer,[buffer]);
   this.sent++;
  }catch{this.fail('Audio processing stopped.')}
 }

 metrics(){
  return {...this.counters,dropped:this.dropped,rttMs:this.rtt,offsetMs:this.offset,timing:this.timing};
 }

 fail(message){
  if(this.state==='stopped')return;
  const started=this.state==='ready';
  this.stop(Error(message));
  if(started)this.onError(message);
 }

 stop(reason){
  if(this.state==='stopped')return;
  this.state='stopped';
  clearTimeout(this.deadline);clearInterval(this.timer);
  this.probes.clear();
  if(this.node){
   this.node.onprocessorerror=this.node.port.onmessage=null;
   try{this.node.disconnect();this.node.port.close()}catch{}
  }
  try{this.ctx?.close().catch(()=>{})}catch{}
  this.reject?.(reason||new DOMException('Audio sync cancelled','AbortError'));
  this.resolve=this.reject=this.node=this.ctx=null;
 }
}

window.DeskSync=DeskSync;
