// Run with Node + Playwright on Windows. No LAN or real credentials.
const {chromium} = require('playwright');
const assert = require('node:assert/strict');
const {pathToFileURL} = require('node:url');
const path = require('node:path');

async function run() {
  const browser = await chromium.launch({channel:'msedge'});
  try {
    const page = await browser.newPage({viewport:{width:430, height:440}});
    page.setDefaultTimeout(4000);
    const errors = [];
    page.on('pageerror', e=>errors.push(e.message));
    await page.addInitScript(version=>{
      window.rows = [
        {name:'好奇的水獭',os:'windows',ip:'192.168.1.10',id:'new',password:true,enroll_v2:true,utf8_name:true},
        {name:'Office-PC',os:'windows',ip:'192.168.1.11',id:'old',password:true},
        {name:'RK3588-01',os:'linux',ip:'192.168.1.12',index:'04',enroll_v2:true},
        {name:'Studio-PC',os:'windows',ip:'192.168.1.13',index:'13',temporary_only:true},
        {name:'RK3588-02',os:'linux',ip:'192.168.1.14',index:'14'}
      ];
      window.feed=[];
      window.__TAURI__={
        app:{getVersion:async()=>version},
        window:{getCurrentWindow:()=>({isVisible:async()=>true})},
        core:{Channel:class {},invoke:async(cmd,args)=>{
          if(cmd==='local_desktop')return {name:'local',addresses:['192.168.1.20']};
          if(cmd==='list_devices')return structuredClone(window.rows);
          if(cmd==='check_update')return {available:false,current:version,latest:version};
          if(cmd==='cli_publish')window.feed.push(args.state);
          if(cmd==='connect'){
            window.last=args.request;
            if(window.denied){
              const {message,changes}=window.denied;
              delete window.denied;
              Object.assign(window.rows[0],changes);
              throw message;
            }
            if(args.request.mode==='enroll_password')args.status.onmessage('ACCESS_ONCE');
            args.status.onmessage('CONNECTED '+args.request.ip);
            return new Promise(resolve=>{window.done=resolve});
          }
          if(cmd==='disconnect')window.done('closed');
        }}
      };
    }, require('../client/tauri.conf.json').version);
    await page.goto(pathToFileURL(path.resolve(__dirname,'../client/ui/index.html')).href);
    await page.click('#out');
    const select=n=>page.click('.device:nth-child('+n+') .select');
    const remember=page.locator('#remember');
    async function submit(mode) {
      await page.click('#connect');
      await page.waitForSelector('#disconnect');
      assert.equal(await page.evaluate(()=>window.last.mode),mode);
      assert(!await remember.isChecked());
      assert.equal(await page.inputValue('#password'),'');
      await page.click('#disconnect');
      await page.waitForSelector('#disconnect',{state:'hidden'});
    }
    await page.fill('#code','192.168.1.19');
    await page.click('#connect');
    assert.equal(await page.textContent('#connect span'),'请求控制');
    await submit('request');
    assert.equal(await page.evaluate(()=>window.last.ip),'192.168.1.19');
    await select(1);
    await submit('request');
    assert.equal(await page.evaluate(()=>window.last.code),'');
    assert(await remember.isVisible() && !await remember.isChecked());
    await remember.check();
    await page.click('#use-code');
    assert(!await remember.isChecked());
    await page.click('#use-password');
    await page.fill('#password','test-secret');
    await submit('password');
    await remember.check();
    await page.fill('#password','test-secret');
    await submit('enroll_password');
    assert.equal(await page.evaluate(()=>window.last.id),'');
    assert.equal(await page.evaluate(()=>window.last.utf8Name),true);
    assert.equal(await page.evaluate(()=>window.last.name),'好奇的水獭');
    assert.match(await page.textContent('#toast'),/未绑定/);
    // A transient status must leave device controls readable and clickable.
    assert(await page.locator('#toast').evaluate(el=>
      el.getBoundingClientRect().top>=document.querySelector('main').getBoundingClientRect().bottom));
    assert.equal(await page.locator('#toast').evaluate(el=>getComputedStyle(el).pointerEvents),'none');
    // A saved key is local. The host advertises whether *any* grant is usable.
    await page.evaluate(()=>Object.assign(window.rows[0],{saved:true,trusted:true}));
    await page.click('#refresh');
    await select(1);
    assert(!await remember.isVisible() && !await page.isVisible('#password'));
    await page.evaluate(()=>{delete window.rows[0].trusted});
    await page.click('#refresh');
    assert(await page.isVisible('#password') && !await page.isVisible('#use-trusted'));
    assert(await remember.isVisible() && !await remember.isChecked());
    await select(1);
    assert(!await page.isVisible('#use-trusted'));
    await remember.check();
    await page.fill('#password','test-secret');
    if(process.env.MINI_UI_PREVIEW){
      await page.setViewportSize({width:950,height:600});
      await page.locator('#toast').waitFor({state:'hidden',timeout:5500});
      await page.screenshot({animations:'disabled',path:path.join(process.env.MINI_UI_PREVIEW,'windows-enroll.png')});
      await page.setViewportSize({width:430,height:440});
    }
    await submit('enroll_password');
    assert.equal(await page.evaluate(()=>window.last.id),'new');
    // Another controller may still be trusted. Explicit password enrollment
    // should remain possible without deleting this controller's saved key.
    await page.evaluate(()=>{window.rows[0].trusted=true});
    await page.click('#refresh');
    await select(1);
    await page.click('#use-password');
    assert(await page.isVisible('#use-trusted') && await remember.isVisible());
    assert(!await remember.isChecked());
    await remember.check();
    await page.evaluate(()=>{window.rows[0].enroll_v2=false});
    await page.click('#refresh');
    assert(!await remember.isChecked() && !await remember.isVisible());
    // The host still advertises trusted=true because it trusts a different PC.
    await page.evaluate(()=>{
      Object.assign(window.rows[0],{trust_status:true, trusted:true, saved:true, enroll_v2:true});
      Object.assign(window.rows[1],{trust_status:true, trusted:true, saved:true});
    });
    await page.click('#refresh');
    const first=page.locator('.device').first();
    // Changing another controller's grant must not alter the selected form.
    await select(1);
    await page.click('#use-password');
    await remember.check();
    await page.evaluate(()=>{window.rows[0].trusted=false});
    await page.click('#refresh');
    assert(await remember.isChecked() && await page.isVisible('#use-trusted'));
    await page.evaluate(()=>{window.rows[0].trusted=true});
    await page.click('#refresh');
    const deny=async(message,changes)=>{
      await page.evaluate(x=>{window.denied=x},{message,changes});
      await first.locator('.quick').click();
      await page.waitForFunction(text=>document.querySelector('#info').textContent===text,message);
      assert.equal(await page.evaluate(()=>window.last.mode),'trusted');
      assert.equal(await page.locator('.device').nth(1).locator('.state').textContent(),'已绑定');
    };
    await deny('网络中断',{});
    assert.equal(await first.locator('.state').textContent(),'已绑定');
    await deny('对方暂停了本机的免码访问',{trust_paused:true});
    assert.equal(await first.locator('.state').textContent(),'免码已暂停');
    assert.equal(await first.locator('.quick').textContent(),'重试');
    const cliDevices=()=>page.evaluate(()=>cliCommand({cmd:'devices'}));
    assert.equal((await cliDevices())[0].trusted,false);
    await deny('对方已移除本机的可信授权',{trust_paused:false,saved:false});
    assert.equal(await first.locator('.state').textContent(),'长期密码');
    assert.equal((await cliDevices())[0].trusted,false);
    assert.equal((await cliDevices())[1].trusted,true);
    assert(await remember.isVisible() && !await remember.isChecked() && !await page.isVisible('#use-trusted'));
    await remember.check();
    await page.fill('#password','test-secret');
    await submit('enroll_password');
    assert.equal(await page.evaluate(()=>window.last.id),'');
    await select(2);
    assert(!await remember.isVisible());
    await select(3);
    await page.fill('#code','001122');
    await remember.check();
    await submit('enroll_code');
    assert.equal(await page.evaluate(()=>window.last.utf8Name),undefined);
    assert.equal(await page.evaluate(()=>window.last.code),'04001122');
    await select(4);
    assert(!await remember.isVisible());
    await select(5);
    await page.fill('#code','001122');
    await remember.check();
    await submit('enroll');
    assert(!/test-secret|001122/.test(await page.evaluate(()=>JSON.stringify(window.feed))));
    assert.deepEqual(errors,[]);
    console.log('Enrollment UI, one-time approval, compatibility and redaction passed');
  } finally {await browser.close()}
}
run().catch(e=>{console.error(e);process.exitCode=1});
