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
 }catch(e){warn('Open the panel from the Luma Desk tray icon. '+e.message)}
}
async function action(name,body){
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
