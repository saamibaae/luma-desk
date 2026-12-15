'use strict';

// Run with node tests/sync-audio.cjs. No browser, output device or network.
const assert=require('node:assert/strict');
const fs=require('node:fs'),vm=require('node:vm'),path=require('node:path');
const script=file=>fs.readFileSync(path.join(__dirname,'..','web',file),'utf8');

function packet(generation,target,sample=16384){
 const buffer=new ArrayBuffer(972),v=new DataView(buffer);
 v.setUint32(0,generation,true);
 v.setFloat64(4,target,true);
 for(let i=12;i<972;i+=4){
  v.setInt16(i,sample,true);
  v.setInt16(i+2,-sample,true);
 }
 return buffer;
}

function renderer(rate){
 const reports=[];
 let Player;
 const env={
  sampleRate:rate,currentFrame:0,ArrayBuffer,
  registerProcessor(name,ctor){assert.equal(name,'desk-sync-player');Player=ctor},
  AudioWorkletProcessor:class{
   constructor(){this.port={postMessage:m=>reports.push(m)}}
  }
 };
 vm.runInNewContext(script('sync-player.js'),env);
 const node=new Player();
 const send=data=>node.port.onmessage({data});
 send({clock:4000});send({generation:7});
 const render=n=>{
  const left=new Float32Array(n),right=new Float32Array(n);
  for(let i=0;i<n;i+=128){
   const channels=[left.subarray(i,i+128),right.subarray(i,i+128)];
   assert(node.process([], [channels]));
   env.currentFrame+=channels[0].length;
  }
  return {left,right};
 };
 return {send,render,node,env,reports};
}

function testRender(rate){
 const {send,render,node,env,reports}=renderer(rate);
 send(packet(7,4110));send(packet(7,4100));send(packet(7,4105));send(packet(7,4105));
 send(packet(7,4120)); // 4115 is deliberately missing.
 send(packet(6,4115));send(packet(7,3000));send(packet(7,9000));
 const {left,right}=render(rate*.25);
 const start=rate/10;
 assert(Math.abs(left.findIndex(x=>x>0)-start)<=1);
 assert.equal(left[start+100],.5);assert.equal(right[start+100],-.5);
 assert.equal(left[Math.round(.118*rate)],0);
 assert.equal(reports.at(-1).played,4);
 assert.equal(node.missing,1);assert.equal(node.duplicates,1);
 assert.equal(node.late,1);assert.equal(node.rejected,1);
 // Playback may resume off the original 5 ms grid after minutes of silence.
 env.currentFrame+=rate*120;
 const now=4000+env.currentFrame*1000/rate;
 send(packet(7,now+82));
 const resumed=render(Math.round(.1*rate)).left;
 assert(Math.abs(resumed.findIndex(x=>x>0)-.082*rate)<=1);
 assert.equal(node.played,5);assert.equal(node.missing,1);
 send(packet(7,now+165));
 send({generation:8});send(packet(7,now+180));
 assert(!render(Math.round(.2*rate)).left.some(Boolean));
 assert.equal(node.played,0);
 // An output route change invalidates packets timed for the old output.
 const later=4000+env.currentFrame*1000/rate;
 send(packet(8,later+100));render(128);send({clock:4050});
 assert(!render(Math.round(.2*rate)).left.some(Boolean));
 assert.equal(node.played,0);
}

function testDrift(){
 const {send,render,node}=renderer(48000);
 // Simulate independent clocks and arrival jitter over more than half a
 // packet of accumulated drift. All blocks still have to play exactly once.
 let count=0;
 for(let i=0;i<600;i++){
  for(let k=0;k<2;k++)send(packet(7,4100+(count++)*5.003));
  render(480);
 }
 render(12000);
 assert.equal(node.played,count);
 assert.equal(node.duplicates+node.late+node.missing+node.rejected,0);
}

async function testClock(){
 let now=1000,ctx,node,created=0,closed=0;
 const pending=new Map(),probes=[],errors=[];
 const schedule=(fn,interval)=>{const handle={};pending.set(handle,{fn,interval});return handle};
 const env={
  ArrayBuffer,DOMException,performance:{now:()=>now},
  setTimeout:schedule,setInterval:schedule,
  clearTimeout:h=>pending.delete(h),clearInterval:h=>pending.delete(h),
  AudioContext:class{
   constructor(){
    ctx=this;created++;this.state='suspended';
    this.audioWorklet={addModule:async file=>assert.equal(file,'/sync-player.js')};
    this.baseLatency=.01;this.outputLatency=.11;
   }
   get currentTime(){return now/1000}
   getOutputTimestamp(){return {performanceTime:now,contextTime:(now-20)/1000}}
   async resume(){this.state='running'}
   async close(){this.state='closed';closed++}
  },
  AudioWorkletNode:class{
   constructor(){
    node=this;this.messages=[];
    this.port={postMessage:m=>this.messages.push(m),close(){}};
   }
   connect(){}
   disconnect(){}
  }
 };
 env.window=env;
 const Sync=vm.runInNewContext(script('sync.js')+'\nDeskSync',env);
 const create=()=>new Sync(m=>probes.push(m),e=>errors.push(e));
 const sync=create(),starting=sync.start();
 assert.equal(ctx.state,'running');
 await new Promise(resolve=>setImmediate(resolve));
 for(let i=0;i<5;i++){
  if(i)sync.tick();
  const {id,t}=probes.shift();assert.equal(t,'syncPing');
  // The true clock offset is 3000 ms. Include one severely asymmetric probe.
  const recv=id+3000+(i===1?65:2);
  now=recv-3000+3;
  sync.pong({id:id+1e-10,recv,send:recv+1});
  sync.pong({id,recv:1,send:2});
  now=id+90;
 }
 await starting;
 assert.equal(sync.metrics().offsetMs,3000);
 assert.equal(sync.metrics().rttMs,4);
 assert.equal(sync.metrics().timing,'timestamp');
 assert.equal(node.messages[0].clock,3020);
 ctx.getOutputTimestamp=()=>({contextTime:0,performanceTime:0});
 sync.tick();sync.tick();sync.tick();
 assert.equal(sync.metrics().timing,'estimate');
 assert.equal(node.messages.at(-1).clock,3120);
 sync.begin(42);
 const before=node.messages.length;
 sync.packet(packet(12,4100));sync.packet(new ArrayBuffer(4));sync.packet(packet(42,NaN));
 assert.equal(node.messages.length,before);
 for(let i=0;i<100;i++)sync.packet(packet(42,4100+5*i));
 assert.equal(sync.metrics().dropped,36);
 node.port.onmessage({data:{generation:42,received:64,played:55,late:3}});
 sync.packet(packet(42,4600));assert.equal(sync.metrics().played,55);
 now+=5000;sync.tick();assert.equal(errors.length,0);
 ctx.state='interrupted';sync.tick();sync.tick();sync.stop();
 assert.equal(errors.length,1);assert.equal(pending.size,0);
 const stalled=create(),connected=stalled.start();
 await new Promise(resolve=>setImmediate(resolve));
 for(let i=0;i<5;i++){
  if(i)stalled.tick();
  const id=probes.at(-1).id;
  now=id+4;stalled.pong({id,recv:id+2,send:id+2});now+=90;
 }
 await connected;stalled.begin(43);
 for(let i=0;i<310;i++)stalled.packet(packet(43,now+100+i*5));
 assert.match(errors[1],/too far behind/);assert.equal(pending.size,0);
 const cancelled=create(),ready=cancelled.start();
 cancelled.stop();await assert.rejects(ready,{name:'AbortError'});
 assert.equal(pending.size,0);
 const timeout=create(),noClock=timeout.start();
 await new Promise(resolve=>setImmediate(resolve));
 [...pending.values()].find(v=>v.interval===5000).fn();
 await assert.rejects(noClock,/did not start/);
 assert.equal(created,closed);assert.equal(pending.size,0);assert.equal(errors.length,2);
}

(async()=>{
 testRender(48000);testRender(44100);testDrift();await testClock();
 console.log('PASS timed stereo, loss, clock drift, silence, interruptions and cancellation');
})().catch(e=>{console.error(e);process.exitCode=1});
