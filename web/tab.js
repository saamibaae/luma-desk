'use strict';
// One 10 ms packet at 48 kHz is 480 left/right float pairs. Recycle four
// buffers so a stalled dashboard cannot queue seconds of stale tab audio.
class TabStereo extends AudioWorkletProcessor {
 constructor(){
  super();
  this.free=Array.from({length:4},()=>new DataView(new ArrayBuffer(3840)));
  this.offset=0;
  this.port.onmessage=({data})=>{
   if(data instanceof ArrayBuffer&&data.byteLength===3840)this.free.push(new DataView(data));
  };
 }
 process(inputs,outputs){
  const [left,right=left]=inputs[0], [outL,outR]=outputs[0];
  for(let i=0;i<outL.length;i++){
   const l=left?.[i]??0,r=right?.[i]??0;
   outL[i]=l;outR[i]=r;
   if(this.offset===0)this.packet=this.free.pop();
   if(this.packet){
    this.packet.setFloat32(this.offset,l,true);
    this.packet.setFloat32(this.offset+4,r,true);
   }
   this.offset+=8;
   if(this.offset===3840){
    if(this.packet){
     const buffer=this.packet.buffer;
     this.port.postMessage(buffer,[buffer]);
    }
    this.offset=0;
   }
  }
  return true;
 }
}
registerProcessor('tab-stereo',TabStereo);
