// Edge integration of the production WebView UI with isolated IPC fixtures.
const {chromium}=require('playwright');
const assert=require('node:assert/strict');
const path=require('node:path');
const contract=require('./ui-contract.json');
const {pathToFileURL}=require('node:url');
async function run(){
 const browser=await chromium.launch({channel:'msedge'});
 try{
  const [width,height]=contract.window;
  const page=await browser.newPage({viewport:{width,height}});
  page.setDefaultTimeout(3500);
  const errors=[];
  page.on('pageerror',e=>errors.push(e.message));
  await page.addInitScript(version=>{
   window.__MINI_LINUX__=location.search.startsWith('?linux');
   const ip='192.168.2.9',local='192.168.2.10';
   const rows=[{ip,name:'Office-PC',os:'windows',idle:true},{ip:'192.168.2.11',name:'RK3588-01',os:'linux',password:true,enroll_v2:true}];
   if(location.search==='?multi-ip'){
    const pc={name:'Office-PC',id:'a'.repeat(64),os:'windows',identity:true,password:true};
    rows.splice(0,2,{...pc,ip},{...pc,ip:'100.64.0.42'});
   }
   window.renamePeer=name=>{rows[0].name=name};
   const scheduleScan=window.setTimeout;
   window.setTimeout=(f,ms,...args)=>ms===5000&&f.name==='show'?(window.tickDevices=f):scheduleScan(f,ms,...args);
   window.events=[];window.commands=[];
    const retryTest=location.search==='?retry';
    if(retryTest){
     const schedule=window.setTimeout;
     window.setTimeout=(f,ms,...args)=>ms===15000?(window.retryListen=f):schedule(f,ms,...args);
    }
   let config={ip:local,password:false,confirm:true,enabled:false,devices:[]};
   if(['?linux-gdm','?linux-wayland'].includes(location.search)){
     config={...config,password:true,enabled:true,greeter:false,x11:location.search==='?linux-gdm'};
   }
   if(location.search==='?relay'){
     window.broker='ready';
     config={...config,password:true,restricted:true};
     Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>{window.copied=text}}});
   }
   if(['?residual','?incomplete'].includes(location.search)){
     window.broker=location.search.slice(1);
     config={...config,password:true,enabled:true,restricted:true};
   }
   if(location.search.endsWith('nics')||location.search==='?unresolved'){
     config.listen={mode:location.search.endsWith('nics')?'all':'pending'};
     config.adapters=[{id:'ethernet',name:'以太网',addresses:[local]},
       {id:'wifi',name:'Wi-Fi',addresses:['10.0.3.12']},
       {id:'vpn',name:'Tailscale',addresses:['100.68.1.2']},
       {id:'usb',name:'USB 以太网',addresses:['192.168.10.8']},
       {id:'bridge',name:'虚拟网桥',addresses:['172.18.0.1']}];
     if(location.search==='?nics'){
       config.adapters[1].name='Hyper-V Virtual Ethernet Adapter (Default Switch)';
       config.adapters[2].addresses.push('100.100.120.135','100.100.120.136');
     }
     window.networkTest=config;
   }
   if(location.search==='?outdated'||location.search==='?outdated-ip'){
     const address=location.search==='?outdated'?local:'192.168.2.12';
     config={...config,ip:address,machine_ip:address,password:true,enabled:true};
     window.broker='outdated';
   }
   if(location.search==='?paused-restart'){
     config={...config,password:true,enabled:true,service:'stopped'};
     window.broker='stopped';
     window.recoverPaused=()=>{
       config={...config,paused:true,enabled:false};
       window.broker='ready';
     };
   }
   window.__TAURI__={
    event:{listen:async(name,handler)=>{
      if(name==='open-access')window.openAccess=handler;
      if(name==='desktop-state')window.desktopTransition=state=>handler({payload:{state}});
    }},
    app:{getVersion:async()=>version},window:{getCurrentWindow:()=>({isVisible:async()=>true,
     onDragDropEvent:async cb=>{window.nativeDrop=cb}
    })},
    core:{Channel:class{},invoke:async(cmd,args,options)=>{
     if(cmd==='clipboard_options')return {files:true,auto_download:false};
     if(cmd==='clipboard_setting'){
      if(args?.enabled!==undefined)window.sharingText=args.enabled;
      return window.sharingText!==false;
     }
     if(window.__MINI_LINUX__){
      if(cmd==='desktop_state')return {state:'OPEN'};
      if(cmd==='login_setting')return true;
      if(cmd==='access_status')return {...config,interfaces:[[local,'eth0']]};
      if(cmd==='diagnostics')return window.report;
      if(cmd==='audio_settings')return [{codecs:config.greeter===false?['h264']:['h264','h265'],
        devices:[{id:'a',name:'HDMI-1'},{id:'b',name:'HDMI-2'}],
        config:{enabled:true,allowed:['a','b'],mapping:{1:'a',2:'b'}}},[{id:1,primary:true},{id:2,primary:false}]];
      if(cmd.startsWith('windows_service'))window.unexpected=cmd;
     }
     if(cmd==='chat_file_bytes'){
      window.raw={headers:options.headers,data:Array.from(args)};return;
     }
     if(cmd==='list_devices')return window.missing?rows.slice(1):rows.map(r=>({...r,chat_reachable:!window.blocked}));
     if(cmd==='direct_peers')return window.savedDirect||[];
     if(cmd==='needs_direct')return args.ip.startsWith('10.');
     if(cmd==='direct_status')return [{ip,source:local,device:{...rows[0],chat_reachable:true}}];
     if(cmd==='inspect_relay'){
       if(!args.code.startsWith('test-invitation'))throw '中继连接码无效';
       return {ip:'192.0.2.42',address:'192.0.2.42:47324',expected:'mr1-'+'a'.repeat(64),id:'b'.repeat(64),saved:args.code.endsWith('-saved')};
     }
     if(cmd==='inspect_registration'){
       if(args.code!=='test-only-host-registration')throw '中继注册码无效';
       return '192.0.2.42:47324';
     }
     if(cmd==='relay_invitation')return 'test-invitation';
     if(cmd==='relay_status')return true;
     if(cmd==='connect'&&args.request.relay){
       window.relayAttempt=args.request;
       args.status.onmessage('CONNECTED 192.0.2.42');
       return 'closed';
     }
     if(cmd==='access_status')return {...config,service:window.broker||config.service,session_protocol:window.rdp?2:0};
     if(cmd==='virtual_driver_status')return {ready:!!window.driverReady,page:'https://github.com/MolotovCherry/virtual-display-rs/releases/latest'};
     if(cmd==='open_virtual_driver'){window.driverOpened=true;return}
     if(cmd==='remote_service_status'){
       window.serviceChecks=(window.serviceChecks||0)+1;
       return window.broker||'absent';
     }
     if(cmd==='remote_service_manage'){
       if(window.cancelElevation)throw '已取消管理员授权';
       window.serviceRequest=args;
       if('relay' in args)config.relay=args.relay?'192.0.2.42:47324':null;
       window.broker=args.action==='remove'?'absent':'ready';
       config={...config,restricted:args.restricted,service:window.broker,machine_password:args.password?'current':'off',
          machine_ip:config.ip,devices:config.devices.map(d=>({...d,machine:args.devices.includes(d.id)}))};
       return window.broker;
     }
     if(cmd==='remote_input_active')return !!window.backgroundController;
     if(cmd==='check_update'&&window.broker==='outdated'){
       return {current:version,latest:window.currentOnly?version:'99.0.0',available:!window.currentOnly,package:'setup'};
     }
     if(cmd==='begin_local_edit')return window.editor=91;
     if(cmd==='end_local_edit'){if(args.id===window.editor)window.editor=null;return}
     if(cmd==='access_change'){
      if(window.failSave)throw '保存失败';
      window.editedWith=args.editId;
      const c=args.change;
      window.lastSave=c;
      if(c.listen)config.listen=c.listen;
      if(config.machine_password==='current'&&(!c.enabled||c.password))config.machine_password='stale';
      config={...config,trust_enabled:c.trust,password:c.enabled,enabled:c.enabled};return config;
     }
     if(cmd==='cli_publish')window.events.push(args.state);
     if(cmd==='check_update')return {available:false,current:version,latest:version};
     if(cmd==='local_desktop')return {name:'Studio-PC',addresses:config.adapters?.flatMap(a=>a.addresses)||[local]};
     if(cmd==='receive_folder')return 'C:\\Users\\Lin\\Documents\\mini-remote\\received';
     if(cmd==='chat_save_as'){window.chooseName=args.name;return window.saveTarget||null}
     if(cmd==='reveal_chat_file'){window.reveal=args.path;return}
     if(cmd==='choose_chat_files'){window.images=args.images;return ['C:\\设计\\项目 1.png']}
     if(cmd==='audio_settings')return [{},[{id:1,w:1920,h:1080,x:0,y:0,primary:true},{id:2,w:1280,h:720,x:1920,y:0,primary:false}]];
     if(cmd==='share'){
      if(args.access==='standby')window.standbyStarts=(window.standbyStarts||0)+1;
      window.watch=args.watch;window.standby=args.access==='standby';window.desktopAccess=args.access;
      window.hostEvent=args.status.onmessage;
      if(window.standby && window.failListen){window.hostEvent('HOST_ERROR 无法监听');return}
      if(args.request){window.grant=args.request;window.hostEvent('REQUEST_READY '+'c'.repeat(64))}
      else if(args.watch)window.hostEvent('WATCH_READY '+'b'.repeat(64));
      else if(args.access)window.hostEvent('READY');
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
      if(q.op==='direct_add'){
       window.savedDirect=[q.value];
       args.events.onmessage({t:'direct_result',sid:q.sid,error:''});
       return;
      }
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
      if(q.op==='file')window.receive(q.path?
       {t:'file',sid:q.sid,source:q.path,image:true,name:'项目 1.png',size:128,id:'5',out:true}:
       {...q,t:'file',id:'3',out:true});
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
  const url=pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href;
  await page.goto(url+'?multi-ip');
  await click('#chats');
  await click('#chat-list .device-ips button:last-child');
  await click('#add-file');
  await click('#chat-send');
  assert.equal((await last()).op,'connect');
  assert.equal((await last()).ip,'100.64.0.42');
  // Switching the selected address cannot move a pending offer to a different session.
  await click('#chat-list .device-ips button:first-child');
  assert.equal(await get('#staged').textContent(),'');
  await event({t:'ready',ip:'100.64.0.42',local:'100.64.0.43',out:true,peer:'mr1-'+'b'.repeat(64),binding:'a'.repeat(64)});
  assert.deepEqual(await last(),{op:'file',sid:'s1',path:'C:\\设计\\项目 1.png'});
  assert.match(await get('#chat-title').innerText(),/192\.168\.2\.9/);
  console.log('File offers stay on the chosen device address');
  await page.goto(url+'?relay');
  await click('#in');
  await get('#service-manage').waitFor();
  await get('#driver-state').filter({hasText:'未检测到'}).waitFor();
  await click('#driver-guide');
  assert.match(await get('#driver-info').innerText(),/管理员/);
  await click('#driver-copy');
  assert.equal(await page.evaluate(()=>window.copied),'https://github.com/MolotovCherry/virtual-display-rs/releases/latest');
  await click('#driver-open');
  assert(await page.evaluate(()=>window.driverOpened));
  await click('#driver-guide');
  await page.evaluate(()=>{window.driverReady=true});
  await click('#driver-check');
  await get('#driver-state').filter({hasText:'已就绪'}).waitFor();
  assert(await get('#driver-source').isHidden());
  assert(await get('#service-relay').isDisabled());
  await get('#service-restrict').uncheck();
  await get('#service-relay').check();
  assert(await get('#service-restrict').isDisabled());
  assert(await get('#service-manage').isDisabled());
  await get('#relay-registration').fill('test-invitation');
  await get('#relay-status[data-online=false]').waitFor();
  assert(await get('#service-manage').isDisabled());
  await get('#relay-registration').fill('test-only-host-registration');
  page.once('dialog',d=>d.accept());
  await click('#service-manage');
  await get('#copy-relay').waitFor();
  assert.equal(await page.evaluate(()=>window.serviceRequest.relay),'test-only-host-registration');
  assert.equal(await get('#relay-registration').inputValue(),'');
  await click('#check-relay');
  await get('#relay-status[data-online=true]').waitFor();
  await click('#copy-relay');
  assert.equal(await page.evaluate(()=>window.copied),'test-invitation');
  await get('.machine-access').evaluate(e=>e.scrollIntoView({block:'end'}));
  await shot('relay-host');
  await get('#service-relay').uncheck();
  page.once('dialog',d=>d.accept());
  await click('#service-manage');
  assert.equal(await page.evaluate(()=>window.serviceRequest.relay),'');
  await click('#out');
  await click('#open-relay');
  await get('#relay-code').fill('invalid');
  await get('#relay-error').waitFor();
  assert(await get('#relay-connect').isDisabled());
  await get('#relay-code').fill('test-invitation');
  await get('#relay-target').waitFor();
  assert.equal(await page.evaluate(()=>window.relayAttempt),undefined);
  await get('#relay-password').fill('test-only-password');
  await shot('relay-controller');
  await click('#relay-connect');
  await page.waitForFunction(()=>window.relayAttempt?.mode==='password');
  assert.equal(await page.evaluate(()=>window.relayAttempt.secret),'test-only-password');
  await page.waitForFunction(()=>!document.querySelector('#relay-code').value);
  assert.equal(await get('#relay-password').inputValue(),'');
  await click('#open-relay');
  await get('#relay-code').fill('test-invitation-saved');
  await get('#relay-target').waitFor();
  assert.equal(await get('#relay-connect').textContent(),'免码连接');
  await click('#relay-connect');
  await page.waitForFunction(()=>window.relayAttempt?.mode==='trusted');
  assert.equal(await page.evaluate(()=>window.relayAttempt.secret),'');
  assert.doesNotMatch(await page.evaluate(()=>JSON.stringify([window.events,localStorage])),/test-only-|test-invitation/);
  await page.evaluate(()=>localStorage.clear());
  console.log('Manual relay choice, role separation, source restrictions and credential redaction passed');
  await page.goto(url+'?linux');
  await get('.chat-peer').first().waitFor();
  await get('.chat-peer').first().click();
  await shot('deepin-devices');
  await click('#chat-add');
  await get('#direct-input').fill('192.168.2.9');
  await get('#direct-input').press('Enter');
  await get('.direct-primary').waitFor();
  await shot('deepin-direct-add');
  await click('.direct-primary');
  await page.evaluate(()=>window.incoming({t:'direct_request',sid:'d1',name:'Office-PC',ip:'10.2.3.4',peer:'mr1-'+'b'.repeat(64),verified:false}));
  await get('#direct-request').waitFor();
  await shot('deepin-direct-request');
  await click('#direct-deny');
  await click('#out');await shot('deepin-remote');
  await click('#settings');await shot('deepin-settings');
  assert(await get('#clipboard-enabled').isChecked());
  await get('#clipboard-enabled').uncheck();
  assert.equal(await page.evaluate(()=>window.sharingText),false);
  await page.evaluate(data=>{window.report=data},contract.diagnosis);
  await click('#diagnose');await get('#diag-checks strong').first().waitFor();
  await shot('deepin-diagnostics');
  await page.keyboard.press('Escape');
  await click('#audio-settings');await get('#audio-outputs input').first().waitFor();
  await shot('deepin-audio');
  await page.keyboard.press('Escape');
  await click('#in');
  await get('#service-manage').waitFor();
  assert.equal(await get('#login-secret').count(),0);
  await shot('deepin-idle');
  assert.equal(await get('#virtual-driver').count(),0);
  await get('#policy-pass').check();
  await get('#new-password').fill('example-only');
  await click('#password-eye');
  assert.equal(await get('#new-password').getAttribute('type'),'text');
  await click('#password-eye');
  await get('.machine-access').evaluate(e=>e.scrollIntoView({block:'end'}));
  await shot('deepin-access');
  await click('#access-save');
  await get('#access-policy:enabled').waitFor();
  assert.equal(await page.evaluate(()=>window.standby),undefined);
  assert(!await get('#service-restrict').isChecked());
  await get('#service-restrict').check();
  await get('#service-password').check();
  page.once('dialog',d=>d.accept());
  await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'install',devices:[],password:true,restricted:true});
  await page.waitForFunction(()=>window.standby===true,null,{timeout:8000});
  assert.equal(await page.evaluate(()=>window.lastSave.password),'example-only');
  await page.evaluate(()=>{window.hostEvent('ADMITTED 192.168.2.9 1 password');window.hostEvent('CONNECTED 1')});
  await get('#host').evaluate(e=>e.scrollTo(0,0));
  await shot('deepin-peers');
  await page.evaluate(()=>window.desktopTransition('LOCKED'));
  assert.equal(await get('#new-password').count(),0);
  await page.evaluate(()=>window.desktopTransition('OPEN'));
  await get('#service-manage').waitFor();
  assert.equal(await page.evaluate(()=>window.unexpected),undefined);
  assert.deepEqual(errors,[]);
  await page.evaluate(()=>localStorage.clear());
  console.log('Deepin shared pages, login service, password, host and lock transition passed');
  assert.deepEqual(await page.evaluate(async()=> (await cliCommand({cmd:'host.capabilities'})).codecs),['h264','h265']);
  for(const scenario of ['linux-gdm','linux-wayland']){
    await page.goto(url+'?'+scenario);
    await click('#in');
    await get('#service-manage').waitFor();
    assert.match(await get('#service-risk').textContent(),/登录前和注销后无法连接/);
    assert.doesNotMatch(await get('#service-options h3').first().textContent(),/登录前/);
    assert.deepEqual(await page.evaluate(async()=> (await cliCommand({cmd:'host.capabilities'})).codecs),['h264']);
    if(scenario==='linux-wayland'){
      assert(await get('#service-manage').isDisabled());
      assert.match(await get('#service-status').textContent(),/X11/);
    }else assert(await get('#service-manage').isEnabled());
  }
  console.log('Linux X11 software codecs, GDM access scope and Wayland restrictions passed');
  for(const scenario of ['nics','linux-nics','unresolved']){
    await page.goto(url+'?'+scenario);
    await click('#in');
    await get('#listen-all').waitFor();
    assert.equal(await get('#listen-all').isChecked(),scenario.endsWith('nics'));
    if(scenario==='unresolved')assert.match(await get('#listen-hint').textContent(),/旧 IP.*重新选择/);
    else await get('#listen-selected').check();
    assert(await get('#access-save').isDisabled());
    await get('#listen-adapters input[value="ethernet"]').check();
    await get('#listen-adapters input[value="vpn"]').check();
    if(scenario==='nics'){
      for(const [size,columns] of [[width,3],[690,2],[430,1]]){
        await page.setViewportSize({width:size,height});
        const layout=await get('#listen-adapters').evaluate(grid=>{
          const pos=el=>{const {left,top}=el.getBoundingClientRect();return [Math.round(left),Math.round(top)]};
          return {overflow:grid.scrollWidth>grid.clientWidth,rows:Array.from(grid.children,label=>
            Array.from(label.children,pos))};
        });
        assert(!layout.overflow);
        const rows=layout.rows;
        assert.equal(new Set(rows.map(row=>row[0][0])).size,columns);
        // Compare the checkbox, name and IP with the first cell in the same column and row.
        rows.forEach((row,i)=>row.forEach(([x,y],part)=>{
          assert.equal(x,rows[i%columns][part][0]);
          assert.equal(y,rows[i-i%columns][part][1]);
        }));
      }
      await page.setViewportSize({width,height});
    }
    if(scenario==='linux-nics'){
      await page.evaluate(()=>{document.activeElement.blur();document.querySelector('main').scrollTop=0});
      await shot('deepin-nics');
    }
    await click('#access-save');
    await get('#access-policy:enabled').waitFor();
    assert.deepEqual(await page.evaluate(()=>window.lastSave.listen),{mode:'selected',ids:['ethernet','vpn']});
    assert(!await page.evaluate(()=>Object.hasOwn(window.lastSave,'ip')));
    await page.evaluate(async()=>{window.networkTest.adapters[0].addresses=['192.168.2.88'];await window.hostAccess.reload()});
    assert.match(await get('#listen-adapters').textContent(),/192.168.2.88/);
    assert.equal(await get('#listen-adapters input:checked').count(),2);
    assert(await get('#access-save').isDisabled());
    await get('#listen-all').check();
    assert(await get('#listen-adapters').isHidden());
    await click('#access-save');
    await get('#access-policy:enabled').waitFor();
    assert.deepEqual(await page.evaluate(()=>window.lastSave.listen),{mode:'all'});
    await page.evaluate(()=>localStorage.clear());
  }
  console.log('All adapters, explicit multi-selection, DHCP and unresolved migration passed');
  for(const state of ['residual','incomplete']){
    await page.goto(url+'?'+state);
    await click('#in');
    await get('#service-status').filter({hasText:state==='residual'?'旧目录':'安装不完整'}).waitFor();
    assert.equal(await page.evaluate(()=>window.standby),undefined);
    if(state==='incomplete'){
      assert(await get('#service-manage').isHidden());
      assert.match(await get('#service-remove').textContent(),/清理/);
      page.once('dialog',d=>d.dismiss());await click('#service-remove');
      assert.equal(await page.evaluate(()=>window.serviceRequest),undefined);
      page.once('dialog',d=>d.accept());await click('#service-remove');
      assert.equal(await page.evaluate(()=>window.serviceRequest.action),'remove');
      await get('#service-manage').waitFor();
    }
    assert.equal(await get('#service-manage').textContent(),'安装服务');
    assert(!await get('#service-password').isChecked());
    assert(await get('#service-restrict').isChecked());
    page.once('dialog',d=>d.accept());await click('#service-manage');
    assert.deepEqual(await page.evaluate(()=>window.serviceRequest),
      {action:'install',devices:[],password:false,restricted:true});
    await get('#service-manage').filter({hasText:'更新服务配置'}).waitFor();
  }
  console.log('Residual folder recovery and partial registration cleanup passed');
  for(const missingIp of [false,true]){
    await page.goto(url+(missingIp?'?outdated-ip':'?outdated'));
    await click('#in');
    await get('#service-remove').waitFor();
    assert(await get('#service-manage').isHidden());
    const notice=await get('#service-status').textContent();
    assert.match(notice,/版本不同.*一并升级.*无需先卸载服务.*备用连接/);
    assert.equal(notice.includes('IP 已不可用'),missingIp);
    page.once('dialog',d=>d.dismiss());await click('#service-remove');
    await click('#version');
    await get('#install-update').waitFor();
    assert.match(await get('#update-message').textContent(),/一并升级.*保留原有授权/);
    await click('#dismiss-update');
    await page.evaluate(()=>window.currentOnly=true);
    await click('#version');
    await get('#update-message').filter({hasText:'已是最新版本'}).waitFor();
    assert.match(await get('#update-message').textContent(),/同版或更高版本.*同步服务/);
    assert(await get('#install-update').isHidden());
    await click('#dismiss-update');
    assert.equal(await page.evaluate(()=>window.serviceRequest),undefined);
    assert.equal(await page.evaluate(()=>window.standbyStarts),undefined);
    await page.evaluate(()=>localStorage.clear());
  }
  console.log('Windows service version drift with and without an unavailable address passed');
  await page.goto(url);
  await get('.chat-peer').first().waitFor();
  assert(await get('#draft').isEnabled());
  assert.deepEqual(await page.evaluate(()=>window.commands),[{op:'listen',on:true}]);
  assert.equal(await get('#chat-listen').count(),0);
  assert.doesNotMatch(await get('.chat-empty').innerText(),/允许接收会话|发起会话|连接码/);
  await click('#chat-add');
  await get('#direct-input').fill('10.0.0.4');
  await click('#dial');
  assert.match(await get('#direct-error').innerText(),/添加设备/);
  await get('#direct-input').fill('192.168.2.9');
  await get('#direct-input').press('Enter');
  await get('.direct-primary').waitFor();
  await shot('windows-add-direct');
  await click('.direct-primary');
  assert.equal(await get('#direct').isVisible(),false);
  assert.match(await get('#chat-title').innerText(),/Office-PC/);
  await click('#chat-refresh');
  assert.deepEqual(await page.evaluate(()=>window.commands.map(c=>c.op)),['listen','direct_add']);
  await get('#draft').fill('保留草稿');
  await page.evaluate(()=>{window.missing=true;return window.tickDevices()});
  assert.match(await get('#chat-title').innerText(),/正在确认/);
  await page.evaluate(()=>window.tickDevices());
  assert.match(await get('#chat-title').innerText(),/离线/);
  assert(await get('#draft').isDisabled());
  await page.evaluate(()=>{window.missing=false;window.blocked=true;return window.tickDevices()});
  assert.match(await get('#chat-title').innerText(),/会话未响应/);
  await page.evaluate(()=>{window.blocked=false;return window.tickDevices()});
  assert(await get('#draft').isEnabled());
  assert.equal(await get('#draft').inputValue(),'保留草稿');
  const selectedPeer=await get('.chat-peer.current').elementHandle();
  await page.evaluate(()=>window.tickDevices());
  assert(await selectedPeer.evaluate(el=>el.isConnected));
  await get('#draft').fill('');
  await shot('device-home');
  await page.evaluate(()=>window.renamePeer('好奇的水獭'));
  await click('#chat-refresh');
  assert.match(await get('#chat-title').innerText(),/好奇的水獭/);
  await get('#chat-search').fill('水獭');
  assert.equal(await get('.chat-peer').count(),1);
  await get('#chat-search').fill('');
  await page.evaluate(()=>window.renamePeer('Office-PC'));
  await click('#chat-refresh');
  await get('#draft').fill('你好');
  await get('#draft').press('Enter');
  assert.equal((await last()).op,'connect');
  await event({t:'closed',ip:'192.168.2.9',out:true});
  assert.equal(await get('#draft').inputValue(),'你好');
  await get('#draft').press('Enter');
  await event({t:'closed',ip:'192.168.2.9',out:true,upgrade:true});
  assert.match(await get('#info').textContent(),/更新到最新版/);
  assert.equal(await get('#draft').inputValue(),'你好');
  await get('#draft').press('Enter');
  await get('.chat-peer').nth(1).click();
  const peer='mr1-'+'b'.repeat(64),binding='a'.repeat(64);
  await event({t:'ready',ip:'192.168.2.9',local:'192.168.2.10',out:true,peer,binding,verified:false});
  assert.deepEqual(await last(),{op:'text',sid:'s1',text:'你好'});
  assert.match(await get('#chat-title').innerText(),/RK3588-01/);
  await get('.chat-peer').first().click();
  assert.equal(await get('#verify-peer').textContent(),'未核验');
  await click('#verify-peer');
  assert.equal(await get('.peer-key').textContent(),peer);
  await click('#peer-check');
  assert.equal((await last()).op,'verify_show');
  await event({t:'verify_code',code:'07364028',token:'test'});
  assert.match(await get('#conversation-box').innerText(),/07364028/);
  await event({t:'verify_confirm',token:'test'});
  await click('#confirm-peer');
  assert.equal((await last()).op,'verify_approve');
  await event({t:'verified',peer});
  assert.equal(await get('#verify-peer').textContent(),'已验证');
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
  const sample=require('node:fs').readFileSync(path.join(__dirname,'fixtures/chat-day.png'));
  const picture=sample.toString('base64');
  await event({t:'file',name:'海岸灯塔.png',image:true,size:sample.length,id:'2',out:false});
  assert.equal(await get('.file-card button').count(),2);
  await event({t:'done',id:'2',picture});
  await get('.chat-picture img').evaluate(img=>img.decode());
  assert.equal(await get('#conversation-box').isVisible(),false);
  assert(!await page.evaluate(()=>window.commands.some(c=>['accept','save_image'].includes(c.op))));
  const imageBtn=name=>get('.picture-card').first().getByRole('button',{name,exact:true});
  const fileBtn=name=>get('.transfer-card').first().getByRole('button',{name,exact:true});
  const dir='C:\\Users\\Lin\\Documents\\mini-remote\\received';
  assert.equal(await imageBtn('打开所在目录').count(),0);
  assert(await get('.picture-card').evaluate(c=>c.querySelector('.file-tools').getBoundingClientRect().bottom<=c.querySelector('img').getBoundingClientRect().top+.1));
  await imageBtn('另存为').hover();
  await get('.transfer-hint').waitFor();
  assert.equal(await get('.transfer-hint').innerText(),'另存为');
  await imageBtn('另存为').click();
  assert.equal(await page.evaluate(()=>window.chooseName),'海岸灯塔.png');
  assert(!await page.evaluate(()=>window.commands.some(c=>c.op==='save_image')));
  await imageBtn('放大预览').click();assert.equal((await last()).op,'preview');
  await event({t:'preview',id:'2',data:picture});await get('#picture').waitFor();
  await get('#conversation-box').getByRole('button',{name:'另存为'}).click();
  assert(!await get('#conversation-box').isVisible());
  await page.evaluate(()=>{
   Object.defineProperty(navigator,'clipboard',{value:{write:async([item])=>{window.copied=(await item.getType('image/png')).size}}});
  });
  await imageBtn('复制图片').click();assert.equal((await last()).op,'copy_image');
  await event({t:'copy_image',id:'2',data:picture});await page.waitForFunction(()=>window.copied>0);
  await event({t:'file',id:'4',name:'测试计划.pdf',size:2000*1048576,out:false});
  await get('#toast').waitFor({state:'hidden'});
  await shot('device-chat');
  await page.setViewportSize({width:1024,height:810});
  await shot('device-chat-wide');
  await page.setViewportSize({width,height});
  await event({t:'text',text:'<b>测试</b>\n请发一份文档。'});
  assert.equal(await get('.chat-message span b').count(),0);
  await imageBtn('保存原图').click();assert.deepEqual(await last(),{op:'save_image',id:'2',dir,sid:'s1'});
  await event({t:'saved',id:'2',name:'photo (1).png',path:dir+'\\photo (1).png'});
  assert.match(await get('.image-meta').innerText(),/已保存/);
  await imageBtn('打开所在目录').click();assert.equal(await page.evaluate(()=>window.reveal),dir+'\\photo (1).png');
  await page.evaluate(()=>window.saveTarget=['D:\\作品','构图.png']);
  await imageBtn('另存为').click();
  assert.deepEqual(await last(),{op:'save_image',sid:'s1',id:'2',dir:'D:\\作品',name:'构图.png'});
  await event({t:'saved',id:'2',name:'构图.png',path:'D:\\作品\\构图.png'});
  await fileBtn('接收').click();
  assert.deepEqual(await last(),{op:'accept',sid:'s1',id:'4',dir});
  await event({t:'error',id:'4',retry:true,message:'不能写入'});
  assert(await fileBtn('重试接收').isEnabled());
  await page.evaluate(()=>window.saveTarget=['D:\\归档','验收.pdf']);
  await fileBtn('另存为').click();
  assert.deepEqual(await last(),{op:'accept',sid:'s1',id:'4',dir:'D:\\归档',name:'验收.pdf'});
  await event({t:'started',id:'4'});
  await event({t:'progress',id:'4',bytes:835*1048576,bytes_per_second:18350080,eta_seconds:67});
  assert.match(await get('.transfer-rate').innerText(),/17\.5 MB\/s\s*剩余 1 分 7 秒/);
  await shot('transfer-rate');
  await event({t:'progress',id:'4',bytes:835*1048576,bytes_per_second:0,eta_seconds:null});
  assert.match(await get('.transfer-rate').innerText(),/0 B\/s\s*剩余 估算中/);
  await fileBtn('暂停传输').click();assert.equal((await last()).op,'pause');
  assert.doesNotMatch(await get('#info').textContent(),/不能写入/);
  await event({t:'paused',id:'4',paused:true});await event({t:'progress',id:'4',bytes:980*1048576});
  assert.match(await get('.file-status').innerText(),/已暂停.*49%/);
  assert.equal(await get('.transfer-rate').count(),0);
  await fileBtn('继续传输').click();assert.equal((await last()).op,'resume');
  await event({t:'paused',id:'4',paused:false});
  assert.match(await get('.transfer-rate').innerText(),/测速中/);
  await fileBtn('取消传输').click();await click('#modal-close');assert.equal((await last()).op,'resume');
  await event({t:'done',id:'4',name:'验收.pdf',path:'D:\\归档\\验收.pdf'});
  assert.equal(await get('.transfer-rate').count(),0);
  await fileBtn('打开所在目录').click();assert.equal(await page.evaluate(()=>window.reveal),'D:\\归档\\验收.pdf');
  await fileBtn('另存为').click();assert.equal((await last()).op,'save_copy');
  await event({t:'saved',id:'4',name:'验收 (1).pdf',path:'D:\\归档\\验收 (1).pdf'});
  await click('#chat-inbox');assert.equal(await page.evaluate(()=>window.reveal),null);
  await page.evaluate(()=>{
   const {x,y}=document.getElementById('messages').getBoundingClientRect();
   window.nativeDrop({payload:{type:'drop',paths:['C:\\设计\\大文件.zip'],
    position:{x:(x+10)*devicePixelRatio,y:(y+10)*devicePixelRatio}}});
  });
  assert.match(await get('#staged').innerText(),/大文件\.zip/);
  await get('#staged [aria-label="移除附件"]').click();
  await click('#add-image');assert(await page.evaluate(()=>window.images));
  await click('#chat-send');await page.waitForFunction(()=>window.commands.at(-1).op==='file');
  assert.equal((await last()).path,'C:\\设计\\项目 1.png');
  await event({t:'done',id:'5',picture});
  await get('.picture-card').last().getByRole('button',{name:'打开所在目录'}).click();
  assert.equal(await page.evaluate(()=>window.reveal),'C:\\设计\\项目 1.png');
  await page.evaluate(()=>{
   const dt=new DataTransfer();dt.items.add(new File(['hello'],'文档.txt',{type:'text/plain'}));
   document.getElementById('messages').dispatchEvent(new DragEvent('drop',{bubbles:true,dataTransfer:dt}));
  });
  await click('#chat-send');
  await page.waitForFunction(()=>window.commands.at(-1).blob);
  const file=await last();assert.equal(file.name,'文档.txt');
  await event({t:'read',id:'3',blob:file.blob,offset:0,length:5});
  await page.waitForFunction(()=>window.raw);
  assert.deepEqual(await page.evaluate(()=>window.raw),{
   headers:{'x-chat-sid':'s1','x-chat-id':'3','x-chat-offset':'0'},data:[104,101,108,108,111]
  });
  await event({t:'done',id:'3'});
  await click('#chat-files');assert.equal(await get('.file-card').count(),2);
  await get('.file-card').first().getByRole('button',{name:'定位到消息'}).click();
  await click('#offer-view');await get('#shared-display').selectOption('2');await click('#watch-invite');
  assert.equal((await last()).screen,2);
  assert.equal(await get('#conversations svg path[d="undefined"]').count(),0);
  await event({t:'answer',id:'screen',yes:true});
  await page.waitForFunction(()=>window.commands.at(-1).op==='ticket');
  assert.equal(await page.evaluate(()=>window.watch.screen.id),2);
  assert.deepEqual(await page.evaluate(()=>window.watch.source),{expected:peer,binding,invite:'screen',display:2});
  await page.evaluate(()=>{window.hostEvent('ADMITTED 192.168.2.9 1 watch');window.hostEvent('CONNECTED 1')});
  assert.match(await get('#sharing').innerText(),/仅观看/);
  assert(!JSON.stringify(await page.evaluate(()=>window.events)).includes('b'.repeat(64)));
  await click('#end-share');
  await page.setViewportSize({width:430,height:440});
  await shot('device-narrow');
  for(const q of ['#conversations','.chat-body','.chat-actions']){
   assert(await get(q).evaluate(el=>el.scrollWidth<=el.clientWidth+1),q);
  }
  await event({t:'closed',out:true});
  assert.equal(await imageBtn('复制图片').count(),0);
  await fileBtn('另存为').click();
  assert.equal((await last()).source,'D:\\归档\\验收 (1).pdf');
  await click('#chat-back');await click('#chat-local');
  const addRequest=sid=>page.evaluate(({sid,peer})=>window.incoming({
    t:'direct_request',sid,name:'Office-PC',ip:'10.2.3.4',peer,verified:false
  }),{sid,peer});
  await addRequest('direct-no');
  await get('#direct-request').waitFor();
  assert(await get('#direct-deny').evaluate(b=>b===document.activeElement));
  assert.match(await get('#direct-from').innerText(),/Office-PC · 10.2.3.4/);
  assert.match(await get('#direct-request').innerText(),/远程控制仍需单独授权/);
  await click('#direct-deny');
  assert.deepEqual(await last(),{op:'direct_reply',sid:'direct-no',allow:false,busy:false});
  await addRequest('direct-cancelled');
  await page.evaluate(()=>window.incoming({t:'direct_end',sid:'direct-cancelled',accepted:false}));
  assert(!await get('#direct-request').isVisible());
  await addRequest('direct-yes');
  await get('#direct-request').waitFor();
  await shot('windows-direct-request');
  await click('#direct-allow');
  assert.deepEqual(await last(),{op:'direct_reply',sid:'direct-yes',allow:true,busy:false});
  assert.equal(await page.evaluate(()=>window.grant),undefined);
  const request=sid=>page.evaluate(({sid,peer})=>window.incoming({
    t:'control_request',sid,ip:'192.168.2.9',local:'192.168.2.10',peer,verified:false
  }),{sid,peer});
  await request('deny');
  assert.deepEqual(await page.evaluate(()=>window.events.at(-1).host.requests),[{id:'r-deny',ip:'192.168.2.9'}]);
  assert(await get('#control-deny').evaluate(b=>b===document.activeElement));
  await click('#control-deny');
  assert.deepEqual(await last(),{op:'close',sid:'deny'});
  await request('aborted');
  await page.evaluate(()=>window.incoming({t:'closed',sid:'aborted',out:false}));
  assert(!await get('#control-request').isVisible());
  assert.equal(await page.evaluate(()=>window.grant),undefined);
  await page.setViewportSize({width,height});
  await request('approved');
  if(process.env.MINI_UI_PREVIEW)await get('#toast').waitFor({state:'hidden'});
  await shot('windows-request');
  await click('#control-allow');
  await page.waitForFunction(()=>window.commands.at(-1).op==='permit_control');
  assert.deepEqual(await last(),{op:'permit_control',sid:'approved',key:'c'.repeat(64)});
  assert.deepEqual(await page.evaluate(()=>window.grant),{remote:'192.168.2.9',expected:peer});
  assert(!JSON.stringify(await page.evaluate(()=>window.events)).includes('c'.repeat(64)));
  await page.evaluate(()=>{window.hostEvent('ADMITTED 192.168.2.9 1 request');window.hostEvent('CONNECTED 1')});
  await request('busy');
  assert.deepEqual(await last(),{op:'close',sid:'busy'});
  await click('#end-share');
  await page.setViewportSize({width:430,height:440});
  await click('#settings');await click('#settings-access');
  assert(await get('#host #access-policy').isVisible());
  assert.equal(await get('dialog[open]').count(),0);
  await get('#policy-pass').check();
  assert.equal(await get('#policy-confirm').count(),0);
  assert.equal(await get('#rdp-settings').count(),0);
  assert(!await get('#policy-trust').isChecked());
  assert(await get('#service-manage').isDisabled());
  assert.equal(await get('#service-manage').textContent(),'安装服务');
  await page.evaluate(()=>{window.failListen=true});
  await click('#random-password');
  assert.equal(await get('#new-password').getAttribute('type'),'text');
  await click('#password-eye');
  assert.equal(await get('#new-password').getAttribute('type'),'password');
  await click('#access-save');
  await get('#access-policy:enabled').waitFor();
  // No machine grants are inferred by a desktop-only service install.
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'install',devices:[],password:false,restricted:false});
  await page.evaluate(()=>{delete window.serviceRequest});
  await page.evaluate(async()=>{window.rdp=true;await window.hostAccess.reload()});
  await page.waitForFunction(()=>document.querySelector('#host-recovery').textContent.includes('RDP'));
  await page.evaluate(async()=>{window.rdp=false;await window.hostAccess.reload()});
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
  // Service restart while the user is away. No tab change, host.resume or policy write.
  const beforeRestart=await page.evaluate(()=>{
    window.broker='stopped';
    window.hostEvent('HOST_ERROR 服务暂不可用');
    return window.standbyStarts;
  });
  await page.waitForFunction(()=>accessPolicy.service==='stopped'&&!sharing);
  const checks=await page.evaluate(()=>window.serviceChecks||0);
  await page.waitForFunction(n=>window.serviceChecks>n,checks,{timeout:6500});
  assert.equal(await page.evaluate(()=>window.standbyStarts),beforeRestart);
  await page.evaluate(()=>{window.broker='ready'});
  await page.waitForFunction(n=>window.standbyStarts===n+1&&standbyIdle,beforeRestart,{timeout:7500});
  assert.equal(await page.evaluate(()=>window.serviceRequest),undefined);
  await page.evaluate(()=>{window.failSave=true;window.failStop=true});
  await click('#settings');await page.evaluate(()=>window.openAccess());
  assert(await get('#host #access-policy').isVisible());
  await get('#new-password').fill('test-failed-save');
  page.once('dialog',d=>d.accept());
  await click('#access-save');
  assert(await get('#end-share').isEnabled());
  assert(await get('#access-warning').textContent());
  await click('#access-cancel');
  await page.evaluate(()=>{window.failSave=false});
  await page.evaluate(()=>window.hostEvent('APPROVE bind_password 192.168.2.9 12345678 OFFICE 3'));
  assert(await get('#allow').isVisible()&&await get('#trust-once').isVisible());
  await page.evaluate(()=>{window.rejectReply=true});
  await click('#allow');
  assert(await get('#approval').isVisible());
  await page.evaluate(()=>{window.rejectReply=false});
  await click('#trust-once');assert.deepEqual(await page.evaluate(()=>window.decision),{request:3,allow:true,trust:true});
  await page.evaluate(()=>{window.hostEvent('ADMITTED 192.168.2.9 1 trusted');window.hostEvent('CONNECTED 1')});
  await click('#out');
  await click('#open-relay');
  await get('#relay-code').fill('test-invitation-saved');
  await get('#relay-target').waitFor();
  await click('#relay-connect');
  await page.waitForFunction(()=>window.relayAttempt?.mode==='trusted');
  assert.equal(await page.evaluate(()=>hostSession.peers.size),1);
  await click('#settings');await click('#settings-access');
  assert(await get('#host #access-policy').isVisible());
  assert(await get('#peers').isVisible());
  assert(await get('#peers').evaluate(el=>el.offsetTop<document.querySelector('#access-policy').offsetTop));
  assert(await get('#new-password').isDisabled());
  await click('#local-edit');
  await get('#new-password').fill('pending-changes');
  assert(await get('#disconnect-existing').isVisible());
  assert(!await get('#disconnect-existing').isChecked());
  assert(await get('#password-eye').isDisabled());
  page.once('dialog',d=>d.dismiss());
  await click('#access-save');
  assert(await get('#peers').isVisible());
  assert.equal(await get('#new-password').inputValue(),'pending-changes');
  page.once('dialog',d=>d.accept());
  await click('#access-save');
  await page.waitForFunction(()=>window.editor===null);
  assert.equal(await page.evaluate(()=>window.editedWith),91);
  assert(await get('#peers').isVisible());
  assert(await get('#new-password').isDisabled());
  await click('#local-edit');
  await get('#new-password').fill('discard-me');
  await click('#access-cancel');
  assert(await get('#new-password').isDisabled());
  await page.evaluate(()=>{window.failStop=false});
  await click('#local-edit');
  await get('#new-password').fill('rotate-disconnect');
  await get('#disconnect-existing').check();
  page.once('dialog',d=>d.accept());
  await click('#access-save');
  await get('#peers').waitFor({state:'hidden'});
  await get('#access-policy:enabled').waitFor();
  // A Windows background controller is guarded even without a visible peer.
  await page.evaluate(()=>window.backgroundController=true);
  await get('#local-edit').waitFor();
  assert(await get('#new-password').isDisabled());
  await click('#local-edit');
  await get('#new-password').fill('unsaved');
  await click('#out');
  await page.waitForFunction(()=>window.editor===null);
  await page.evaluate(()=>window.backgroundController=false);
  await click('#in');
  await get('#new-password:enabled').waitFor();
  assert(await get('#access-policy').isVisible());
  assert.equal(await get('#new-password').inputValue(),'');
  assert(await get('#policy-trust').isChecked());
  assert(await get('#service-manage').isEnabled());
  await get('#grants button').first().click();
  assert.equal(await get('#grants button').first().textContent(),'恢复连接');
  await click('#access-cancel');
  assert.equal(await get('#grants button').first().textContent(),'暂停');
  await get('#service-grants input').check();
  page.once('dialog',d=>d.dismiss());await click('#service-manage');
  assert.equal(await page.evaluate(()=>window.serviceRequest),undefined);
  await page.evaluate(()=>window.cancelElevation=true);
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.match(await get('#service-status').textContent(),/取消/);
  await page.evaluate(()=>window.cancelElevation=false);
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'update',devices:['12345678abcdef01'],password:false,restricted:false});
  await get('#access-policy:enabled').waitFor();
  assert.equal(await get('#service-manage').textContent(),'更新服务配置');
  assert(await get('#service-grants input').isChecked());
  assert(!await get('#service-password').isChecked());
  await get('#service-password').check();
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'update',devices:['12345678abcdef01'],password:true,restricted:false});
  await get('#access-policy:enabled').waitFor();
  assert(await get('#service-password').isChecked());
  await get('#new-password').fill('changed-password');
  assert(await get('#service-manage').isDisabled());
  page.once('dialog',d=>d.accept());await click('#access-save');
  await get('#access-policy:enabled').waitFor();
  assert(!await get('#service-password').isChecked());
  assert.match(await get('#service-password-hint').textContent(),/原密码已失效/);
  await get('#service-grants input').uncheck();
  assert(await get('#service-manage').isEnabled());
  await get('#service-password').check();
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'update',devices:[],password:true,restricted:false});
  await get('#access-policy:enabled').waitFor();
  page.once('dialog',d=>d.accept());await click('#service-remove');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'remove',devices:[],password:false,restricted:false});
  await get('#access-policy:enabled').waitFor();
  await get('#grants button').first().click();
  page.once('dialog',d=>d.accept());await click('#access-save');
  assert.deepEqual(await page.evaluate(()=>window.lastSave.edits),[{id:'12345678abcdef01',action:'pause'}]);
  // A clean install has no device grants. Saving a password must not opt in.
  await page.goto(pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href+'?password');
  await click('#in');
  assert(await get('#service-password').isDisabled());
  await get('#policy-pass').check();
  assert(await get('#password-eye').isDisabled());
  await get('#new-password').fill('not-for-storage');
  if(process.env.MINI_UI_PREVIEW){
    await page.setViewportSize({width:960,height:664});
    await page.evaluate(()=>document.querySelector('main').scrollTop=0);
    await shot('windows-password');
    await page.setViewportSize({width:430,height:440});
  }
  await click('#password-eye');
  assert.equal(await get('#new-password').getAttribute('type'),'text');
  assert.equal(await get('#password-eye').getAttribute('aria-label'),'隐藏密码');
  await click('#password-eye');
  assert.equal(await get('#new-password').inputValue(),'not-for-storage');
  assert.equal(await get('#new-password').getAttribute('type'),'password');
  await click('#password-eye');
  await click('#out');await click('#in');
  assert.equal(await get('#new-password').inputValue(),'');
  assert(!await get('#policy-pass').isChecked());
  await get('#policy-pass').check();
  await get('#new-password').fill('fresh-password');
  assert.equal(await get('#new-password').getAttribute('type'),'password');
  assert(await get('#service-manage').isDisabled());
  await click('#access-save');
  await get('#access-policy:enabled').waitFor();
  assert.equal(await get('#service-grants input').count(),0);
  assert(!await get('#policy-trust').isChecked());
  assert(!await get('#service-password').isChecked());
  assert(await get('#service-manage').isEnabled());
  await get('#service-password').check();
  assert(await get('#service-manage').isEnabled());
  assert(await get('#access-policy').evaluate(el=>el.scrollWidth<=el.clientWidth));
  await page.setViewportSize({width:width,height:Math.max(1020,height)});
  await page.evaluate(()=>document.querySelector('main').scrollTop=0);
  if(process.env.MINI_UI_PREVIEW)await get('#toast').waitFor({state:'hidden'});
  await shot('windows-unattended');
  page.once('dialog',d=>d.accept());await click('#service-manage');
  assert.deepEqual(await page.evaluate(()=>window.serviceRequest),{action:'install',devices:[],password:true,restricted:false});
  await get('#access-policy:enabled').waitFor();
  assert.match(await get('#access-summary').textContent(),/长期密码/);
  assert(await get('#service-password').isChecked());
  assert.equal(await get('#service-enroll').count(),0);
  // Rebuild the local page from saved service state after a password-only install.
  await click('#out');await click('#in');
  await get('#service-remove').waitFor();
  assert.equal(await get('#service-manage').textContent(),'更新服务配置');
  assert.match(await get('#service-status').textContent(),/服务运行中/);
  assert(await get('#service-password').isChecked());
  await page.waitForFunction(()=>window.standby===true,null,{timeout:8000});
  await page.evaluate(()=>{window.hostEvent('ADMITTED 192.168.2.9 1 password');window.hostEvent('CONNECTED 1');window.hostEvent('LEFT 1');window.hostEvent('READY')});
  assert.equal(await get('#end-share').textContent(),'暂停访问');
  await get('#policy-pass').uncheck();
  page.once('dialog',d=>d.accept());await click('#access-save');
  await get('#access-policy:enabled').waitFor();
  assert(await get('#service-password').isDisabled()&&await get('#service-manage').isDisabled());
  // A pause saved while the broker was down takes precedence over recovery.
  await page.goto(url+'?paused-restart');
  await page.waitForFunction(()=>accessPolicy.service==='stopped');
  await page.evaluate(()=>window.recoverPaused());
  await page.waitForFunction(()=>accessPolicy.service==='ready'&&hostPaused,null,{timeout:7500});
  assert.equal(await page.evaluate(()=>window.standbyStarts||0),0);
  console.log('Tray re-registration after service restart and paused policy passed');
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
