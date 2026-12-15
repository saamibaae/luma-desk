'use strict';
const $=id=>document.getElementById(id), show=(id,b)=>$(id).hidden=!b;
const b64=buf=>btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
const bytes=s=>Uint8Array.from(atob(s.replace(/-/g,'+').replace(/_/g,'/')),c=>c.charCodeAt(0));
const pair=new URLSearchParams(location.hash.slice(1)).get('pair');
history.replaceState(null,'','/');
let binding,checkTimer,ready=false;
async function api(name,data={}){
 const res=await fetch('/api/'+name,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({binding,...data}),signal:AbortSignal.timeout(16000)});
 const reply=await res.json();if(!res.ok)throw Error(reply.error);return reply;
}
async function verify(create){
 const {id,options}=await api(create?'register':'login',{pair});
 options.challenge=bytes(options.challenge);
 if(options.user)options.user.id=bytes(options.user.id);
 for(const desc of options.allowCredentials||options.excludeCredentials||[])desc.id=bytes(desc.id);
 const cred=await navigator.credentials[create?'create':'get']({publicKey:options});
 const r=cred.response, response={id:b64(cred.rawId),clientDataJSON:b64(r.clientDataJSON)};
 if(create)Object.assign(response,{attestationObject:b64(r.attestationObject),transports:r.getTransports?.()||[]});
 else Object.assign(response,{authenticatorData:b64(r.authenticatorData),signature:b64(r.signature),userHandle:r.userHandle?b64(r.userHandle):null});
 return api('finish',{id,response});
}
function present(a,b,button){
 $('heading').textContent=a;$('help').textContent=b;$('connect').textContent=button||'Connect';show('connect',!!button);$('connect').disabled=!button;
}
async function check(){
 clearTimeout(checkTimer);
 try{
 if(!isSecureContext||!window.PublicKeyCredential)throw Error('Use the trusted HTTPS address in Chrome to enable passkeys.');
 binding=localStorage.getItem('device')||b64(crypto.getRandomValues(new Uint8Array(32)));
 localStorage.setItem('device',binding);
 ready=(await api('paired')).paired;
 if(ready)present('Your laptop','Unlock your desktop stream with your passkey.','Connect');
 else if(pair)present('Pair your iPhone','Create a passkey, then match the code on your laptop.','Pair iPhone');
 else present('Pair this browser','Open Luma Desk on your laptop and scan its pairing code in Chrome.','Check again');
 }catch(e){present('Cannot connect',e.message,'Try again')}
}
$('connect').onclick=async()=>{
 if(!ready&&!pair)return check();
 $('connect').disabled=true;$('reason').textContent='';
 try{
 const r=await verify(!ready);
 if(!ready){
 present(r.code,'Match this code in Luma Desk and approve the request on your laptop.');
 let count=0;
 const poll=async()=>{try{if((await api('paired')).paired)return check()}catch{}
 if(++count<60)checkTimer=setTimeout(poll,2000);else present('Pairing expired','Open a fresh code from the laptop.')};
 poll();return
 }
 await connect(r.grant);
 }catch(e){end(e.name==='NotAllowedError'?'Passkey verification was cancelled or unavailable.':e.message)}
};
check();

let pc,ch,frames,feedback,timer,toastTimer,ping=0,stats={},previous,shown=0,decoded=0,decode,parts=[],length=0,webcodecs=false,waiting=true,codecId='',started=false;
const video=$('video'),canvas=$('canvas'),sound=$('sound'),ctx=canvas.getContext('2d',{alpha:false,desynchronized:true});
const send=m=>{if(ch?.readyState==='open')ch.send(JSON.stringify(m))};
const toast=text=>{clearTimeout(toastTimer);$('toast').textContent=text;show('toast',true);toastTimer=setTimeout(()=>show('toast',false),3600)};
const config=()=>send({t:'quality',mode:$('quality').value,codec:$('codec').value,webcodecs});
let frameMonitor,lastPong=0,testTimer;
function first(){
 if(started)return;
 started=true;clearTimeout(timer);show('loading',false);layout();
}
function playback(){
 if(video.requestVideoFrameCallback){
 const callback=(_now,meta)=>{if(!pc)return;shown=meta.presentedFrames;first();frameMonitor=video.requestVideoFrameCallback(callback)};
 frameMonitor=video.requestVideoFrameCallback(callback);
 }else video.onplaying=first;
}
function noDecoder(){
 if(!webcodecs)return;
 webcodecs=false;resetDecoder();config();toast('Switching to the browser’s video track');
}
function resetDecoder(){
 if(decode&&decode.state!=='closed')decode.close();decode=null;waiting=true;parts=[];length=0;codecId='';
}
function receiveFrame(event){
 if(!webcodecs)return;
 try{
 const a=new Uint8Array(event.data),f=a[0],ts=new DataView(event.data).getUint32(1)*1000;
 if(f&1){parts=[];length=0}
 if((length+=a.length-5)>4194304)throw Error('Frame too large');
 parts.push(a.subarray(5));if(!(f&2))return;
 const key=!!(f&4);
 if(!key&&(waiting||!decode||decode.decodeQueueSize>3)){waiting=true;return}
 const data=new Uint8Array(length);let offset=0;for(const p of parts){data.set(p,offset);offset+=p.length}
 if(key){
 const i=data.findIndex((b,j)=>b===1&&data[j-1]===0&&data[j-2]===0&&(data[j+1]&31)===7);
 if(i<0)return;
 const codec='avc1.'+[...data.slice(i+2,i+5)].map(b=>b.toString(16).padStart(2,'0')).join('');
 if(!decode||codec!==codecId){
 resetDecoder();codecId=codec;
 decode=new VideoDecoder({output:frame=>{
 try{
 if(canvas.width!==frame.displayWidth||canvas.height!==frame.displayHeight){canvas.width=frame.displayWidth;canvas.height=frame.displayHeight}
 ctx.drawImage(frame,0,0);decoded++;show('canvas',true);show('video',false);first();
 }finally{frame.close()}},error:noDecoder});
 decode.configure({codec,optimizeForLatency:true,hardwareAcceleration:'prefer-hardware'});
 }
 waiting=false;
 }
 decode.decode(new EncodedVideoChunk({type:key?'key':'delta',timestamp:ts,data}));
 }catch{noDecoder()}
}
async function report(){
 if(!pc||ch?.readyState!=='open')return;
 if(performance.now()-lastPong>8500){end("The laptop stopped responding. Check Wi-Fi and reconnect.");return} const current=pc;
 try{
 const all=await current.getStats();if(pc!==current)return;
 let r={};all.forEach(s=>{if(s.type==='inbound-rtp'&&s.kind==='video')r=s});
 const raw=stats.transport==='frames';
 const now={time:performance.now(),n:raw?decoded:(r.framesRendered??(shown||r.framesDecoded||0)),lost:r.packetsLost||0,got:r.packetsReceived||0,dropped:r.framesDropped||0,bytes:r.bytesReceived||0};
 const last=previous;previous=now;
 if(last){
 const dt=(now.time-last.time)/1000,delta=now.n-last.n,lost=Math.max(0,now.lost-last.lost),drops=now.dropped-last.dropped;
 const fps=Math.max(0,Math.round(delta/dt)),actualMbps=raw?stats.actualMbps:(now.bytes-last.bytes)*8/1e6/dt;
 const loss=lost/Math.max(1,now.got-last.got+lost);
 send({t:'feedback',fps,actualMbps,loss,rtt:ping||undefined,dropped:Math.max(0,drops)/Math.max(1,delta+drops)});
 $('stats').textContent=(stats.width?stats.width+' × '+stats.height+' · ':'')+fps+' FPS · '+(ping?Math.round(ping)+' ms control RTT':'measuring');
 $('details').textContent=[stats.encoder,stats.codec?.toUpperCase(),raw?'WebCodecs':'WebRTC video',(actualMbps||0).toFixed(1)+' Mbps',stats.limited?'Receiver limit':''].filter(Boolean).join(' · ');
 }
 send({t:'ping',id:performance.now()});
 }catch{}
}
function message(e){
 const m=JSON.parse(e.data);
 switch(m.t){
 case 'error':toast(m.message||'Action unavailable');break;
 case 'latency':testMode(m.active);break; case 'wake':toast('Display wake requested');break; case 'pong':lastPong=performance.now();ping=performance.now()-m.id;break;
 case 'clipboard':$('clip').value=m.text;toast('Laptop text loaded');break;
 case 'confirm':if(confirm('Confirm '+m.action+' on the laptop? You will lose this connection.'))send({t:'system',action:m.action,nonce:m.nonce,confirm:true});break;
 case 'dark':$('dark').classList.toggle('chosen',m.on);break;
 case 'audio':$('audio').classList.toggle('chosen',m.enabled);break;
 case 'stream':case 'stats':
 if(stats.transport!==m.transport)previous=null;
 stats=m;
 if(m.transport==='rtp'){show('canvas',false);show('video',true);if(decode)resetDecoder()}
 break;
 }
}
async function connect(grant){
 show('lobby',false);show('session',true);show('loading',true);show('video',true);show('canvas',false);
 $('loading').textContent='Connecting securely…';layout();
 previous=null;stats={};ping=0;decoded=shown=0;started=false;
 webcodecs=typeof VideoDecoder==='function'&&typeof EncodedVideoChunk==='function';
 const p=pc=new RTCPeerConnection({iceServers:[],bundlePolicy:'max-bundle'});
 timer=setTimeout(()=>end('No video yet. Verify Windows is unlocked and this network allows devices to communicate.'),20000);
 p.ontrack=e=>{
 if(pc!==p)return;
 const audio=e.track.kind==='audio';const el=audio?sound:video;
 el.srcObject=new MediaStream([e.track]);
 if(!audio){if('jitterBufferTarget' in e.receiver)try{e.receiver.jitterBufferTarget=0}catch{}
 el.play().catch(()=>{});playback()}
 };
 p.onconnectionstatechange=()=>{if(pc===p&&['failed','closed'].includes(p.connectionState))end('Connection ended. Check Wi-Fi and reconnect.')};
 p.addTransceiver('video',{direction:'recvonly'});p.addTransceiver('audio',{direction:'recvonly'});
 ch=p.createDataChannel('control');
 frames=p.createDataChannel('frames');frames.binaryType='arraybuffer';frames.onmessage=receiveFrame;
 ch.onmessage=message;
 ch.onopen=()=>{lastPong=performance.now();config();send({t:'ping',id:performance.now()});feedback=setInterval(report,1000);$('loading').textContent='Starting video…'};
 ch.onclose=()=>{if(p===pc)end('Session ended on the laptop.')};
 await p.setLocalDescription(await p.createOffer());
 const remote=await api('offer',{grant,sdp:p.localDescription.sdp});if(p!==pc)return;
 await p.setRemoteDescription(remote);
}
function end(reason=''){
 testMode(false);clearMods();clearTimeout(timer);clearInterval(feedback);
 if(ch?.readyState==='open'){send({t:'release'});send({t:'bye'})}
 const p=pc;pc=null;ch=null;frames=null;p?.close();
 if(frameMonitor!=null)video.cancelVideoFrameCallback?.(frameMonitor);
 resetDecoder();video.srcObject=null;sound.srcObject=null;ctx.clearRect(0,0,canvas.width,canvas.height);
 for(const id of ['session','panel','keypad','toast'])show(id,false);
 for(const id of ['dark','audio'])$(id).classList.remove('chosen');
 $('clip').value='';$('type').value='';show('lobby',true);$('reason').textContent=reason;$('connect').disabled=false;
 resetTouch();fit();
}
window.addEventListener('pagehide',()=>{if(pc)end()});
document.addEventListener('visibilitychange',()=>{if(document.hidden&&pc)end('Disconnected when Chrome went into the background.')});
$('end').onclick=()=>end();$('quality').onchange=$('codec').onchange=config;
$('more').onclick=()=>show('panel',true);$('close').onclick=()=>show('panel',false);
$('audio').onclick=async()=>{
 const enabled=!$('audio').classList.contains('chosen');
 if(enabled){sound.muted=false;sound.play().catch(()=>toast('Tap audio again to allow playback'))}
 else sound.pause();
 send({t:'audio',enabled});
};
$('dark').onclick=()=>send({t:'dark',on:!$('dark').classList.contains('chosen')});
$('brightness').onchange=e=>send({t:'brightness',value:+e.target.value});
$('getclip').onclick=()=>send({t:'clipboard'});
$('putclip').onclick=()=>send({t:'clipboard',text:$('clip').value});
$('copyclip').onclick=async()=>{try{await navigator.clipboard.writeText($('clip').value);toast('Copied on phone')}catch{toast('Select the text to copy it manually.')}};
function buttons(where,entries,handler){for(const [name,k] of Object.entries(entries)){
 const b=document.createElement('button');b.textContent=name;b.onclick=()=>handler(k,b);$(where).append(b);
}}
buttons('media',{Previous:'prev','Play / pause':'play',Next:'next','Vol −':'down','Vol +':'up',Mute:'mute'},action=>send({t:'media',action}));
buttons('apps',{Browser:'browser',Files:'explorer',Notepad:'notepad',Calculator:'calculator'},app=>{send({t:'launch',app});show('panel',false)});
buttons('power',{Lock:'lock',Sleep:'sleep',Restart:'restart','Shut down':'shutdown'},action=>{
 if(action==='lock'){if(confirm('Lock Windows and end remote access?'))send({t:'system',action,confirm:true})}
 else send({t:'system',action})
});

// Coordinates are always relative to the transformed desktop, never to letterbox bars.
const glass=$('glass'),screenBox=$('screen');
let scale=1,x=0,y=0,relative=false,drag=false,held=false,hold,gesture;
const pointers=new Map();
const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));
function layout(){
 if(!pc&&$('session').hidden)return;
 const w=Math.min(glass.clientWidth,glass.clientHeight*1.6);
 screenBox.style.width=w+'px';screenBox.style.height=w/1.6+'px';
 const maxX=Math.max(0,(w*scale-glass.clientWidth)/2),maxY=Math.max(0,(w*scale/1.6-glass.clientHeight)/2);
 x=clamp(x,-maxX,maxX);y=clamp(y,-maxY,maxY);
 screenBox.style.transform='translate('+x+'px,'+y+'px) scale('+scale+')';
}
function fit(){scale=1;x=y=0;layout()}
function position(p){
 const r=screenBox.getBoundingClientRect();const px=(p.x-r.left)/r.width,py=(p.y-r.top)/r.height;
 if(!held&&(px<0||py<0||px>1||py>1))return false;
 send({t:'point',x:clamp(px,0,1),y:clamp(py,0,1)});return true;
}
function click(button='left'){send({t:'button',button,down:true});send({t:'button',button,down:false})}
function resetTouch(){
 clearTimeout(hold);if(held)send({t:'button',button:'left',down:false});held=false;
 pointers.clear();gesture=null;drag=false;$('drag').classList.remove('chosen');
}
function distance(){
 const [a,b]=pointers.values();return {d:Math.hypot(a.x-b.x,a.y-b.y),x:(a.x+b.x)/2,y:(a.y+b.y)/2};
}
glass.addEventListener('pointerdown',e=>{
 if(!started)return;e.preventDefault();glass.setPointerCapture(e.pointerId);
 const p={x:e.clientX,y:e.clientY};pointers.set(e.pointerId,p);
 clearTimeout(hold);
 if(pointers.size===2){if(held){send({t:'button',button:'left',down:false});held=false}
 gesture={two:true,...distance()};return}
 if(pointers.size>2)return;
 gesture={origin:p,moved:false,fired:false};
 if(drag){
 if(!relative&&!position(p))return resetTouch();
 held=true;send({t:'button',button:'left',down:true});
 }else hold=setTimeout(()=>{if(gesture&&!gesture.moved&&!gesture.two){gesture.fired=true;if(relative||position(p))click('right')}},500);
});
glass.addEventListener('pointermove',e=>{
 const old=pointers.get(e.pointerId);if(!old||!gesture)return;
 const p={x:e.clientX,y:e.clientY};pointers.set(e.pointerId,p);
 if(pointers.size===2&&gesture.two){
 const q=distance(),ratio=q.d/Math.max(1,gesture.d);
 if(Math.abs(1-ratio)>.008||scale>1.01){
 const r=glass.getBoundingClientRect(),cx=gesture.x-r.left-r.width/2,cy=gesture.y-r.top-r.height/2;
 const next=clamp(scale*ratio,1,5);
 x=cx-(cx-x)*next/scale+q.x-gesture.x;y=cy-(cy-y)*next/scale+q.y-gesture.y;scale=next;layout();
 }else send({t:'wheel',dx:(gesture.x-q.x)/46,dy:(q.y-gesture.y)/46});
 gesture={...q,two:true};return
 }
 if(gesture.two||pointers.size>1)return;
 if(Math.hypot(p.x-gesture.origin.x,p.y-gesture.origin.y)>5){gesture.moved=true;clearTimeout(hold)}
 if(relative)send({t:'move',dx:(p.x-old.x)*2.4,dy:(p.y-old.y)*2.4});
 else if(held||gesture.moved)position(p);
});
glass.addEventListener('pointerup',e=>{
 if(!gesture||!pointers.has(e.pointerId))return;
 clearTimeout(hold);pointers.delete(e.pointerId);
 if(!gesture.two&&!gesture.moved&&!gesture.fired&&!held&&(relative||position({x:e.clientX,y:e.clientY})))click(e.button===2?'right':'left');
 if(!pointers.size)resetTouch();
});
glass.addEventListener('pointercancel',resetTouch);
glass.addEventListener('contextmenu',e=>e.preventDefault());
glass.addEventListener('wheel',e=>{e.preventDefault();send({t:'wheel',dy:-e.deltaY/100,dx:e.deltaX/100})},{passive:false});
$('mode').onclick=()=>{resetTouch();relative=!relative;$('mode').textContent=relative?'Pad':'Touch';$('mode').classList.toggle('chosen',relative);toast(relative?'Trackpad · Swipe to move':'Touch · Tap where you want to click')};
$('drag').onclick=()=>{drag=!drag;$('drag').classList.toggle('chosen',drag);if(drag)toast('Drag with your next swipe')};
$('fit').onclick=fit;$('right').onclick=()=>{click('right');show('panel',false)};
window.addEventListener('resize',layout);
function viewport(){
 const vv=window.visualViewport;
 if(vv){$('session').style.height=vv.height+'px';$('session').style.top=vv.offsetTop+'px'}
 layout();
}
window.visualViewport?.addEventListener('resize',viewport);
window.visualViewport?.addEventListener('scroll',viewport);
const field=$('type'),mods=new Map();
const key=(code,down)=>send({t:'key',code,down});
function clearMods(){for(const [k,b] of mods){key(k,false);b.classList.remove('chosen')}mods.clear()}
function press(code){key(code,true);key(code,false);clearMods()}
buttons('shortcuts',{Ctrl:'ControlLeft',Alt:'AltLeft',Shift:'ShiftLeft',Win:'MetaLeft',Esc:'Escape',Tab:'Tab','⌫':'Backspace',Del:'Delete','←':'ArrowLeft','↑':'ArrowUp','↓':'ArrowDown','→':'ArrowRight',Space:'Space'},(k,b)=>{
 if(k.endsWith('Left')&&k!=='ArrowLeft'){
 if(mods.has(k)){key(k,false);mods.delete(k)}else{key(k,true);mods.set(k,b)}b.classList.toggle('chosen',mods.has(k))
 }else press(k);
 field.focus();
});
function inputText(text){
 if(!text)return;
 if(mods.size&&/^[a-zA-Z0-9]$/.test(text)){press((/\d/.test(text)?'Digit':'Key')+text.toUpperCase());return}
 clearMods();send({t:'text',text});
}
$('keyboard').onclick=()=>{show('keypad',true);field.focus()};
$('closekeys').onclick=()=>{clearMods();field.blur();show('keypad',false)};
$('enter').onclick=()=>{press('Enter');field.focus()};
field.addEventListener('keydown',e=>{
 if(e.isComposing)return;
 if(['Backspace','Enter','Escape','Tab','ArrowLeft','ArrowRight','ArrowUp','ArrowDown','Delete'].includes(e.key)){e.preventDefault();press(e.key)}
});
field.addEventListener('beforeinput',e=>{
 if(e.inputType==='deleteContentBackward'){e.preventDefault();press('Backspace')}
});
field.addEventListener('compositionend',()=>{inputText(field.value);field.value=''});
field.addEventListener('input',e=>{if(!e.isComposing){inputText(field.value);field.value=''}});
window.addEventListener('blur',()=>{clearMods();resetTouch();send({t:'release'})});
window.addEventListener('keydown',e=>{
 if(!pc||!$('panel').hidden||!$('keypad').hidden||!e.code||e.metaKey&&e.code==='KeyL')return;
 e.preventDefault();key(e.code,true);
});
window.addEventListener('keyup',e=>{if(pc&&$('panel').hidden&&$('keypad').hidden&&e.code){e.preventDefault();key(e.code,false)}});

$('wake').onclick=()=>send({t:'wake'});
function testMode(active){
 clearTimeout(testTimer);
 show('testbar',active);show('dock',!active);
 glass.style.pointerEvents=active?'none':'';
 if(active){
 fit();show('panel',false);
 testTimer=setTimeout(()=>{send({t:'latency',action:'end'});testMode(false)},88000);
 }
}
$('latency').onclick=()=>send({t:'latency',action:'begin'});
$('sample').onpointerdown=e=>{
 e.preventDefault();send({t:'latency',action:'toggle'});
 $('sample').classList.toggle('active');
};
$('finish').onclick=()=>{send({t:'latency',action:'end'});testMode(false)};
