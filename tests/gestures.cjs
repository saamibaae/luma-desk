// Exercise the actual phone gesture handlers in the active synthetic lab.
// Intercept all generated pointer commands locally. Heartbeats still run.
async function testGestures(p){
 await p.evaluate(async()=>{
  const check=(ok,message)=>{if(!ok)throw Error('Gestures · '+message)};
  check(started&&ch?.readyState==='open'&&$('panel').hidden&&!pointers.size,'Expected an idle, connected phone');
  const channel=ch,original=channel.send,own=Object.getOwnPropertyDescriptor(channel,'send');
  const events=[],before=relative;
  const capture=function(data){
   const message=JSON.parse(data);
   if(['move','point','button','wheel','release'].includes(message.t))events.push(message);
   else original.call(channel,data);
  };
  Object.defineProperty(channel,'send',{configurable:true,value:capture});
  try{
   check(channel.send===capture,'Input interception unavailable');
   fit();if(relative)$('mode').click();
   const box=glass.getBoundingClientRect(),cx=Math.round(box.left+box.width/2)+20,cy=Math.round(box.top+box.height/2);
   const fire=(name,id,dx,dy)=>glass.dispatchEvent(new PointerEvent(name,{
    pointerType:'touch',pointerId:id,clientX:cx+dx,clientY:cy+dy,bubbles:true,cancelable:true
   }));
   const down=(...args)=>fire('pointerdown',...args),move=(...args)=>fire('pointermove',...args),up=(...args)=>fire('pointerup',...args);
   const frame=()=>new Promise(resolve=>requestAnimationFrame(resolve));
   const types=()=>events.map(m=>m.t).join(',');
   const anchor=()=>{const r=screenBox.getBoundingClientRect();return (cx-r.left)/r.width};

   // One contact moves a whole frame before its partner. Both move
   // vertically along their separation axis, the worst case for false pinch.
   down(1,0,-35);down(2,0,35);move(1,0,-50);await frame();
   check(scale===1&&!events.length,'Single update classified prematurely');
   move(2,0,20);await frame();
   check(types()==='point,wheel'&&events[1].dy<0&&events[1].dy>-1,'Touch should point once then scroll down fractionally');
   check(Math.abs(events[0].x-anchor())<.005,'Touch should target the starting midpoint');
   move(1,0,-65);move(2,0,5);await frame();
   move(1,0,-90);move(2,0,25);await frame();
   up(1,0,-90);move(2,20,25);up(2,20,25);
   check(scale===1&&events.length>=3&&events.slice(1).every(m=>m.t==='wheel'),'Scroll changed to a pinch or click');
   events.length=0;

   const initial=anchor();
   down(1,-40,0);down(2,40,0);move(1,-80,0);move(2,80,0);await frame();
   check(Math.abs(scale-2)<.02&&Math.abs(anchor()-initial)<.005,'Pinch drifted away from the midpoint');
   move(1,-80,8);move(2,80,8);await frame();
   up(2,80,8);up(1,-80,8);
   check(!events.length&&!$('pan').hidden,'Pinch emitted remote input or did not expose Pan');

   const prior=[x,y,scale];
   down(1,-35,0);down(2,35,0);move(1,-35,12);move(2,35,12);up(1,-35,12);up(2,35,12);
   check(types()==='point,wheel'&&events[1].dy>0&&x===prior[0]&&y===prior[1]&&scale===prior[2],'Zoomed Touch scrolled the viewport');
   events.length=0;
   $('pan').click();down(1,0,0);move(1,12,0);up(1,12,0);
   check(x!==prior[0]&&!events.length,'Pan should move only the local view');
   $('pan').click();$('mode').click();
   down(1,-40,0);down(2,40,0);move(1,-56,0);move(2,24,0);up(1,-56,0);up(2,24,0);
   check(types()==='wheel'&&events[0].dx>0&&events[0].dy===0,'Pad must scroll at the existing cursor');
   events.length=0;

   for(const reason of ['pointercancel','lostpointercapture']){
    $('drag').click();down(1,0,0);fire(reason,1,0,0);up(1,0,0);
    check(types()==='button,button'&&events[0].down&&!events[1].down&&!held,'Cancelled drag did not release');
    events.length=0;
   }
   down(1,-30,0);down(2,30,0);move(1,-50,0);fire('pointercancel',2,30,0);
   move(1,-30,20);up(1,-30,20);await frame();
   check(!events.length&&!pointers.size,'Cancelled pinch leaked a click');
   down(1,0,0);$('fit').click();up(1,0,0);
   check(scale===1&&!events.length&&$('pan').hidden,'Fit did not cancel pending input');
   $('mode').click();down(1,0,0);up(1,0,0);
   check(types()==='point,button,button','Tap did not recover after cancellation');
  }finally{
   fit();if(relative!==before)$('mode').click();
   if(own)Object.defineProperty(channel,'send',own);else delete channel.send;
  }
 });
 console.log('PASS synthetic touch scroll, zoom, pan, Pad and drag cancellation');
}
module.exports={testGestures};
