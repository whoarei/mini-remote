// Edge integration of the production WebView UI with isolated IPC fixtures.
const {chromium}=require('playwright');
const assert=require('node:assert/strict');
const path=require('node:path');
const contract=require('./ui-contract.json');
const {pathToFileURL}=require('node:url');
async function run(){
 const browser=await chromium.launch({channel:'msedge'});
 try{
  const page=await browser.newPage({viewport:{width:760,height:600}});
  page.setDefaultTimeout(3500);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(version=>{
   const ip='192.168.2.9',local='192.168.2.10';
   const rows=[{ip,name:'Office-PC',os:'windows',idle:true},{ip:'192.168.2.11',name:'RK3588-01',os:'linux',password:true,enroll_v2:true}];
   window.events=[];window.commands=[];
    const retryTest=location.search==='?retry';
    if(retryTest){
     const schedule=window.setTimeout;
     window.setTimeout=(f,ms,...args)=>ms===15000?(window.retryListen=f):schedule(f,ms,...args);
    }
   let config={ip:local,password:false,confirm:true,enabled:false,devices:[]};
   window.__TAURI__={
    app:{getVersion:async()=>version},window:{getCurrentWindow:()=>({isVisible:async()=>true})},
    core:{Channel:class{},invoke:async(cmd,args)=>{
     if(cmd==='list_devices')return rows;
     if(cmd==='access_status')return config;
     if(cmd==='access_change'){
      const c=args.change;
      window.lastSave=c;
      config={...config,confirm:c.confirm,trust_enabled:c.trust,password:c.enabled,enabled:c.enabled};return config;
     }
     if(cmd==='cli_publish')window.events.push(args.state);
     if(cmd==='check_update')return {available:false,current:version,latest:version};
     if(cmd==='local_desktop')return {name:'Studio-PC',addresses:[local]};
     if(cmd==='receive_folder')return 'C:\\Downloads';
     if(cmd==='audio_settings')return [{},[{id:1,w:1920,h:1080,x:0,y:0,primary:true},{id:2,w:1280,h:720,x:1920,y:0,primary:false}]];
     if(cmd==='share'){
      window.watch=args.watch;window.standby=args.standby;
      window.hostEvent=args.status.onmessage;
      if(args.standby && window.failListen){window.hostEvent('HOST_ERROR 无法监听');return}
      if(args.watch)window.hostEvent('WATCH_READY '+'b'.repeat(64));
      else if(args.standby)window.hostEvent('READY');
      else window.hostEvent('PAIR 12345678 1');
      window.finishHost=()=>args.status.onmessage('HOST_ENDED');
      return;
     }
     if(cmd==='approve_share'){
      if(window.rejectReply)throw '审批暂时不可用';
      window.decision=args;
      if(args.trust)config={...config,trust_enabled:true,devices:[{name:'OFFICE',id:'12345678abcdef01',suspended:false}]};
      return;
     }
     if(cmd==='disconnect'){
      if(window.failStop)throw '停止失败';
      window.finishHost();return;
     }
     if(cmd==='chat'||cmd==='chat_action'){
      const q=args.request;window.commands.push(q);
      if(q.op==='listen'){
       if(retryTest&&window.commands.length===1)throw '端口使用中';
       window.incoming=args.events.onmessage;
      }
      if(q.op==='connect')window.receive=args.events.onmessage;
      if(q.op==='text'){
       if(window.failText)throw '会话繁忙';
       window.receive({t:'text',out:true,sid:q.sid,text:q.text});
      }
      if(q.op==='screen')window.receive({t:'screen',sid:q.sid,screen:q.screen,id:'screen',out:true});
      if(q.op==='file')window.receive({...q,t:'file',id:'3',out:true});
     }
    }}
   };
  }, require('../client/tauri.conf.json').version);
  const get=q=>page.locator(q),click=q=>get(q).click();
  const event=e=>page.evaluate(msg=>window.receive({sid:'s1',...msg}),e);
  const last=()=>page.evaluate(()=>window.commands.at(-1));
  const shot=async name=>{
   await page.mouse.move(0,0);
   if(process.env.MINI_UI_PREVIEW)await page.screenshot({animations:'disabled',path:path.join(process.env.MINI_UI_PREVIEW,name+'.png')});
  };
  await page.goto(pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href);
  await get('.chat-peer').first().waitFor();
  assert(await get('#draft').isEnabled());
  assert.deepEqual(await page.evaluate(()=>window.commands),[{op:'listen',on:true}]);
  assert.equal(await get('#chat-listen').count(),0);
  assert.doesNotMatch(await get('.chat-empty').innerText(),/允许接收会话|发起会话|连接码/);
  await click('#chat-refresh');
  assert.equal(await page.evaluate(()=>window.commands.length),1);
  await shot('device-home');
  await get('#draft').fill('你好');
  await get('#draft').press('Enter');
  assert.equal((await last()).op,'connect');
  await event({t:'closed',ip:'192.168.2.9',out:true});
  assert.equal(await get('#draft').inputValue(),'你好');
  await get('#draft').press('Enter');
  await get('.chat-peer').nth(1).click();
  await event({t:'ready',ip:'192.168.2.9',local:'192.168.2.10',out:true});
  assert.deepEqual(await last(),{op:'text',sid:'s1',text:'你好'});
  assert.match(await get('#chat-title').innerText(),/RK3588-01/);
  await get('.chat-peer').first().click();
  await event({t:'text',text:'这是最新的测试计划，请确认一下。'});
  await page.evaluate(()=>{window.failText=true});
  await get('#draft').fill('暂时发送失败的草稿');
  await click('#chat-send');
  assert.equal(await get('#draft').inputValue(),'暂时发送失败的草稿');
  assert.match(await get('#info').textContent(),/发送失败/);
  assert(await get('#chat-send').isEnabled());
  await page.evaluate(()=>{window.failText=false});
  await get('#draft').fill('会话一草稿');
  await page.evaluate(()=>{
    window.incoming({sid:'s2',t:'ready',local:'192.168.2.10',ip:'192.168.2.11',out:false});
    window.incoming({sid:'s2',t:'text',text:'直接接收',out:false});
  });
  await get('.chat-peer').nth(1).click();
  assert.match(await get('#messages').innerText(),/直接接收/);
  assert.doesNotMatch(await get('#info').textContent(),/发送失败/);
  assert(await get('#draft').isEnabled());
  assert(!await page.evaluate(()=>window.commands.some(c=>c.op==='approve')));
  assert.equal(await get('#draft').inputValue(),'');
  await get('#draft').fill('会话二');
  await get('#draft').press('Enter');
  assert.equal((await last()).sid,'s2');
  await get('.chat-peer').first().click();
  assert.equal(await get('#draft').inputValue(),'会话一草稿');
  assert.match(await get('#info').textContent(),/发送失败/);
  await get('#draft').fill('好的，我先看一下。');await get('#draft').press('Enter');
  assert.doesNotMatch(await get('#info').textContent(),/发送失败/);
  await event({t:'file',name:'photo.png',image:true,size:128,id:'2',out:false});
  assert.equal(await get('.file-card button').count(),1);
  const picture=await page.evaluate(()=>{
    const canvas=document.createElement('canvas');canvas.width=110;canvas.height=54;
    const c=canvas.getContext('2d');c.fillStyle='#e0eaff';c.fillRect(0,0,110,54);
    c.fillStyle='#2863db';c.fillRect(14,10,82,6);c.fillRect(14,24,66,6);c.fillRect(14,38,48,6);
    return canvas.toDataURL().split(',')[1];
  });
  await event({t:'done',id:'2',picture});
  await get('.chat-picture img').evaluate(img=>img.decode());
  assert.equal(await get('#conversation-box').isVisible(),false);
  assert(!await page.evaluate(()=>window.commands.some(c=>['accept','save_image'].includes(c.op))));
  await event({t:'file',id:'4',name:'测试计划.pdf',size:12345,out:false});
  await shot('device-chat');
  await event({t:'text',text:'<b>测试</b>\n请发一份文档。'});
  assert.equal(await get('.chat-message span b').count(),0);
  await page.getByText('接收',{exact:true}).click();
  await click('#receive');assert.equal((await last()).dir,'C:\\Downloads');
  await event({t:'started',id:'4'});await page.getByText('暂停',{exact:true}).click();assert.equal((await last()).op,'pause');
  await event({t:'paused',id:'4',paused:true});await page.getByText('继续',{exact:true}).click();assert.equal((await last()).op,'resume');
  await event({t:'done',id:'4',path:'file'});
  const [picker]=await Promise.all([page.waitForEvent('filechooser'),click('#add-file')]);
  await picker.setFiles({name:'文档.txt',mimeType:'text/plain',buffer:Buffer.from('hello')});
  await click('#chat-send');
  await page.waitForFunction(()=>window.commands.at(-1).op==='file');
  const file=await last();assert.equal(file.name,'文档.txt');
  await event({t:'read',id:'3',blob:file.blob,offset:0,length:5});
  await page.waitForFunction(()=>window.commands.at(-1).op==='data');
  assert.equal((await last()).data,'aGVsbG8=');
  await event({t:'done',id:'3'});
  await click('#chat-files');assert.equal(await get('.file-card').count(),2);
  await get('.file-card button').first().click();
  await click('#offer-view');await get('#shared-display').selectOption('2');await click('#watch-invite');
  assert.equal((await last()).screen,2);
  await event({t:'answer',id:'screen',yes:true});
  await page.waitForFunction(()=>window.commands.at(-1).op==='ticket');
  assert.equal(await page.evaluate(()=>window.watch.screen.id),2);
  await page.evaluate(()=>{window.hostEvent('PAIRED 192.168.2.9 1 watch');window.hostEvent('CONNECTED 1')});
  assert.match(await get('#sharing').innerText(),/仅观看/);
  assert(!JSON.stringify(await page.evaluate(()=>window.events)).includes('b'.repeat(64)));
  await click('#end-share');
  await page.setViewportSize({width:430,height:440});
  await shot('device-narrow');
  for(const q of ['#conversations','.chat-body','.chat-actions']){
   assert(await get(q).evaluate(el=>el.scrollWidth<=el.clientWidth+1),q);
  }
  await click('#chat-back');await click('#chat-local');await click('#access-open');await get('#policy-pass').check();
  assert(await get('#policy-confirm').isChecked());
  assert(!await get('#policy-trust').isChecked());
  await page.evaluate(()=>{window.failListen=true});
  await click('#random-password');await click('#access-save');
  for(const [i,seconds] of contract.retrySeconds.entries()){
   await get('#host-recovery').waitFor();
   assert.match(await get('#host-recovery').textContent(),new RegExp(seconds+' 秒后'));
   if(i===contract.retrySeconds.length-1){
     await page.evaluate(()=>{window.failListen=false});
   }
   await click('#host-retry');
  }
  await page.waitForFunction(()=>document.querySelector('#end-share').textContent==='暂停访问');
  assert(await get('#host-recovery').isHidden());
  await page.waitForFunction(()=>window.standby===true,null,{timeout:8000});
  await page.evaluate(()=>{window.failStop=true});
  await click('#access-open');
  assert(!await get('#access-policy').isVisible());
  assert(await get('#end-share').isEnabled());
  await page.evaluate(()=>{window.failStop=false});
  await page.evaluate(()=>window.hostEvent('APPROVE bind_password 192.168.2.9 12345678 OFFICE 3'));
  assert(await get('#allow').isVisible()&&await get('#trust-once').isVisible());
  await page.evaluate(()=>{window.rejectReply=true});
  await click('#allow');
  assert(await get('#approval').isVisible());
  await page.evaluate(()=>{window.rejectReply=false});
  await click('#trust-once');assert.deepEqual(await page.evaluate(()=>window.decision),{request:3,allow:true,trust:true});
  await page.evaluate(()=>{window.hostEvent('PAIRED 192.168.2.9 1 trusted');window.hostEvent('CONNECTED 1')});
  page.once('dialog',d=>d.dismiss());
  await click('#access-open');
  assert(await get('#peers').isVisible());
  assert(!await get('#access-policy').isVisible());
  page.once('dialog',d=>d.accept());
  await click('#access-open');
  await get('#access-policy').waitFor();
  assert(!await get('#peers').isVisible());
  assert(await get('#policy-trust').isChecked());
  await get('#grants button').first().click();
  assert.equal(await get('#grants button').first().textContent(),'恢复连接');
  await click('#access-cancel');
  await click('#access-open');
  assert.equal(await get('#grants button').first().textContent(),'暂停');
  await get('#grants button').first().click();
  await click('#access-save');
  assert.deepEqual(await page.evaluate(()=>window.lastSave.edits),[{id:'12345678abcdef01',action:'pause'}]);
  await page.goto(pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href+'?retry');
  await page.waitForFunction(()=>!!window.retryListen);
  assert.match(await get('#info').textContent(),/47322/);
  await page.evaluate(()=>window.retryListen());
  assert.deepEqual(await page.evaluate(()=>window.commands),[{op:'listen',on:true},{op:'listen',on:true}]);
  assert.doesNotMatch(await get('#info').textContent(),/47322/);
  assert.deepEqual(errors,[]);
  console.log('Conversations, isolation, attachment actions, watch permissions, Windows host policy passed');
 }finally{await browser.close()}
}
run().catch(e=>{console.error(e);process.exitCode=1});
