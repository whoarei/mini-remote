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
        {name:'好奇的水獭',ip:'192.168.1.10',id:'new',password:true,enroll_v2:true,utf8_name:true},
        {name:'Old',ip:'192.168.1.11',id:'old',password:true},
        {name:'Invite',ip:'192.168.1.12',index:'04',enroll_v2:true},
        {name:'Temporary',ip:'192.168.1.13',index:'13',temporary_only:true},
        {name:'Legacy',ip:'192.168.1.14',index:'14'}
      ];
      window.feed=[];
      window.__TAURI__={
        app:{getVersion:async()=>version},
        window:{getCurrentWindow:()=>({isVisible:async()=>true})},
        core:{Channel:class {},invoke:async(cmd,args)=>{
          if(cmd==='local_desktop')return {name:'local',addresses:['192.168.1.20']};
          if(cmd==='list_devices')return window.rows;
          if(cmd==='check_update')return {available:false};
          if(cmd==='cli_publish')window.feed.push(args.state);
          if(cmd==='connect'){
            window.last=args.request;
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
    await select(1);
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
    assert.equal(await page.evaluate(()=>window.last.utf8Name),true);
    assert.equal(await page.evaluate(()=>window.last.name),'好奇的水獭');
    assert.match(await page.textContent('#toast'),/未绑定/);
    // A transient status must leave device controls readable and clickable.
    assert(await page.locator('#toast').evaluate(el=>
      el.getBoundingClientRect().top>=document.querySelector('main').getBoundingClientRect().bottom));
    assert.equal(await page.locator('#toast').evaluate(el=>getComputedStyle(el).pointerEvents),'none');
    await remember.check();
    await page.evaluate(()=>{window.rows[0].enroll_v2=false});
    await page.click('#refresh');
    assert(!await remember.isChecked() && !await remember.isVisible());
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
