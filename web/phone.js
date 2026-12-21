'use strict';
const $=id=>document.getElementById(id), show=(id,b)=>$(id).hidden=!b;
const b64=buf=>btoa(String.fromCharCode(...new Uint8Array(buf))).replace(/\+/g,'-').replace(/\//g,'_').replace(/=+$/,'');
const bytes=s=>Uint8Array.from(atob(s.replace(/-/g,'+').replace(/_/g,'/')),c=>c.charCodeAt(0));
const pair=new URLSearchParams(location.hash.slice(1)).get('pair');
history.replaceState(null,'','/');
let binding,checkTimer,ready=null,approval=null,flow=null;
// One owner for all activity from a tap. Dropped promises must never advance
// to the next request or end a newer connection, even if iOS ignores abort.
function cancelFlow(){
 const old=flow;flow=null;clearTimeout(checkTimer);
 if(old){clearTimeout(old.timer);old.controller.abort()}
}
function watch(a,ms,reason){
 clearTimeout(a.timer);a.until=Date.now()+ms;a.reason=reason;
 a.timer=setTimeout(()=>{if(flow===a)end(reason)},ms);
}
function beginFlow(ms,reason){
 cancelFlow();
 const a=flow={controller:new AbortController()};
 watch(a,ms,reason);return a;
}
function requireActive(a){
 if(flow!==a||document.hidden)throw Error('Interrupted. Tap to try again.');
 if(Date.now()>=a.until)throw Error(a.reason);
}
async function api(name,data={},a){
 if(a)requireActive(a);
 const req=new AbortController(),abort=()=>req.abort();
 const timeout=setTimeout(abort,name==='paired'?3000:16000);
 a?.controller.signal.addEventListener('abort',abort);
 try{
  const res=await fetch('/api/'+name,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({binding,...data}),signal:req.signal,cache:'no-store',redirect:'error'});
  if(!res.ok){
   const reply=await res.json().catch(()=>null);
   throw Object.assign(Error(reply?.error||'The laptop did not accept the request.'),{status:res.status});
  }
  return await res.json();
 }finally{
  clearTimeout(timeout);a?.controller.signal.removeEventListener('abort',abort);
 }
}
async function verify(create,a){
 const {id,options}=await api(create?'register':'login',{pair: create?pair:undefined},a);
 requireActive(a);
 options.challenge=bytes(options.challenge);
 if(options.user)options.user.id=bytes(options.user.id);
 for(const desc of options.allowCredentials||options.excludeCredentials||[])desc.id=bytes(desc.id);
 // A native passkey sheet can briefly hide Chrome. Only that step may
 // survive visibility changes. Never submit a response from a hidden tab.
 watch(a,70000,'Passkey verification timed out. Try again.');
 a.prompt=true;
 const cred=await navigator.credentials[create?'create':'get']({publicKey:options,signal:a.controller.signal});
 const until=Date.now()+1000;
 while(flow===a&&document.hidden&&Date.now()<until)await new Promise(resolve=>setTimeout(resolve,50));
 requireActive(a);
 if(Date.now()>=until)throw Error('Passkey interrupted. Tap to try again.');
 a.prompt=false;$('connect').disabled=true;
 const r=cred.response, response={id:b64(cred.rawId),clientDataJSON:b64(r.clientDataJSON)};
 if(create)Object.assign(response,{attestationObject:b64(r.attestationObject),transports:r.getTransports?.()||[]});
 else Object.assign(response,{authenticatorData:b64(r.authenticatorData),signature:b64(r.signature),userHandle:r.userHandle?b64(r.userHandle):null});
 watch(a,18000,'Verification timed out. Try again.');
 return api('finish',{id,response},a);
}
function present(a,b,button){
 $('heading').textContent=a;$('help').textContent=b;$('connect').textContent=button||'Connect';show('connect',!!button);$('connect').disabled=!button;
}
function showLobby(){
 show('session',false);show('lobby',true);
 if(ready)present('Your laptop','Unlock your desktop stream with your passkey.','Connect');
 else if(approval)present(approval.code,'Match this code in Luma Desk and approve the request on your laptop.','Check again');
 else if(ready===null)present('Your laptop','Check your connection to the laptop.','Try again');
 else if(pair)present('Pair your iPhone','Create a passkey, then match the code on your laptop.','Pair iPhone');
 else present('Pair this browser','Open Luma Desk on your laptop and scan its pairing code in Chrome.','Check again');
}
function failure(e){
 if(e.name==='NotAllowedError')return 'Passkey verification was cancelled or unavailable.';
 if(e.name==='TimeoutError'||e.name==='AbortError')return 'The request timed out. Check Wi-Fi and try again.';
 return e.message||'Could not reach the laptop. Check Wi-Fi and try again.';
}
async function check(){
 if(flow||pc||document.hidden)return;
 const a=beginFlow(12000,'The laptop did not respond. Check Wi-Fi and try again.');
 $('connect').disabled=true;
 try{
  if(!isSecureContext||!window.PublicKeyCredential)throw Error('Use the trusted HTTPS address in Chrome to enable passkeys.');
  binding=localStorage.getItem('device')||b64(crypto.getRandomValues(new Uint8Array(32)));
  localStorage.setItem('device',binding);
  // Wi-Fi may need a moment to recover. Only this read-only probe is safe to repeat.
  for(let n=0;;n++){
   try{
    const status=await api('paired',{},a);
    requireActive(a);ready=status.paired===true;break;
   }catch(e){
    if(flow!==a)return;
    if(n>=2||!(e.name==='TypeError'||e.name==='TimeoutError'||e.name==='AbortError'||e.status>=500||e.status===408))throw e;
    await new Promise(resolve=>setTimeout(resolve,350*(n+1)));
   }
  }
  if(ready)approval=null;
  $('reason').textContent='';
 }catch(e){
  if(flow!==a)return;
  ready=null;$('reason').textContent=failure(e);
 }
 if(flow!==a)return;
 cancelFlow();
 if(approval&&Date.now()>=approval.until){
  approval=null;ready=null;$('reason').textContent='Pairing expired. Open a fresh code on the laptop.';
 }
 showLobby();
 if(approval)checkTimer=setTimeout(check,2000);
}
$('connect').onclick=async()=>{
 if(document.hidden||pc||$('lobby').hidden)return;
 if(flow&&!(flow.prompt&&flow.interrupted))return;
 $('reason').textContent='';
 if(approval||ready===null||(!ready&&!pair))return check();
 $('connect').disabled=true;
 const a=beginFlow(18000,'The laptop did not respond. Check Wi-Fi and try again.');
 try{
  const r=await verify(!ready,a);
  requireActive(a);
  if(!ready){
   approval={code:r.code,until:Date.now()+120000};cancelFlow();showLobby();check();return;
  }
  await connect(r.grant,a);
 }catch(e){if(flow===a)end(failure(e))}
};

let pc,ch,frames,feedback,toastTimer,ping=0,stats={},previous,shown=0,decoded=0,decode,parts=[],length=0,webcodecs=false,waiting=true,codecId='',started=false;
const video=$('video'),canvas=$('canvas'),sound=$('sound'),ctx=canvas.getContext('2d',{alpha:false,desynchronized:true});
const send=m=>{try{if(ch?.readyState==='open')ch.send(JSON.stringify(m))}catch{/* transport already closing */}};
const toast=text=>{clearTimeout(toastTimer);$('toast').textContent=text;show('toast',true);toastTimer=setTimeout(()=>show('toast',false),3600)};
const config=()=>send({t:'quality',mode:$('quality').value,codec:$('codec').value,webcodecs});
let frameMonitor,lastPong=0,lastSeen=0,testTimer;
// performance.now() can pause while iOS sleeps.
function markPong(){lastPong=performance.now();lastSeen=Date.now()}
function stalePong(){return lastSeen!==0&&(performance.now()-lastPong>8500||Date.now()-lastSeen>8500)}
function sessionReady(){
 if(!started||ch?.readyState!=='open'||!flow)return;
 clearTimeout(flow.timer);flow.until=Infinity;show('loading',false);
}
function first(){
 if(started||!pc)return;
 started=true;sessionReady();layout();
}
let rawBytes=0,rawDrops=0,stamp=null,epoch=0,sample={};
function playback(){
 const current=pc;
 if(video.requestVideoFrameCallback){
  const callback=(_now,meta)=>{
   if(pc!==current)return;
   if(stats.transport!=='frames'){shown=meta.presentedFrames;first()}
   frameMonitor=video.requestVideoFrameCallback(callback);
  };
  frameMonitor=video.requestVideoFrameCallback(callback);
 }else video.onplaying=()=>{if(pc===current&&stats.transport!=='frames')first()};
}
function noDecoder(){
 if(!webcodecs)return;
 webcodecs=false;resetDecoder();config();toast('Switching to the browser’s video track');
}
function resetDecoder(){
 const old=decode;decode=null;waiting=true;parts=[];length=0;codecId='';stamp=null;
 if(old&&old.state!=='closed')old.close();
}
function receiveFrame(event){
 if(!webcodecs||stats.transport!=='frames')return;
 try{
  const a=new Uint8Array(event.data),f=a[0],ts=new DataView(event.data).getUint32(1)*1000;
  rawBytes+=a.length-5; // Exclude the per-chunk framing header, even for discarded video.
  if(f&1){
   if(parts.length){rawDrops++;waiting=true}
   parts=[];length=0;stamp=ts;
  }
  if(stamp!==ts){waiting=true;if(f&2)rawDrops++;return}
  if((length+=a.length-5)>4194304)throw Error('Frame too large');
  parts.push(a.subarray(5));if(!(f&2))return;
  const key=!!(f&4),chunks=parts;
  parts=[];stamp=null;
  if(!key&&(waiting||!decode||decode.decodeQueueSize>3)){rawDrops++;waiting=true;return}
  const data=new Uint8Array(length);let offset=0;
  for(const p of chunks){data.set(p,offset);offset+=p.length}
  if(key){
   const i=data.findIndex((b,j)=>b===1&&data[j-1]===0&&data[j-2]===0&&(data[j+1]&31)===7);
   if(i<0){rawDrops++;waiting=true;return}
   const codec='avc1.'+[...data.slice(i+2,i+5)].map(b=>b.toString(16).padStart(2,'0')).join('');
   if(!decode||codec!==codecId){
    resetDecoder();codecId=codec;
    const decoder=new VideoDecoder({
     output:frame=>{
      try{
       if(decoder!==decode||stats.transport!=='frames')return;
       if(canvas.width!==frame.displayWidth||canvas.height!==frame.displayHeight){
        canvas.width=frame.displayWidth;canvas.height=frame.displayHeight;
       }
       ctx.drawImage(frame,0,0);decoded++;
       if(canvas.hidden){show('canvas',true);show('video',false)}
       first();
      }finally{frame.close()}
     },
     error:()=>{if(decoder===decode)noDecoder()}
    });
    decode=decoder;
    decode.configure({codec,optimizeForLatency:true,hardwareAcceleration:'prefer-hardware'});
   }
   waiting=false;
  }
  decode.decode(new EncodedVideoChunk({type:key?'key':'delta',timestamp:ts,data}));
 }catch{noDecoder()}
}
const format=(v,digits=0,unit='')=>Number.isFinite(v)?v.toFixed(digits)+unit:'—';
function renderMetrics(){
 const raw=stats.transport==='frames';
 const size=stats.width?stats.width+' × '+stats.height:'';
 $('stats').textContent=[size,format(sample.submitted??sample.fps,0,' FPS'),format(ping||null,0,' ms RTT')].filter(Boolean).join(' · ');
 $('details').textContent=[stats.encoder,stats.codec?.toUpperCase(),raw?'WebCodecs':'WebRTC video',format(sample.actualMbps,1,' Mbps received'),stats.limited?'Receiver limit':''].filter(Boolean).join(' · ');
 if($('panel').hidden||!$('performance').open)return;
 const values={
  hostFps:format(stats.fps),phoneFps:format(sample.fps),
  submittedFps:format(sample.submitted,0,' FPS'),
  hostRate:format(stats.actualMbps,1),phoneRate:format(sample.actualMbps,1),
  phoneMetric:'Phone · '+(sample.counter||'decoded'),controlRtt:format(ping||null,0,' ms'),
  dropLabel:raw?'Frames skipped':'Frame drops',frameDrops:format(sample.drops),
  packetLoss:format(sample.loss*100,2,'%'),jitter:format(sample.jitter,1,' ms'),
  audioLabel:audioRoute==='sync'?'Audio clock':'Audio buffer',
  audioBuffer:audioRoute==='sync'?(syncPlayer?.timing==='timestamp'?'Device':'Estimated'):format(sample.audioBuffer,1,' ms'),
  decodeTime:format(sample.decode,1,' ms'),queueLabel:raw?'Decode queue':'Jitter buffer',
  queueDepth:raw?format(sample.queue,0,' frames'):format(sample.buffer,1,' ms'),
  metricNote:raw?'Video rates and skips cover the last second. Queue counts pending decode requests. A dash means unavailable.':
    'Submitted counts frames the browser sent for display in the last second. Decode and buffer times are per-frame averages. A dash means unavailable.'
 };
 for(const [id,value] of Object.entries(values))if($(id).textContent!==value)$(id).textContent=value;
}
$('performance').ontoggle=renderMetrics;
function resetMetrics(){
 previous=null;sample={};epoch++;
 renderMetrics();
}
function delta(value,last){
 if(Number.isFinite(value)&&Number.isFinite(last)&&value>=last)return value-last;
}
function averageMs(total,last,count){
 if(count>0)return 1000*delta(total,last)/count;
}
async function report(){
 if(!pc)return;
 if(ch?.readyState!=='open'||stalePong()){end("The laptop stopped responding. Check Wi-Fi and reconnect.");return}
 const current=pc,generation=epoch,raw=stats.transport==='frames';
 send({t:'ping',id:performance.now()});
 if(!stats.transport)return;
 try{
  let r={},a={};
  if(!raw||audioRoute!=='laptop'){
   const all=await current.getStats();
   if(pc!==current||generation!==epoch||ch?.readyState!=='open')return;
   all.forEach(s=>{
    if(s.type!=='inbound-rtp')return;
    const kind=s.kind||s.mediaType;
    if(!raw&&kind==='video')r=s;
    if(kind==='audio')a=s;
   });
  }
  const counter=raw||Number.isFinite(r.framesDecoded)?'decoded':
    Number.isFinite(r.framesRendered)?'rendered':'submitted';
  const n=raw?decoded:(r.framesDecoded??r.framesRendered??(video.requestVideoFrameCallback?shown:undefined));
  const now={time:performance.now(),id:r.id,n,counter,lost:r.packetsLost,got:r.packetsReceived,
   sync:syncPlayer?.metrics(),
   shown:!raw&&video.requestVideoFrameCallback?shown:undefined,
   dropped:raw?rawDrops:r.framesDropped,bytes:raw?rawBytes:r.bytesReceived,
   audioTime:a.jitterBufferDelay,audioCount:a.jitterBufferEmittedCount,
   decoded:r.framesDecoded,decodeTime:r.totalDecodeTime,bufferTime:r.jitterBufferDelay,emitted:r.jitterBufferEmittedCount};
  const last=previous;previous=now;
  if(!last||now.id!==last.id||counter!==last.counter){sample={};renderMetrics();return}
  const dt=(now.time-last.time)/1000;
  if(dt<=0)return;
  const count=delta(n,last.n),drops=delta(now.dropped,last.dropped);
  const lost=Math.max(0,now.lost-last.lost),got=delta(now.got,last.got);
  const loss=lost/Math.max(1,got+lost),dropped=drops/Math.max(1,count+drops);
  const fps=Math.round(count/dt),actualMbps=delta(now.bytes,last.bytes)*8/1e6/dt;
  const submitted=Math.round(delta(now.shown,last.shown)/dt);
  sample={fps,counter,submitted:Number.isFinite(submitted)?submitted:undefined,actualMbps,drops,loss,jitter:r.jitter*1000,queue:decode?.decodeQueueSize,
   audioBuffer:audioRoute==='laptop'?undefined:averageMs(now.audioTime,last.audioTime,delta(now.audioCount,last.audioCount)),
   decode:averageMs(now.decodeTime,last.decodeTime,delta(now.decoded,last.decoded)),
   buffer:averageMs(now.bufferTime,last.bufferTime,delta(now.emitted,last.emitted))};
  const message={t:'feedback',rtt:ping||undefined};
  if(now.sync?.generation!=null&&now.sync.generation===last.sync?.generation){
   const count=delta(now.sync.received,last.sync.received);
   const gaps=['missing','late','rejected','dropped'].reduce((s,k)=>s+delta(now.sync[k],last.sync[k]),0);
   if(count>20&&Number.isFinite(gaps))message.audioGaps=Math.min(1,gaps/count);
  }
  for(const [name,value] of Object.entries({fps,submitted,actualMbps,loss,dropped}))if(Number.isFinite(value))message[name]=value;
  send(message);renderMetrics();
 }catch{} // A transient stats failure must not stop the control heartbeat.
}
function message(e){
 const m=JSON.parse(e.data);
 switch(m.t){
 case 'error':if(request)finishRequest();toast(m.message||'Action unavailable');break;
 case 'cursor':followCursor(m);break;
 case 'windowRect':if(request==='focusWindow')frameWindow(m);break;
 case 'windowVideo':setWindowVideo(m.on===true);break;
 case 'latency':testMode(m.active);break; case 'wake':toast('Display wake requested');break; case 'pong':markPong();ping=performance.now()-m.id;break;
 case 'clipboard':$('clip').value=m.text;toast('Laptop text loaded');break;
 case 'confirm':if(confirm('Confirm '+m.action+' on the laptop? You will lose this connection.'))send({t:'system',action:m.action,nonce:m.nonce,confirm:true});break;
 case 'dark':$('dark').classList.toggle('chosen',m.on);break;
 case 'syncPong':syncPlayer?.pong(m);break;
 case 'syncStarting':
  if(syncPlayer&&m.generation===audioRequest)$('audioNote').textContent='Opening laptop speakers…';
  break;
 case 'audio':
  if(m.request!=null&&m.request!==audioRequest)break;
  if(m.route==='sync'){
   if(!syncPlayer||m.generation!==audioRequest)break;
   syncPlayer.begin(m.generation);
  }else if(syncPlayer&&m.error)syncError=m.error;
  audioState(m.route,m.enabled);
  if(m.error)toast(m.error);
  break;
 case 'stream':case 'stats':
 {
 const switched=stats.transport!==m.transport;
 if(switched){
  resetDecoder();
  if(m.transport==='rtp'){show('canvas',false);show('video',true)}
 }
 stats=m;
 if(switched||m.t==='stream')resetMetrics();
 }
 break;
 }
}
async function connect(grant,a){
 show('lobby',false);show('session',true);show('loading',true);show('video',true);show('canvas',false);
 $('loading').textContent='Connecting securely…';layout();
 stats={};ping=0;decoded=shown=rawBytes=rawDrops=0;started=false;resetMetrics();
 webcodecs=typeof VideoDecoder==='function'&&typeof EncodedVideoChunk==='function';
 const p=pc=new RTCPeerConnection({iceServers:[],bundlePolicy:'max-bundle'});
 lastSeen=0;
 watch(a,20000,'Connection timed out. Verify Windows is unlocked and this network allows devices to communicate.');
 p.ontrack=e=>{
 if(pc!==p)return;
 const audio=e.track.kind==='audio';const el=audio?sound:video;
 el.srcObject=new MediaStream([e.track]);
 // Ask both receivers for the shortest viable buffer. Browser limits apply.
 if('jitterBufferTarget' in e.receiver)try{e.receiver.jitterBufferTarget=0}catch{}
 else if('playoutDelayHint' in e.receiver)try{e.receiver.playoutDelayHint=0}catch{}
 if(!audio){el.play().catch(()=>{});playback()}
 };
 p.onconnectionstatechange=()=>{if(pc===p&&['failed','closed'].includes(p.connectionState))end('Connection ended. Check Wi-Fi and reconnect.')};
 p.addTransceiver('video',{direction:'recvonly'});p.addTransceiver('audio',{direction:'recvonly'});
 ch=p.createDataChannel('control');
 frames=p.createDataChannel('frames');frames.binaryType='arraybuffer';frames.onmessage=e=>{if(pc===p)receiveFrame(e)};
 syncChannel=p.createDataChannel('sync',{ordered:false,maxRetransmits:0});
 syncChannel.binaryType='arraybuffer';
 syncChannel.onmessage=e=>{if(pc===p)syncPlayer?.packet(e.data)};
 syncChannel.onclose=()=>{if(pc===p&&syncPlayer)syncFailed('Audio link closed. Reconnect to sync.')};
 ch.onmessage=e=>{if(pc===p)message(e)};
 ch.onopen=()=>{if(pc!==p)return;markPong();config();send({t:'ping',id:performance.now()});feedback=setInterval(()=>{if(pc===p)report()},1000);$('loading').textContent='Starting video…';sessionReady()};
 ch.onclose=()=>{if(p===pc)end('Session ended on the laptop.')};
 const offer=await p.createOffer();requireActive(a);
 await p.setLocalDescription(offer);requireActive(a);
 const remote=await api('offer',{grant,sdp:p.localDescription.sdp},a);requireActive(a);
 await p.setRemoteDescription(remote);
}
// Closing a frozen transport can throw even when it still reports "open".
// Never make restoring the lobby or stopping other media depend on one API.
function cleanup(fn){try{fn()}catch{}}
function end(reason=''){
 cancelFlow();clearInterval(feedback);clearTimeout(toastTimer);
 const p=pc;pc=null;
 send({t:'release'});send({t:'bye'});
 ch=frames=syncChannel=null;
 showLobby();$('reason').textContent=reason;
 for(const id of ['panel','keypad','toast'])show(id,false);
 $('dark').classList.remove('chosen');
 $('clip').value='';$('type').value='';
 cleanup(()=>p?.close());
 cleanup(()=>{if(frameMonitor!=null)video.cancelVideoFrameCallback?.(frameMonitor)});
 frameMonitor=null;video.onplaying=null;
 syncError='';started=false;
 cleanup(()=>audioState('laptop',false));
 cleanup(()=>{sound.srcObject=null});
 cleanup(()=>{video.srcObject=null});
 cleanup(resetDecoder);
 cleanup(()=>ctx.clearRect(0,0,canvas.width,canvas.height));
 cleanup(clearMods);cleanup(()=>testMode(false));cleanup(()=>setWindowVideo(false));
}
const backgroundReason='Disconnected when Chrome went into the background.';
function background(leaving){
 if(!leaving&&flow?.prompt){flow.interrupted=true;return}
 clearTimeout(checkTimer);
 if(pc||flow)end(pc?backgroundReason:'Interrupted. Tap to try again.');
}
function foreground(restored=false){
 // A suspended page can return with its old JS objects and no hide event.
 if(restored&&(pc||flow))end(backgroundReason);
 if(document.hidden)return;
 if(flow&&Date.now()>=flow.until)end(flow.reason);
 if(pc){
  if(['failed','closed','disconnected'].includes(pc.connectionState)||
      ['failed','closed','disconnected'].includes(pc.iceConnectionState)||
      !ch||['closing','closed'].includes(ch.readyState)||stalePong())
   end('Connection ended. Check Wi-Fi and reconnect.');
  return;
 }
 if(flow){
  // Keep a real native prompt alive, but a fresh tap can supersede one
  // that iOS abandoned without resolving or rejecting its promise.
  if(flow.prompt&&flow.interrupted)showLobby();
  return;
 }
 showLobby();
 if(ready===null||approval)check();
}
window.addEventListener('pagehide',()=>background(true));
window.addEventListener('pageshow',e=>foreground(e.persisted));
window.addEventListener('focus',()=>foreground());
document.addEventListener('freeze',()=>background(true));
document.addEventListener('resume',()=>foreground(true));
document.addEventListener('visibilitychange',()=>document.hidden?background(false):foreground());
$('end').onclick=()=>end();$('quality').onchange=$('codec').onchange=config;
$('more').onclick=()=>{show('panel',true);renderMetrics()};$('close').onclick=()=>show('panel',false);
let audioRoute='laptop',tabLive=false,playAttempt=0;
let syncChannel,syncPlayer,syncError='',audioRequest=0;
const routes=[...document.querySelectorAll('#audioRoutes button')];
// Save only the timing adjustment. Every session starts on Laptop.
try{
 const saved=localStorage.getItem('tabDelayMs');
 if(saved!==null&&Number.isInteger(+saved)&&+saved>=0&&+saved<=500){
  $('syncDelay').value=saved;$('delayValue').textContent=saved+' ms';
 }
}catch{}
function stopSync(){
 const active=syncPlayer;syncPlayer=null;
 active?.stop();
}
function syncFailed(reason){
 routeAudio('laptop',reason);
 toast(reason);
}
async function syncBoth(){
 if(ch?.readyState!=='open'||syncPlayer)return;
 if(syncChannel?.readyState!=='open'||!window.DeskSync)return syncFailed('Automatic sync is unavailable. Reconnect to retry.');
 const request=++audioRequest;
 ++playAttempt; // Ignore delayed play() rejection from the previous route.
 syncError='';show('directAudio',false);
 show('tabSync',false);show('syncSettings',false);
 $('audioNote').textContent='Matching playback clocks…';
 const player=syncPlayer=new DeskSync(send,reason=>{if(syncPlayer===player)syncFailed(reason)});
 try{
  // Unlock Web Audio during the tap, before waiting for the laptop clock.
  await player.start();
  if(syncPlayer!==player)return;
  sound.muted=true;sound.pause();
  send({t:'audio',route:'sync',generation:request,request});
 }catch(e){if(syncPlayer===player)syncFailed(e.message)}
}
function audioState(route,enabled){
 audioRoute=route;tabLive=route==='tab'&&enabled;
 if(route!=='sync')stopSync();
 if(route==='laptop'||route==='sync'){
  playAttempt++;sound.muted=true;sound.pause();
  $('audioBuffer').textContent='—';
 }
 const mode=route==='tab'||route==='sync'?'both':route;
 for(const b of routes){
  const selected=b.dataset.route===mode;
  b.classList.toggle('chosen',selected);b.setAttribute('aria-pressed',String(selected));
 }
 show('directAudio',route==='laptop'&&!!syncError);
 show('tabSync',route==='both'||route==='tab');show('syncSettings',tabLive);
 $('tabSync').textContent=route==='tab'?(tabLive?'Stop tab sync':'Cancel tab sync'):'Sync a Chrome tab';
 $('audioNote').textContent={
  laptop:syncError||'Phone temporarily mutes the laptop. Both automatically syncs playback using VB-CABLE.',
  sync:'Automatic sync is on. Choose Laptop to return Windows audio to your speakers.',
  phone:'Laptop mute requested. If your phone goes silent too, choose Both. Manual volume changes take priority.',
  both:'The phone may play slightly later. For YouTube, sync a Chrome tab to adjust the laptop timing.',
  tab:tabLive?'Playing the selected Chrome tab on both devices. Keep laptop settings open.':
   'Within two minutes, open Luma Desk Switch → Open settings on the laptop. Choose Share tab audio, then your YouTube tab with audio enabled.'
 }[route];
}
function routeAudio(route,error=''){
 if(ch?.readyState!=='open')return;
 if(route!=='laptop'&&!sound.srcObject?.getAudioTracks().length){toast('Reconnect to enable phone audio');return}
 stopSync();syncError=error;
 const attempt=++playAttempt,current=pc;
 if(route==='laptop'){
  sound.muted=true;sound.pause();
 }else{
  // Play inside the user gesture. Waiting for the first packet here would
  // deadlock browsers that resolve play only when audio actually starts.
  sound.muted=false;
  sound.play().catch(()=>{
   if(pc!==current||attempt!==playAttempt)return;
   routeAudio('laptop');toast('Phone playback was blocked. Tap Phone or Both to retry.');
  });
 }
 send({t:'audio',request:++audioRequest,route,delay:Number($('syncDelay').value)});
}
for(const b of routes)b.onclick=b.dataset.route==='both'?syncBoth:()=>routeAudio(b.dataset.route);
$('directAudio').onclick=()=>routeAudio('both');
$('tabSync').onclick=()=>routeAudio(audioRoute==='tab'?'laptop':'tab');
function adjustDelay(step=0){
 const slider=$('syncDelay');
 if(step)slider.value=String(Number(slider.value)+step);
 $('delayValue').textContent=slider.value+' ms';
 if(step)saveDelay();
 if(tabLive)send({t:'audioDelay',delay:Number(slider.value)});
}
function saveDelay(){try{localStorage.setItem('tabDelayMs',$('syncDelay').value)}catch{}}
$('syncDelay').onchange=saveDelay;
$('syncDelay').oninput=()=>adjustDelay();
$('lessDelay').onclick=()=>adjustDelay(-1);
$('moreDelay').onclick=()=>adjustDelay(1);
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
let scale=1,x=0,y=0,relative=false,drag=false,held=false,hold,gesture,panning=false;
const pointers=new Map();
const clamp=(v,min,max)=>Math.min(max,Math.max(min,v));
let windowRect=null,windowVideo=false,follow=true,lastFollow=0,request='',requestTimer;
function layout(){
 if(!pc&&$('session').hidden)return;
 const vw=glass.clientWidth,vh=glass.clientHeight,w=Math.min(vw,vh*1.6),h=w/1.6;
 if(!w||!h)return;
 screenBox.style.width=w+'px';screenBox.style.height=h+'px';
 if(windowRect){
  // Keep the entire rectangle in view on rotation and keyboard resize.
  const r=windowRect;
  scale=clamp(Math.min((vw-12)/(r.w*w),(vh-12)/(r.h*h)),1,5);
  x=(.5-r.x-r.w/2)*w*scale;y=(.5-r.y-r.h/2)*h*scale;
 }
 const maxX=Math.max(0,(w*scale-vw)/2),maxY=Math.max(0,(h*scale-vh)/2);
 x=clamp(x,-maxX,maxX);y=clamp(y,-maxY,maxY);
 screenBox.style.transform='translate('+x+'px,'+y+'px) scale('+scale+')';
 show('pan',scale>1);
 if(scale===1&&panning)setPan(false);
}
function fit(){
 resetTouch();
 if(request==='focusWindow')finishRequest();
 windowRect=null;scale=1;x=y=0;layout();
}
function finishRequest(){
 clearTimeout(requestTimer);request='';
 $('windowVideo').disabled=$('focusWindow').disabled=false;
 $('windowVideo').textContent=windowVideo?'Show desktop':'Stream window';
}
function requestView(kind){
 if(request||ch?.readyState!=='open')return;
 request=kind;
 $('windowVideo').disabled=$('focusWindow').disabled=true;
 if(kind==='windowVideo'){
  $('windowVideo').textContent=windowVideo?'Starting desktop…':'Starting window…';
  send({t:kind,on:!windowVideo});
 }else send({t:kind});
 requestTimer=setTimeout(()=>{
  finishRequest();
  if(kind==='windowVideo')end('Video switch timed out. Reconnect to the desktop.');
  else toast('The active window is unavailable');
 },kind==='windowVideo'?20000:4000);
}
function frameWindow(r){
 finishRequest();
 if(windowVideo||![r.x,r.y,r.w,r.h].every(Number.isFinite)||
    r.x<0||r.y<0||r.w<=0||r.h<=0||r.x+r.w>1.00001||r.y+r.h>1.00001){
  toast('The active window is unavailable');return;
 }
 resetTouch();windowRect=r;show('panel',false);layout();
 toast('Window in view · Fit restores the desktop');
}
function setWindowVideo(on){
 windowVideo=on;finishRequest();resetTouch();fit();
 for(const id of ['viewTools','launchTools','responseTools'])show(id,!on);
 $('windowVideo').classList.toggle('chosen',on);
 $('windowNote').textContent=on?
  'Streaming one window. Keep it in front to use the mouse and keyboard. Audio and system actions still affect Windows. Closing or minimizing this window ends the session.':
  'Shares the active window. Input and audio still affect Windows. Closing or minimizing the window ends the session.';
 if(pc){
  show('panel',false);
  toast(on?'Streaming one window · Audio is system-wide':'Sharing the desktop');
 }
}
function trackPointer(){return relative&&scale>1&&follow&&!windowVideo&&!panning}
function followCursor(m){
 if(!trackPointer()||gesture?.two||![m.x,m.y].every(v=>Number.isFinite(v)&&v>=0&&v<=1))return;
 const vw=glass.clientWidth,vh=glass.clientHeight,w=Math.min(vw,vh*1.6)*scale;
 // Pan only at the edge, using Windows' reported position after pointer acceleration.
 const dx=(m.x-.5)*w,dy=(m.y-.5)*w/1.6;
 const u=clamp(x+dx,-vw*.38,vw*.38)-(x+dx),v=clamp(y+dy,-vh*.38,vh*.38)-(y+dy);
 if((Math.abs(u)>.5&&w>vw)||(Math.abs(v)>.5&&w/1.6>vh)){
  windowRect=null;x+=u;y+=v;layout();
 }
}
$('focusWindow').onclick=()=>requestView('focusWindow');
$('windowVideo').onclick=()=>requestView('windowVideo');
$('follow').onclick=()=>{
 follow=!follow;
 $('follow').classList.toggle('chosen',follow);$('follow').setAttribute('aria-pressed',String(follow));
};
function screenPoint(p,clip=false){
 const r=screenBox.getBoundingClientRect(),px=(p.x-r.left)/r.width,py=(p.y-r.top)/r.height;
 if(!r.width||!r.height||(!clip&&(px<0||py<0||px>1||py>1)))return null;
 return {x:clamp(px,0,1),y:clamp(py,0,1)};
}
function position(p){
 const at=screenPoint(p,held);if(!at)return false;
 send({t:'point',...at});return true;
}
// Only stationary fingers wait briefly for a possible pinch partner.
// The first deliberate movement or lift always goes out in the same event.
function touchContact(g,phase,p){
 clearTimeout(hold);
 if(!g.start)return; // The finger landed in a margin.
 if(!g.live){
  g.live=true;g.at=g.start;send({t:'touch',phase:'down',...g.start});
 }
 if(phase!=='down'){
  if(p&&g.moved)g.at=screenPoint(p,true)||g.at;
  send({t:'touch',phase,...g.at});
 }
 if(phase==='up'){g.live=false;return}
 // Stationary Windows contacts need updates for press and hold.
 hold=setTimeout(()=>{
  if(gesture===g&&g.live)touchContact(g,'move');
 },40);
}
function directContact(g,p,up){
 if(Math.hypot(p.x-g.origin.x,p.y-g.origin.y)>=2.5)g.moved=true;
 if(up||g.moved)touchContact(g,up?'up':'move',p);
}
function click(button='left'){send({t:'button',button,down:true});send({t:'button',button,down:false})}
function setPan(enabled){
 panning=enabled;$('pan').classList.toggle('chosen',enabled);
 $('pan').setAttribute('aria-pressed',String(enabled));
}
let wheelBurst;
function cancelGesture(){
 if(gesture?.live)send({t:'touch',phase:'cancel'});
 if(gesture?.frame!=null)cancelAnimationFrame(gesture.frame);
 clearTimeout(gesture?.stationary);
 clearTimeout(hold);if(held)send({t:'button',button:'left',down:false});held=false;
 gesture=null;wheelBurst=null;drag=false;$('drag').classList.remove('chosen');
}
function resetTouch(){
 cancelGesture();pointers.clear();setPan(false);
}
function distance(){
 const [a,b]=pointers.values();return {a,b,d:Math.hypot(a.x-b.x,a.y-b.y),x:(a.x+b.x)/2,y:(a.y+b.y)/2};
}
function detachFocus(){
 windowRect=null;if(request==='focusWindow')finishRequest();
}
function scrollByTicks(g,dx,dy){
 // Windows accepts 120 units per tick. Carry sub-unit movement across samples.
 const u=(g.rx||0)+dx*120,v=(g.ry||0)+dy*120;
 const h=Math.round(u),w=Math.round(v);
 g.rx=u-h;g.ry=v-w;
 if(!h&&!w)return;
 if(!g.aimed){
  if(!relative&&!position(g.start))return;
  g.aimed=true;
 }
 send({t:'wheel',dx:h/120,dy:w/120});
}
function twoFinger(g,stationary=false){
 if(gesture!==g||pointers.size!==2||g.blocked)return;
 const q=distance(),base=g.start;
 if(!g.kind){
  // Touch events arrive one pointer at a time. A temporarily wider gap
  // during a parallel swipe is not enough to classify it as a pinch.
  const ax=q.a.x-base.a.x,ay=q.a.y-base.a.y,bx=q.b.x-base.b.x,by=q.b.y-base.b.y;
  const a=Math.hypot(ax,ay),b=Math.hypot(bx,by);
  const travel=Math.hypot(q.x-base.x,q.y-base.y),spread=Math.abs(q.d-base.d);
  const both=Math.min(a,b)>=2;
  const parallel=both&&ax*bx+ay*by>.5*a*b;
  if(parallel&&travel>=3){
   g.kind='scroll';
   const dx=Math.abs(q.x-base.x),dy=Math.abs(q.y-base.y);
   g.axis=dy>=1.5*dx?'y':dx>=1.5*dy?'x':'both';
  }
  else if(!parallel&&spread>=clamp(base.d*.05,8,16)&&spread>travel*1.25){
   if(both||stationary&&spread>=18)g.kind='pinch';
   else if(!g.stationary&&spread>=18){
    g.stationary=setTimeout(()=>{g.stationary=null;twoFinger(g,true)},120);
   }
  }
  if(!g.kind)return;
  clearTimeout(g.stationary);
 }
 if(g.kind==='scroll'){
  // A shared midpoint plus an axis lock keeps diagonal jitter out of Windows.
  // A swipe entering from a margin must acquire a real target first.
  if(!relative&&!g.aimed&&!screenPoint(g.start)){
   g.last=q;
   if(!screenPoint(q))return;
   g.start=q;return;
  }
  scrollByTicks(g,g.axis==='y'?0:(g.last.x-q.x)/30,g.axis==='x'?0:(q.y-g.last.y)/30);
  g.last=q;return;
 }
 // Recompute from the original span so a clamp or asynchronous event
 // cannot accumulate scale error. Keep the initial midpoint anchored.
 const next=clamp(g.zoom*q.d/Math.max(1,base.d),1,5);
 detachFocus();
 x=g.cx-(g.cx-g.left)*next/g.zoom;y=g.cy-(g.cy-g.top)*next/g.zoom;
 scale=next;layout();
}
glass.addEventListener('pointerdown',e=>{
 if(!started)return;e.preventDefault();
 try{glass.setPointerCapture(e.pointerId)}catch{} // A cancelled pointer can already be gone.
 const p={x:e.clientX,y:e.clientY};pointers.set(e.pointerId,p);
 clearTimeout(hold);wheelBurst=null;
 if(pointers.size>2||gesture?.blocked){cancelGesture();gesture={two:true,blocked:true};return}
 if(pointers.size===2){
  cancelGesture();
  const start=distance(),r=glass.getBoundingClientRect();
  gesture={two:true,start,last:start,zoom:scale,left:x,top:y,
   cx:start.x-r.left-r.width/2,cy:start.y-r.top-r.height/2};
  return;
 }
 gesture={origin:p,moved:false,fired:false,pan:panning};
 if(panning)return;
 if(!relative&&!drag&&e.pointerType==='touch'){
  const g=gesture;
  g.direct=true;g.start=screenPoint(p);
  if(g.start)hold=setTimeout(()=>{if(gesture===g)touchContact(g,'down')},16);
  return;
 }
 if(drag){
 if(!relative&&!position(p))return resetTouch();
 held=true;send({t:'button',button:'left',down:true});
 }else hold=setTimeout(()=>{if(gesture&&!gesture.moved&&!gesture.two){gesture.fired=true;if(relative||position(p))click('right')}},500);
});
glass.addEventListener('pointermove',e=>{
 const old=pointers.get(e.pointerId);if(!old||!gesture||gesture.blocked)return;
 const p={x:e.clientX,y:e.clientY};pointers.set(e.pointerId,p);
 if(pointers.size===2&&gesture.two){
  const g=gesture;
  // A pair of samples is ready immediately. Fall back to a frame only
  // when the second pointer is stationary or its update never arrives.
  if(g.pending!==undefined&&g.pending!==e.pointerId){
   if(g.frame!=null)cancelAnimationFrame(g.frame);
   g.frame=g.pending=undefined;twoFinger(g);
  }else{
   g.pending=e.pointerId;
   if(g.frame==null)g.frame=requestAnimationFrame(()=>{
    g.frame=undefined;twoFinger(g);
    if(g.kind)g.pending=undefined;
   });
  }
  return;
 }
 if(gesture.two||pointers.size>1)return;
 if(gesture.direct){directContact(gesture,p,false);return}
 if(gesture.pan){detachFocus();x+=p.x-old.x;y+=p.y-old.y;layout();return}
 const from=gesture.moved||held?old:gesture.origin;
 if(Math.hypot(p.x-gesture.origin.x,p.y-gesture.origin.y)>5){gesture.moved=true;clearTimeout(hold)}
 if(!gesture.moved&&!held)return;
 if(relative){
  const time=performance.now(),ask=trackPointer()&&time-lastFollow>=40;
  if(ask)lastFollow=time;
  send({t:'move',dx:(p.x-from.x)*2.4,dy:(p.y-from.y)*2.4,follow:ask||undefined});
 }
 else if(held||gesture.moved)position(p);
});
glass.addEventListener('pointerup',e=>{
 if(!gesture||!pointers.has(e.pointerId))return;
 if(gesture.two){
  if(!gesture.blocked){
   pointers.set(e.pointerId,{x:e.clientX,y:e.clientY});
   twoFinger(gesture);
  }
  pointers.delete(e.pointerId);cancelGesture();
  if(pointers.size)gesture={two:true,blocked:true};
  return;
 }
 clearTimeout(hold);pointers.delete(e.pointerId);
 if(gesture.direct){
  directContact(gesture,{x:e.clientX,y:e.clientY},true);cancelGesture();return;
 }
 const tap=!gesture.pan&&!gesture.moved&&!gesture.fired&&!held&&
  Math.hypot(e.clientX-gesture.origin.x,e.clientY-gesture.origin.y)<=5;
 if(tap&&(relative||position({x:e.clientX,y:e.clientY})))click(e.button===2?'right':'left');
 if(gesture.moved&&trackPointer())send({t:'move',dx:0,dy:0,follow:true});
 cancelGesture();
});
function cancelPointer(e){
 if(!pointers.delete(e.pointerId))return;
 cancelGesture();
 if(pointers.size)gesture={two:true,blocked:true};
}
glass.addEventListener('pointercancel',cancelPointer);
glass.addEventListener('lostpointercapture',cancelPointer);
for(const name of ['gesturestart','gesturechange','gestureend'])
 glass.addEventListener(name,e=>e.preventDefault(),{passive:false});
glass.addEventListener('contextmenu',e=>e.preventDefault());
glass.addEventListener('wheel',e=>{
 e.preventDefault();if(!started||gesture)return;
 const now=performance.now();
 if(!wheelBurst||now-wheelBurst.time>180)wheelBurst={start:{x:e.clientX,y:e.clientY}};
 wheelBurst.time=now;
 const unit=e.deltaMode===1?1/3:e.deltaMode===2?6:1/100;
 scrollByTicks(wheelBurst,e.deltaX*unit,-e.deltaY*unit);
},{passive:false});
$('mode').onclick=()=>{resetTouch();relative=!relative;$('mode').textContent=relative?'Pad':'Touch';$('mode').classList.toggle('chosen',relative);toast(relative?'Trackpad · Swipe to move':'Touch · Tap or swipe with one finger')};
$('drag').onclick=()=>{const next=!drag;resetTouch();drag=next;$('drag').classList.toggle('chosen',drag);if(drag)toast('Drag with your next swipe')};
$('pan').onclick=()=>{
 const next=!panning&&scale>1;resetTouch();setPan(next);
 if(next)toast('Move the view with one finger · Tap Pan again to control');
};
$('fit').onclick=fit;$('right').onclick=()=>{click('right');show('panel',false)};
window.addEventListener('resize',viewport);
function viewport(event){
 // Changes to the coordinate space must not turn a hold into a swipe.
 if(gesture&&event?.type==='resize')resetTouch();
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
window.addEventListener('blur',()=>{
 if(flow?.prompt)flow.interrupted=true;
 cleanup(clearMods);cleanup(resetTouch);send({t:'release'});
});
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

check();
