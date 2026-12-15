// End-to-end local test with a virtual authenticator. No LAN or desktop control.
const {chromium}=require('playwright');
const {spawn}=require('node:child_process'),assert=require('node:assert/strict');
const {isAbsolute}=require('node:path'),{createInterface}=require('node:readline');
const fs=require('node:fs');
const exe=process.env.LAB_EXE;
const pause=ms=>new Promise(r=>setTimeout(r,ms));
async function within(promise,ms,message){
 let timer;
 try{
  const timeout=new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error(message)),ms)});
  return await Promise.race([promise,timeout]);
 }finally{clearTimeout(timer)}
}
const fetchLocal=(url,options={})=>fetch(url,{...options,redirect:'error',signal:AbortSignal.timeout(10000)});
async function main(){
 const cycles=Number(process.env.CYCLES??'1');
 assert(Number.isSafeInteger(cycles)&&cycles>=1&&cycles<=10000,'CYCLES must be an integer from 1 to 10000');
 const seconds=Number(process.env.SOAK_SECONDS??'0');
 if(process.env.SOAK_SECONDS!==undefined)assert(seconds>=1&&seconds<=3600,'SOAK_SECONDS must be from 1 to 3600');
 assert(exe&&isAbsolute(exe)&&fs.readFileSync(exe).includes(Buffer.from('luma-lab-')),'Specify the absolute path to the lab build in LAB_EXE');
 const worker=spawn(exe,['--lab'],{windowsHide:true,stdio:'pipe'});
 worker.stdin.on('error',()=>{}); // The lab may have exited before the shutdown newline.
 worker.stderr.on('data',d=>console.log('Host',d.toString().trim().slice(0,250)));
 const closed=new Promise(resolve=>worker.once('close',resolve));
 let browser;
 try{
 const start=new Promise((resolve,reject)=>{
  worker.once('error',reject);
  worker.once('close',()=>reject(Error('Lab startup failed. Check the loopback ports.')));
  createInterface({input:worker.stdout}).once('line',resolve);
 });
 const url=await within(start,15000,'Lab startup timed out');
 const match=/^http:\/\/127\.0\.0\.1:(47890|47891)\/#([\w-]{43})$/.exec(url);
 assert(match,'Unexpected lab dashboard URL');
 const admin='http://127.0.0.1:'+match[1]+'/',secret=match[2];
 const httpsPort=match[1]==='47891'?18443:8443;
 const call=async(path,body={},key=secret)=>{const r=await fetchLocal(admin+path,{method:'POST',headers:{'Content-Type':'application/json','X-Local-Key':key,Origin:admin.slice(0,-1)},body:JSON.stringify(body)});return r.json()};
 assert((await call('enable',{id:'lab'},'wrong')).error);
 const first=await call('status');assert(first.lab&&!first.address);
 assert((await call('travel',{id:'lab-hotspot',ip:'127.0.0.2',personal:true})).error);
 browser=await chromium.launch({channel:'chrome',headless:true,args:['--host-resolver-rules=MAP laptop.local 127.0.0.1','--no-proxy-server','--allow-loopback-in-peer-connection','--disable-background-networking','--disable-background-timer-throttling','--disable-backgrounding-occluded-windows','--disable-renderer-backgrounding']});
 const ctx=await browser.newContext({ignoreHTTPSErrors:true,viewport:{width:1160,height:850}});
 const page=await ctx.newPage();
 async function shot(p,file){if(process.env.SHOT_DIR)await p.screenshot({path:process.env.SHOT_DIR+'/'+file+'.png',fullPage:true})}
 const errors=[];const observe=p=>{p.setDefaultTimeout(13000);p.on('pageerror',e=>{console.log(e.message);errors.push(e.message)});p.on('response',r=>{if(!r.ok())console.log(new URL(r.url()).pathname.split('?')[0].slice(0,28),r.status())})};
 observe(page);await page.goto(url);
 await page.locator('#enable').click();await page.locator('#setup').click();
 await page.locator('#instructions').waitFor();
 const setup=(await call('status')).setup;
 const certBase='http://127.0.0.1:'+(httpsPort+1)+'/';
 const pairBase='https://laptop.local:'+httpsPort+'/#pair=';
 assert(setup.certUrl.startsWith(certBase)&&/^[\w-]{43}\.cer$/.test(setup.certUrl.slice(certBase.length)),'Unexpected lab certificate URL');
 assert(setup.pairUrl.startsWith(pairBase)&&/^[\w-]{43}$/.test(setup.pairUrl.slice(pairBase.length)),'Unexpected lab pairing URL');
 assert(!setup.certUrl.includes(setup.pairUrl.slice(pairBase.length)));
 const cert=await fetchLocal(setup.certUrl);assert.equal(cert.status,200);assert.equal(cert.headers.get('content-type'),'application/x-x509-ca-cert');
 const ca=new (require('node:crypto').X509Certificate)(Buffer.from(await cert.arrayBuffer()));
 assert(ca.ca);
 assert.equal(ca.fingerprint256,(await call('status')).fingerprint);
 await new Promise((ok,fail)=>{
 const tls=require('node:tls').connect({host:'127.0.0.1',port:httpsPort,servername:'laptop.local',ca:ca.toString(),rejectUnauthorized:true},()=>{
  try{assert(tls.authorized);assert.equal(tls.getProtocol(),'TLSv1.3');ok()}
  catch(error){fail(error)}
  finally{tls.destroy()}
 });
 const timer=setTimeout(()=>tls.destroy(Error('Lab TLS handshake timed out')),10000);
 tls.once('error',fail);
 tls.once('close',()=>{clearTimeout(timer);fail(Error('Lab closed before TLS verification'))});
 });
 console.log('Verified the local CA, host name and TLS 1.3');
 const p=await ctx.newPage();observe(p);await p.setViewportSize({width:402,height:874});
 const cdp=await ctx.newCDPSession(p);
 await cdp.send('WebAuthn.enable');
 await cdp.send('WebAuthn.addVirtualAuthenticator',{options:{protocol:'ctap2',transport:'internal',hasResidentKey:true,hasUserVerification:true,isUserVerified:true,automaticPresenceSimulation:true}});
 await p.goto(setup.pairUrl);await p.locator('#connect').click();
 await pause(900);console.log('Registration',await p.locator('#help').innerText(),await p.locator('#reason').innerText());
 const state=await call('status');assert(state.pending,'No registration pending');
 assert.equal(state.pending.code,await p.locator('#heading').textContent());
 assert((await call('approve',{code:state.pending.code})).ok);
 assert.equal((await fetchLocal(setup.certUrl)).status,403);
 assert((await call('approve',{code:state.pending.code})).error);
 await p.getByRole('button',{name:'Connect',exact:true}).waitFor();console.log('Paired');
 await shot(p,'phone');await page.reload();await page.locator('#paired').waitFor();await shot(page,'admin');
 await p.setViewportSize({width:874,height:402});
 const denied=await p.evaluate(async()=>{try{await api('offer',{sdp:'',grant:'expired'});return false}catch{return true}});
 assert(denied);
 for(let i=0;i<cycles;i++){
 await p.locator('#connect').click();
 await p.waitForFunction(()=>document.querySelector('#lobby').hidden||document.querySelector('#reason').innerText);
 await p.waitForFunction(()=>document.querySelector('#loading').hidden||document.querySelector('#reason').innerText,null,{timeout:23000});
 const why=await p.locator('#reason').textContent();assert(!why,why);
 assert((await call('status')).peer==='127.0.0.1');
 if(i===0){
 await pause(4000);
 // The plain URL remains public to this subnet, including during a session.
 // A clean browser profile has no paired binding or active media.
 const other=await browser.newContext({ignoreHTTPSErrors:true});
 try{
  const guest=await other.newPage();
  await guest.goto(p.url());
  await guest.getByRole('button',{name:'Check again'}).waitFor({timeout:8000});
  assert.equal(await guest.locator('#heading').textContent(),'Pair this browser');
  assert(await guest.locator('#session').isHidden());
  assert(await guest.evaluate(()=>!pc&&!video.srcObject&&!sound.srcObject));
  const access=await guest.evaluate(async()=>{
    const allowed=async name=>{try{await api(name,{});return true}catch{return false}};
    return [await allowed('login'),await allowed('offer')];
  });
  assert.deepEqual(access,[false,false]);
  assert.equal((await call('status')).peer,'127.0.0.1');
  console.log('PASS unpaired browser sees only the pairing page during a live session');
 }finally{await other.close()}
 console.log('Playback:',await p.locator('#stats').textContent(),await p.locator('#details').textContent());
 const stats=await p.evaluate(async()=>{const r=[];(await pc.getStats()).forEach(s=>{if(s.type==='inbound-rtp'&&s.kind==='video')r.push([s.frameWidth,s.frameHeight,s.framesDecoded,s.framesDropped,s.framesPerSecond]);});return {video:r,webcodecs:decoded}});
 console.log(stats);assert((stats.video[0]?.[2]||stats.webcodecs)>0);
 if(seconds){
   const snap=async()=>p.evaluate(async()=>{
    const r=[...await pc.getStats()].map(([,s])=>s).find(s=>s.type==='inbound-rtp'&&s.kind==='video');
    return {time:performance.now(),received:r?.framesReceived||0,decoded:r?.framesDecoded||0,submitted:shown,extra:decoded,dropped:r?.framesDropped||0,width:stats.width,height:stats.height,codec:stats.codec};
   });
   const a=await snap();await pause(seconds*1000);const b=await snap();
   const duration=(b.time-a.time)/1000;
   const fps=(b.decoded+b.extra-a.decoded-a.extra)/duration;
   const drop=(b.dropped-a.dropped)/Math.max(1,b.received-a.received);
   console.log('Synthetic soak',JSON.stringify({seconds:duration,decodeFps:fps,dropRatio:drop,submittedPerSecond:(b.submitted-a.submitted)/duration,finalSize:[b.width,b.height],codec:b.codec}));
   assert(fps>=58.5&&drop<.01,'Motion pass criteria missed');
 }
 await shot(p,'live');await p.locator('#more').click();await p.locator('#performance summary').click();
 await p.waitForFunction(()=>['hostFps','phoneFps','phoneRate'].every(k=>Number(document.getElementById(k).textContent)>0));
 await p.waitForFunction(()=>stats.transport==='frames'||!video.requestVideoFrameCallback||parseInt(document.getElementById('submittedFps').textContent,10)>0);
 await shot(p,'controls');
 await p.locator('#windowVideo').click();
 await p.waitForFunction(()=>!document.getElementById('windowVideo').disabled&&document.getElementById('toast').textContent.includes('disabled'));
 assert(await p.locator('#viewTools').isVisible());
 await p.locator('#close').click();
 // The synthetic worker cannot target a Windows window. Supply fixture bounds
 // directly to the client to check zoom, rotation and source state changes.
 await p.evaluate(()=>{
   request='focusWindow';
   message({data:JSON.stringify({t:'windowRect',x:.25,y:.25,w:.5,h:.5})});
 });
 assert(await p.evaluate(()=>scale>1));
 await p.setViewportSize({width:402,height:874});
 await p.waitForFunction(()=>scale>1&&innerWidth<innerHeight);
 await p.locator('#fit').click();assert(await p.evaluate(()=>scale===1&&x===0&&y===0));
 await p.evaluate(()=>message({data:JSON.stringify({t:'windowVideo',on:true})}));
 assert(await p.evaluate(()=>document.getElementById('viewTools').hidden));
 await p.evaluate(()=>message({data:JSON.stringify({t:'windowVideo',on:false})}));
 await p.setViewportSize({width:874,height:402});
 console.log('PASS receiver counters, window framing, rotation and lab input isolation');
 await p.locator('#keyboard').click();await p.locator('#type').fill('test');
 await p.locator('#toast').waitFor();assert.match(await p.locator('#toast').innerText(),/disabled/);await p.locator('#closekeys').click();
 }
 await p.locator('#end').click();await pause(550);
 console.log('Cycle',i+1,'passed');
 }
 const travel={id:'lab-hotspot',ip:'127.0.0.2',personal:true,seconds:9};
 assert((await call('travel',{...travel,personal:false})).error);
 assert((await call('travel',{...travel,ip:'127.0.0.1'})).error);
 assert((await call('travel',travel)).ok);
 const trip=await call('status');
 assert.equal(trip.profile,'lab');assert.equal(trip.travel.id,'lab-hotspot');
 assert.equal(trip.address,'127.0.0.2');assert(trip.paired&&!trip.setup);
 for(const op of ['revoke','setup','approve','enable','travel'])assert((await call(op,travel)).error);
 const travelStatus=await new Promise((resolve,reject)=>{
  const req=require('node:https').get({hostname:'127.0.0.2',localAddress:'127.0.0.1',port:httpsPort,
   servername:'laptop.local',headers:{Host:'laptop.local:'+httpsPort},ca:ca.toString(),agent:false},
  res=>{res.resume();resolve(res.statusCode)});
  req.setTimeout(3000,()=>req.destroy(Error('Travel HTTPS failed')));
  req.once('error',reject);
 });
 assert.equal(travelStatus,200);
 const certPort=await fetch('http://127.0.0.2:'+(httpsPort+1)+'/',{signal:AbortSignal.timeout(2800)}).then(()=>true,()=>false);
 assert.equal(certPort,false,'Certificate listener must stay closed during travel');
 assert((await call('end-travel')).ok);
 assert((await call('travel',{...travel,seconds:2})).ok);
 await pause(2400);
 const home=await call('status');assert(home.paired&&!home.travel&&home.address==='127.0.0.1'&&home.profile==='lab');
 assert((await call('travel',travel)).ok);assert((await call('end-travel')).ok);
 assert.equal((await call('status')).address,'127.0.0.1');
 console.log('PASS travel expiry, pairing protection and home restoration');
 assert((await call('revoke')).ok);
 assert(!(await call('status')).paired);
 await p.reload();await p.getByRole('button',{name:'Check again'}).waitFor();
 await call('disable');assert(!(await call('status')).address);
 assert.deepEqual(errors,[]);
 console.log('PASS local-only Chrome lab');
 }finally{
 try{
  if(browser)await within(browser.close(),10000,'Browser shutdown timed out');
 }finally{
  worker.stdin.end('\n');
  const timer=setTimeout(()=>worker.kill(),5000);
  try{await within(closed,8000,'Lab shutdown timed out')}
  finally{clearTimeout(timer)}
 }
 }
}
main().catch(e=>{console.error(e.message.replace(/[\w-]{43}/g,'[redacted]'));process.exitCode=1});
