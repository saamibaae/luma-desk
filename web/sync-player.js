'use strict';

// Fixed storage for 64 packets. A packet holds 240 stereo frames at 48 kHz.
// The audio device's frame clock is independent of both the LAN and the laptop.
class DeskSyncPlayer extends AudioWorkletProcessor {
 constructor(){
  super();
  this.generation=null;
  this.step=48000/sampleRate;
  this.slots=Array.from({length:64},()=>({data:new Float32Array(480)}));
  this.port.onmessage=({data})=>{
   if(data instanceof ArrayBuffer)this.enqueue(data);
   else if(Number.isFinite(data.clock))this.zero=data.clock;
   else if(Number.isInteger(data.generation))this.begin(data.generation);
  };
 }

 begin(generation){
  this.generation=generation;
  this.played=this.received=this.late=this.missing=this.duplicates=this.rejected=0;
  this.lastPlayed=this.lastReceived=-1;
  this.nextReport=currentFrame;
  this.resetTimeline();
 }

 resetTimeline(){
  this.anchor=this.position=null;
  this.started=false;
  this.latest=this.lastIndex=-Infinity;
  this.left=this.right=this.gain=0;
  for(const slot of this.slots)slot.index=null;
 }

 enqueue(buffer){
  if(buffer.byteLength!==972)return;
  const view=new DataView(buffer);
  if(view.getUint32(0,true)!==this.generation)return;
  this.received++;
  const target=view.getFloat64(4,true);
  const lead=target-(this.zero+currentFrame*1000/sampleRate);
  if(!Number.isFinite(lead)||lead>275){this.rejected++;return}
  if(lead<=-5){this.late++;return}
  if(this.anchor===null)this.anchor=target;
  const index=Math.round((target-this.anchor)/5);
  if(this.position!==null&&(index+1)*240<=this.position){this.late++;return}
  const slot=this.slots[index&63];
  if(slot.index===index){this.duplicates++;return}
  if(index>this.latest){
   // Follow slow changes in the source clock without assigning the same
   // slot twice when the two devices drift a few samples per second.
   this.anchor+=(target-this.anchor-index*5)*.01;
   this.latest=index;
  }
  slot.index=index;
  slot.played=false;
  for(let i=0;i<480;i++)slot.data[i]=view.getInt16(12+2*i,true)/32768;
 }

 process(_inputs,outputs){
  if(this.generation===null)return true;
  const [left,right]=outputs[0];
  if(this.anchor!==null){
   const target=(this.zero+currentFrame*1000/sampleRate-this.anchor)*48;
   // A large clock jump (e.g. a route change) invalidates buffered playout.
   // Small corrections slew over ~0.5 s, with at most 0.3% rate adjustment.
   if(this.position!==null&&Math.abs(target-this.position)>960){
    this.resetTimeline();
    return true;
   }
   if(this.position===null)this.position=target;
   const error=target-this.position;
   const step=this.step*(1+Math.max(-.003,Math.min(.003,error/24000)));
   for(let i=0;i<left.length;i++,this.position+=step){
    const index=Math.floor(this.position/240);
    const slot=this.slots[index&63];
    if(slot.index===index){
     if(!slot.played){slot.played=true;this.played++;this.started=true}
     const at=this.position-index*240,j=Math.floor(at),mix=at-j;
     const a=slot.data;
     let b=a,next=(j+1)*2;
     if(j===239){
      const following=this.slots[(index+1)&63];
      if(following.index===index+1){b=following.data;next=0}
      else next=j*2;
     }
     this.left=a[j*2]+mix*(b[next]-a[j*2]);
     this.right=a[j*2+1]+mix*(b[next+1]-a[j*2+1]);
     this.gain=Math.min(1,this.gain+1/32);
    }else{
     if(index!==this.lastIndex&&this.started&&index<this.latest)this.missing++;
     this.gain=Math.max(0,this.gain-1/32);
    }
    this.lastIndex=index;
    left[i]=this.left*this.gain;
    right[i]=this.right*this.gain;
   }
   // WASAPI can stop emitting entirely during silence. Re-anchor the
   // next burst at its own timestamp, even after a long pause.
   if(this.position>(this.latest+1)*240+4800)this.resetTimeline();
  }
  if(currentFrame>=this.nextReport&&(this.lastReceived!==this.received||this.lastPlayed!==this.played)){
   this.nextReport=currentFrame+sampleRate/10;
   this.lastPlayed=this.played;this.lastReceived=this.received;
   this.port.postMessage({
    generation:this.generation,played:this.played,received:this.received,late:this.late,
    missing:this.missing,duplicates:this.duplicates,rejected:this.rejected
   });
  }
  return true;
 }
}

registerProcessor('desk-sync-player',DeskSyncPlayer);
