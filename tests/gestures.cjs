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
   if(['touch','move','point','button','wheel','release'].includes(message.t))events.push(message);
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

   const phases=()=>events.map(m=>m.t==='touch'?m.phase:m.t).join(',');
   const nativeSwipe=()=>{
    down(1,0,0);move(1,1,-4);
    check(phases()==='down,move','One finger must start scrolling without waiting for the next frame. Got '+phases());
    move(1,1,-24);up(1,1,-37);
    check(phases()==='down,move,move,up','Swipe should produce one native contact, without mouse input');
    const r=screenBox.getBoundingClientRect();
    check(Math.abs(events[0].x-anchor())<.005&&Math.abs(events[0].y-events.at(-1).y-37/r.height)<.005,
     'Lost finger position at lift or failed to account for zoom');
    events.length=0;
   };
   nativeSwipe();
   down(1,0,0);up(1,1,-1);
   check(phases()==='down,up'&&events[0].x===events[1].x&&events[0].y===events[1].y,'A tap must stay at the original contact');
   events.length=0;
   for(const reason of ['pointercancel','lostpointercapture','fit','blur','resize']){
    down(1,0,0);move(1,0,9);
    if(reason==='fit')$('fit').click();
    else if(reason==='blur'||reason==='resize')window.dispatchEvent(new Event(reason));
    else fire(reason,1,0,9);
    up(1,0,9);
    check(phases()===(reason==='blur'?'down,move,cancel,release':'down,move,cancel'),'Interrupted touch leaked input after '+reason);
    events.length=0;
   }
   down(1,0,0);move(1,0,-20);down(2,35,-20);up(1,0,-20);up(2,35,-20);
   check(phases()==='down,move,cancel','A second finger must cancel a live contact without a tap');
   events.length=0;
   down(1,0,0);await new Promise(resolve=>setTimeout(resolve,155));
   check(events[0]?.phase==='down'&&events[1]?.phase==='move','Stationary touch did not stay alive for a hold');
   up(1,0,0);check(events.at(-1).phase==='up','Hold did not end');events.length=0;

   // One contact moves a whole frame before its partner. Both move
   // vertically along their separation axis, the worst case for false pinch.
   down(1,0,-35);down(2,0,35);move(1,0,-50);await frame();
   check(scale===1&&!events.length,'Single update classified prematurely');
   move(2,0,20);
   check(types()==='point,wheel','Complete swipe samples must be sent before animation frame');await frame();
   check(types()==='point,wheel'&&events[1].dy<0&&events[1].dy>-1,'Touch should point once then scroll down fractionally');
   check(Math.abs(events[0].x-anchor())<.005,'Touch should target the starting midpoint');
   move(1,0,-65);move(2,0,5);await frame();
   move(1,0,-90);move(2,0,25);await frame();
   up(1,0,-90);move(2,20,25);up(2,20,25);
   check(scale===1&&events.length>=3&&events.slice(1).every(m=>m.t==='wheel'),'Scroll changed to a pinch or click');
   events.length=0;

   // Vertical movement with horizontal noise must not scroll sideways.
   for(const samples of [3,6,12,24,60]){
    down(1,-35,0);down(2,35,0);
    for(let i=1;i<=samples;i++){
     const v=120*i/samples;
     move(1,-35+v*.1,-v);move(2,35+v*.1,-v);
    }
    up(1,-23,-120);up(2,47,-120);
    const scrolls=events.slice(1);
    check(events[0]?.t==='point'&&scrolls.length&&scrolls.every(m=>m.t==='wheel'&&m.dx===0&&m.dy<0),'Axis drift at '+samples+' samples');
    const total=scrolls.reduce((sum,m)=>sum+m.dy,0);
    check(Math.abs(total+4)<.01,'Scroll distance depends on sampling rate or lost fractions');
    events.length=0;
   }
   down(1,-35,0);down(2,35,0);move(2,35,-15);up(1,-35,-15);up(2,35,-15);
   check(types()==='point,wheel'&&events[1].dy<0,'Lost the last movement before lift');
   events.length=0;
   down(1,-35,0);down(2,35,0);move(1,-33,-9);move(2,37,-9);
   move(1,-32,2);move(2,38,2);up(2,38,2);up(1,-32,2);
   check(types()==='point,wheel,wheel'&&events[1].dy<0&&events[2].dy>0&&events[2].dx===0,'Reversal was delayed or caused horizontal scroll');
   events.length=0;

   // Start in a black margin and enter the picture. Never send to
   // the old cursor or jump by the distance traveled outside the image.
   const edge=Math.floor(screenBox.getBoundingClientRect().left-cx);
   down(1,edge-6,0);up(1,edge-6,0);
   check(!events.length,'Touch in a margin generated remote input');
   down(1,edge-18,-30);down(2,edge-18,30);
   move(1,edge-10,-30);move(2,edge-10,30);
   check(!events.length,'Two-finger movement in a margin scrolled at the previous cursor');
   move(1,edge+10,-30);move(2,edge+10,30);
   move(1,edge+25,-30);move(2,edge+25,30);
   up(1,edge+25,-30);up(2,edge+25,30);
   check(types()==='point,wheel'&&events[0].x>0&&events[0].x<.05&&events[1].dx===-.5,'Failed to acquire scroll target on entering the picture');
   events.length=0;
   const initial=anchor();
   down(1,-40,0);down(2,40,0);move(1,-80,0);move(2,80,0);await frame();
   check(Math.abs(scale-2)<.02&&Math.abs(anchor()-initial)<.005,'Pinch drifted away from the midpoint');
   move(1,-80,8);move(2,80,8);await frame();
   up(2,80,8);up(1,-80,8);
   check(!events.length&&!$('pan').hidden,'Pinch emitted remote input or did not expose Pan');

   nativeSwipe();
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
   down(1,0,0);up(1,0,0);check(types()==='button,button','Pad tap lost mouse control');events.length=0;
   down(1,0,0);move(1,6,0);up(1,6,0);
   check(types()==='move'&&events[0].dx>0,'Pad must move the mouse with one finger');events.length=0;
   $('mode').click();down(1,0,0);up(1,0,0);
   check(phases()==='down,up','Tap did not recover after cancellation');
   events.length=0;
   $('drag').click();down(1,0,0);move(1,8,-6);up(1,8,-6);
   check(types()==='point,button,point,button'&&events[1].down&&!events[3].down,'Explicit Drag lost mouse semantics');
  }finally{
   fit();if(relative!==before)$('mode').click();
   if(own)Object.defineProperty(channel,'send',own);else delete channel.send;
  }
 });
 console.log('PASS synthetic touch scroll, zoom, pan, Pad and drag cancellation');
}
module.exports={testGestures};

// Feed a browser-generated contact through hit testing, pointer capture and
// WebRTC. Require every frame to reach the loopback worker, which must reject
// all desktop input. This never calls the Windows input API.
async function testBrowserTouch(p,cdp,call){
 const assert=require('node:assert/strict');
 const state=await call('status');
 assert(state.lab&&state.address==='127.0.0.1'&&state.peer==='127.0.0.1');
 const {x,y}=await p.evaluate(()=>{
  const r=screenBox.getBoundingClientRect(),c=ch,orig=c.send;
  const log={frames:[],rejected:0};
  function onReply(e){
   const m=JSON.parse(e.data);
   if(m.t==='error'&&m.message==='Input disabled during local test'){
    log.rejected++;e.stopImmediatePropagation();
   }
  }
  c.addEventListener('message',onReply,true);
  c.send=function(data){
   const m=JSON.parse(data);
   if(['touch','point','button','wheel','move'].includes(m.t))log.frames.push(m);
   orig.call(this,data);
  };
  window.__touchLab=log;
  log.done=()=>{delete c.send;c.removeEventListener('message',onReply,true);delete window.__touchLab};
  return {x:Math.round(r.left+r.width/2),y:Math.round(r.top+r.height/2)};
 });
 const touch=(type,dy)=>cdp.send('Input.dispatchTouchEvent',{type,
  touchPoints:dy===undefined?[]:[{x,y:y+dy,id:1}]});
 try{
  await touch('touchStart',0);await touch('touchEnd');
  await touch('touchStart',0);await touch('touchMove',-35);await touch('touchMove',-70);await touch('touchEnd');
  await touch('touchStart',0);await touch('touchMove',20);await touch('touchCancel');
  await p.waitForFunction(()=>window.__touchLab.frames.length>=8&&
   window.__touchLab.rejected===window.__touchLab.frames.length,null,{timeout:4000});
  const frames=await p.evaluate(()=>window.__touchLab.frames);
  assert(frames.every(m=>m.t==='touch'));
  assert.match(frames.map(m=>m.phase).join(','),/^down,(move,)*up,down,(move,)+up,down,(move,)+cancel$/);
  assert(frames.some(m=>m.phase==='move'&&m.y<.4));
  assert(await p.evaluate(()=>!gesture&&!pointers.size&&pc.connectionState==='connected'));
  console.log('PASS browser tap, swipe and cancel reached the isolated worker. Rejected frames:',frames.length);
 }finally{
  await p.evaluate(()=>window.__touchLab.done());
 }
}
module.exports.testBrowserTouch=testBrowserTouch;
