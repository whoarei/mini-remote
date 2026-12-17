// Edge integration of the production WebView UI with isolated IPC fixtures.
const {chromium}=require('playwright');
const assert=require('node:assert/strict');
const path=require('node:path');
const {pathToFileURL}=require('node:url');
async function run(){
 const browser=await chromium.launch({channel:'msedge'});
 try{
  const page=await browser.newPage({viewport:{width:760,height:600}});
  page.setDefaultTimeout(3500);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(()=>{
   const ip='192.168.2.9',local='192.168.2.10';
   const rows=[{ip,name:'Office-PC',os:'windows',idle:true},{ip:'192.168.2.11',name:'RK3588-01',os:'linux',password:true,enroll_v2:true}];
   window.events=[];window.commands=[];
   let config={ip:local,password:false,confirm:true,enabled:false,devices:[]};
   window.__TAURI__={
    app:{getVersion:async()=>'0.16.0'},window:{getCurrentWindow:()=>({isVisible:async()=>true})},
    core:{Channel:class{},invoke:async(cmd,args)=>{
     if(cmd==='list_devices')return rows;
     if(cmd==='access_status')return config;
     if(cmd==='access_change'){
      const c=args.change;
      config={...config,confirm:c.confirm,password:c.enabled,enabled:c.enabled};return config;
     }
     if(cmd==='cli_publish')window.events.push(args.state);
     if(cmd==='check_update')return {available:false,current:'0.16.0',latest:'0.16.0'};
     if(cmd==='local_desktop')return {name:'Studio-PC',addresses:[local]};
     if(cmd==='receive_folder')return 'C:\\Downloads';
     if(cmd==='audio_settings')return [{},[{id:1,w:1920,h:1080,x:0,y:0,primary:true},{id:2,w:1280,h:720,x:1920,y:0,primary:false}]];
     if(cmd==='share'){
      window.watch=args.watch;window.standby=args.standby;
      window.hostEvent=args.status.onmessage;
      if(args.watch)window.hostEvent('WATCH_READY '+'b'.repeat(64));
      else if(args.standby)window.hostEvent('READY');
      else window.hostEvent('PAIR 12345678 1');
      return new Promise(resolve=>window.stopHost=resolve);
     }
     if(cmd==='approve_share'){window.decision=args;return}
     if(cmd==='disconnect'){window.stopHost();return}
     if(cmd==='chat'||cmd==='chat_action'){
      const q=args.request;window.commands.push(q);
      if(args.events)window.receive=args.events.onmessage;
      if(q.op==='connect')window.receive({t:'verify',sid:'s1',ip,local,code:'AB123 CD456',out:true});
      if(q.op==='approve')window.receive({t:'ready',sid:q.sid,ip});
      if(q.op==='text')window.receive({t:'text',out:true,sid:q.sid,text:q.text});
      if(q.op==='screen')window.receive({t:'screen',sid:q.sid,screen:q.screen,id:'screen',out:true});
      if(q.op==='file')window.receive({...q,t:'file',id:'3',out:true});
     }
    }}
   };
  });
  const get=q=>page.locator(q),click=q=>get(q).click();
  const event=e=>page.evaluate(msg=>window.receive({sid:'s1',...msg}),e);
  const last=()=>page.evaluate(()=>window.commands.at(-1));
  const shot=async name=>{
   await page.mouse.move(0,0);
   if(process.env.MINI_UI_PREVIEW)await page.screenshot({animations:'disabled',path:path.join(process.env.MINI_UI_PREVIEW,name+'.png')});
  };
  await page.goto(pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href);
  await get('.chat-peer').first().waitFor();
  assert(await get('#draft').isDisabled());
  assert.equal(await page.evaluate(()=>window.commands.length),0);
  await shot('device-home');
  await click('#chat-listen');assert.equal((await last()).op,'listen');
  await click('.chat-empty button');
  assert.match(await get('#messages').innerText(),/AB123 CD456/);
  await click('.chat-empty .main-action');
  await event({t:'text',text:'这是最新的测试计划，请确认一下。'});
  await get('#draft').fill('会话一草稿');
  await event({sid:'s2',t:'verify',code:'00000 22222',local:'192.168.2.10',ip:'192.168.2.11'});
  await get('.chat-peer').nth(1).click();
  await click('.chat-empty .main-action');
  assert.equal(await get('#draft').inputValue(),'');
  await get('#draft').fill('会话二');
  await get('#draft').press('Enter');
  assert.equal((await last()).sid,'s2');
  await get('.chat-peer').first().click();
  assert.equal(await get('#draft').inputValue(),'会话一草稿');
  await get('#draft').fill('好的，我先看一下。');await get('#draft').press('Enter');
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
  await click('#random-password');await click('#access-save');
  await page.waitForFunction(()=>window.standby===true,null,{timeout:8000});
  await page.evaluate(()=>window.hostEvent('APPROVE bind_password 192.168.2.9 12345678 OFFICE 3'));
  assert(await get('#allow').isVisible()&&await get('#trust-once').isVisible());
  await click('#trust-once');assert.deepEqual(await page.evaluate(()=>window.decision),{request:3,allow:true,trust:true});
  assert.deepEqual(errors,[]);
  console.log('Conversations, isolation, attachment actions, watch permissions, Windows host policy passed');
 }finally{await browser.close()}
}
run().catch(e=>{console.error(e);process.exitCode=1});
