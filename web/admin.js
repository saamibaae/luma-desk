'use strict';
const $=id=>document.getElementById(id);
const key=location.hash.slice(1)||sessionStorage.getItem('localKey');
if(key)sessionStorage.setItem('localKey',key);
history.replaceState(null,'','/');
let last, poll;
const show=(id,b)=>$(id).hidden=!b;
async function call(path,body={}){
 const res=await fetch('/'+path,{method:'POST',headers:{'Content-Type':'application/json','X-Local-Key':key},body:JSON.stringify(body)});
 const data=await res.json(); if(!res.ok)throw Error(data.error);return data;
}
function warn(t){$('notice').textContent=t;show('notice',!!t)}

// A current, authorized phone session can invite the laptop user to pick
// a tab. Only the laptop's own button can open Chrome's consent picker.
let tabRequest=null,sharing=null;
function tabIdle(text){
 const supported=!!(navigator.mediaDevices?.getDisplayMedia&&window.AudioContext&&window.AudioWorkletNode);
 $('tabStart').disabled=!supported;
 show('tabStart',true);show('tabStop',false);show('tabDelay',false);
 $('tabStatus').textContent=supported?text:'Open this panel in desktop Chrome to share tab audio.';
}
function stopTab(message='Audio sharing stopped.',current=sharing){
 if(!current||current!==sharing)return;
 sharing=null;
 clearTimeout(current.watch);
 current.stream?.getTracks().forEach(t=>t.stop());
 if(current.tap){
  current.tap.port.onmessage=null;
  current.tap.port.close();
  current.tap.disconnect();
 }
 current.source?.disconnect();
 current.delay?.disconnect();
 current.socket?.close();
 current.ctx?.close().catch(()=>{});
 tabIdle(message);
}
function tabState(s){
 const t=s.tab;
 const next=s.peer&&Number.isInteger(t?.port)&&t.port>0&&t.port<=65535&&typeof t.key==='string'&&t.key
  &&typeof t.proof==='string'&&t.proof&&t.proof!==t.key
  ? {port:t.port,key:t.key,proof:t.proof,peer:s.peer}:null;
 if(next?.key!==tabRequest?.key||next?.proof!==tabRequest?.proof||next?.port!==tabRequest?.port||next?.peer!==tabRequest?.peer){
  stopTab();
  tabRequest=next;
  if(next)tabIdle('Waiting for your permission on this laptop.');
 }
 show('tabAudio',!!next);
}
function connectTab(current,track){
 const {ctx,request}=current;
 const ws=current.socket=new WebSocket('ws://127.0.0.1:'+request.port+'/audio');
 const failed=()=>stopTab('Audio link closed. Check Both sync on your phone and try again.',current);
 current.watch=setTimeout(failed,8000);
 ws.onerror=ws.onclose=failed;
 ws.onopen=()=>{
  if(current!==sharing)return;
  try{ws.send(request.key)}catch{failed()}
 };
 ws.onmessage=({data})=>{
  if(current!==sharing)return;
  try{
   const {delay,proof}=JSON.parse(data);
   if(!Number.isFinite(delay)||delay<0||delay>500)return failed();
   if(!current.delay){
    // The listener must independently know the server proof. It never travels
    // from this page to the socket, even if another app took over its port.
    if(proof!==request.proof)return failed();
    clearTimeout(current.watch);
    const node=current.delay=ctx.createDelay(.5);
    node.delayTime.setValueAtTime(delay/1000,ctx.currentTime);
    const tap=current.tap=new AudioWorkletNode(ctx,'tab-stereo',{
     numberOfInputs:1,numberOfOutputs:1,outputChannelCount:[2],
     channelCount:2,channelCountMode:'explicit'
    });
    tap.onprocessorerror=failed;
    tap.port.onmessage=({data:frame})=>{
     if(current!==sharing||ws.readyState!==WebSocket.OPEN)return;
     try{
      if(ws.bufferedAmount<4*3840)ws.send(frame);
      tap.port.postMessage(frame,[frame]);
     }catch{failed()}
    };
    current.source=ctx.createMediaStreamSource(new MediaStream([track]));
    current.source.connect(tap).connect(node).connect(ctx.destination);
    $('tabStatus').textContent='Sharing tab audio with your phone.';
    show('tabDelay',true);
   }else{
    current.delay.delayTime.setTargetAtTime(delay/1000,ctx.currentTime,.045);
   }
   $('tabDelay').textContent=Math.round(delay)+' ms laptop delay';
  }catch{failed()}
 };
}
async function startTab(){
 if(!tabRequest||sharing)return;
 const current=sharing={request:tabRequest};
 show('tabStart',false);show('tabStop',true);
 $('tabStatus').textContent='Choose a Chrome tab and share its audio.';
 try{
  const ctx=current.ctx=new AudioContext({sampleRate:48000,latencyHint:'interactive'});
  if(!ctx.audioWorklet||ctx.sampleRate!==48000)throw Error();
  // Start both permission-sensitive actions directly in the click handler.
  const resumed=ctx.resume().then(()=>true,()=>false);
  const stream=await navigator.mediaDevices.getDisplayMedia({
   video:{displaySurface:'browser',frameRate:{ideal:1,max:1}},
   audio:{suppressLocalAudioPlayback:true,echoCancellation:false,noiseSuppression:false,autoGainControl:false},
   systemAudio:'exclude',selfBrowserSurface:'exclude',surfaceSwitching:'exclude',monitorTypeSurfaces:'exclude'
  });
  if(current!==sharing){stream.getTracks().forEach(t=>t.stop());return}
  current.stream=stream;
  const videos=stream.getVideoTracks(),tracks=stream.getAudioTracks();
  // Keep the share lifecycle and browser indicator, never read the video.
  for(const v of videos)v.enabled=false;
  if(videos.length!==1||videos[0].getSettings().displaySurface!=='browser'||tracks.length!==1)
   return stopTab('Choose one Chrome tab with Share tab audio turned on.',current);
  const audio=tracks[0];
  if(audio.getSettings().suppressLocalAudioPlayback!==true)
   return stopTab('Chrome could not mute the original tab playback. Sharing stopped to prevent an echo.',current);
  const ended=()=>stopTab('Audio sharing stopped.',current);
  for(const track of stream.getTracks()){
   if(track.readyState==='ended')return ended();
   track.addEventListener('ended',ended,{once:true});
  }
  stream.addEventListener('inactive',ended,{once:true});
  $('tabStatus').textContent='Connecting to your paired phone…';
  if(!await resumed)throw Error();
  if(current!==sharing)return;
  await ctx.audioWorklet.addModule('/tab.js');
  if(current===sharing)connectTab(current,audio);
 }catch(e){
  stopTab(e.name==='NotAllowedError'?'Sharing canceled or permission denied.':'Tab audio is unavailable. Try again in desktop Chrome.',current);
 }
}
$('tabStart').onclick=startTab;
$('tabStop').onclick=()=>stopTab();
window.addEventListener('pagehide',()=>tabState({}));

function confirmHotspot(){
 $('travelStart').disabled=!$('personal').checked||!$('hotspot').value||!last?.ffmpeg;
}
function travelState(s){
 const t=s.travel,nets=s.networks.filter(n=>n.id!==s.profile);
 show('travel',!!s.profile&&s.paired&&(!!t||!!nets.length||!s.address));
 show('travelChoose',!t);show('travelActive',!!t);show('travelOptions',!!nets.length);
 $('disable').textContent=t?'Pause hosting until restart':'Disable hosting';
 if(t){
  $('travelTime').textContent=t.name+' · '+Math.ceil(t.seconds/60)+' min left';
  $('personal').checked=false;
 }else{
  const sel=$('hotspot'),old=sel.value;
  const entries=nets.map(n=>new Option(n.name+' · '+n.ip,JSON.stringify([n.id,n.ip])));
  if(JSON.stringify(Array.from(sel.options,o=>[o.value,o.text]))!==JSON.stringify(entries.map(o=>[o.value,o.text]))){
   sel.replaceChildren(...entries);
   if(entries.some(o=>o.value===old))sel.value=old;
   $('personal').checked=false;
  }
  confirmHotspot();
 }
}
async function update(){
 clearTimeout(poll);
 try{
 const s=await call('status');last=s;
 tabState(s);
 const online=!!s.address,active=!!s.peer;
 const chosen=s.travel||s.networks.find(n=>n.id===s.profile&&n.ip===s.address);
 travelState(s);
 $('state').textContent=s.lab?'Local simulation':active?'Phone connected':online?'Available':'Offline';
 $('state').classList.toggle('online',online);
 $('title').textContent=active?'Sharing your desktop':s.pending?'Check the codes':s.paired&&online?'Ready for your iPhone':online?'Connect your iPhone':'Set up remote access';
 $('hint').textContent=active?'Connected from '+s.peer:s.travel?'Personal hotspot · Encrypted and local':online?'On your home Wi-Fi · Encrypted and local':'Start here on the laptop. No change to your power settings.';
 warn(!s.ffmpeg?'FFmpeg is missing. Place ffmpeg.exe next to LumaDesk.exe and restart.':s.notice||(!s.networks.length?'Connect to a trusted Windows Private network first.':''));
 show('home',!online&&(!s.profile||!s.paired||s.paused));show('live',online);show('disable',!!s.profile);
 show('revoke',!s.travel);
 if(!online){
 const nets=s.paused?s.networks.filter(n=>n.id===s.profile):s.networks;
 const sel=$('net'),old=sel.value;sel.replaceChildren(...nets.map(n=>new Option(n.name+' · '+n.ip,n.id)));
 if(nets.some(n=>n.id===old))sel.value=old;
 $('enable').disabled=!nets.length||!s.ffmpeg;
 }
 $('address').textContent=s.remote;$('netname').textContent=chosen?chosen.name+' · '+chosen.ip:'';
 show('setup',!s.paired&&!s.pending&&!s.setup);show('disconnect',active);show('paired',s.paired);show('instructions',!!s.setup);show('pending',!!s.pending);
 if(s.setup){$('certqr').src=s.setup.cert;$('pairqr').src=s.setup.pair;$('fingerprint').textContent=s.fingerprint;$('expires').textContent=s.expires}
 if(s.pending){$('code').textContent=s.pending.code;$('from').textContent='Request from '+s.pending.peer+'. Approve only when both screens show this code.'}
 if(s.setup||s.pending||active||document.visibilityState==='visible')poll=setTimeout(update,s.setup||s.pending?1800:6000);
 }catch(e){tabState({});warn('Open the panel from the Luma Desk tray icon. '+e.message)}
}
async function action(name,body){
 if(['stop','disable','revoke','travel','end-travel'].includes(name))tabState({});
 clearTimeout(poll);try{await call(name,body);await update()}catch(e){warn(e.message)}
}
$('enable').onclick=()=>action('enable',{id:$('net').value});
$('hotspot').onchange=()=>{$('personal').checked=false;confirmHotspot()};
$('personal').onchange=confirmHotspot;
$('travelStart').onclick=()=>{
 if(!$('personal').checked||!$('hotspot').value)return;
 const [id,ip]=JSON.parse($('hotspot').value);
 $('personal').checked=false;confirmHotspot();action('travel',{id,ip,personal:true});
};
$('travelEnd').onclick=()=>action('end-travel');
$('disable').onclick=()=>action('disable');
$('setup').onclick=()=>action('setup');
$('disconnect').onclick=()=>action('stop');
$('approve').onclick=()=>action('approve',{code:$('code').textContent});
$('reject').onclick=()=>action('stop');
$('revoke').onclick=()=>{if(confirm('End access and forget the current browser?'))action('revoke')};
$('copy').onclick=async()=>{try{await navigator.clipboard.writeText(last.setup.pairUrl);$('copy').textContent='Link copied'}catch{warn('Use the second QR code instead.')}};
document.addEventListener('visibilitychange',()=>{if(!document.hidden)update()});update();
