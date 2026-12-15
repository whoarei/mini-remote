// Run with Node + Playwright on Windows. No real network, credentials or desktop.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { pathToFileURL } = require('node:url');
const path = require('node:path');

async function run() {
  const browser = await chromium.launch({ channel: 'msedge' });
  try {
    const page = await browser.newPage({viewport:{width:760,height:600}});
    page.setDefaultTimeout(4000);
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.addInitScript(() => {
      const rows = [
        {name:'RK3588-01', ip:'192.168.1.36', saved:true, trusted:true, id:'id1'},
        {name:'Office-PC', ip:'192.168.1.52', index:'36'},
        {name:'RK3588-02', ip:'192.168.1.38', saved:true, trusted:true, offline:true, id:'id2'}
      ];
      window.requests = [];
      window.inTray = true;
      window.scans = 0;
      window.checks = 0;
      window.installs = [];
      window.__TAURI__ = {
        window: {getCurrentWindow: () => ({isMaximized: async () => false, isVisible: async () => !window.inTray})},
        core: {
          Channel: class {},
          invoke: async (cmd, args) => {
            if (cmd === 'check_update') {
              window.checks++;
              if (window.checks === 1) throw '无法连接到 GitHub';
              const available = window.checks > 2;
              return {current:'0.6.0', latest:available ? '0.6.1' : '0.6.0', available};
            }
            if (cmd === 'install_update') {
              window.installs.push(args.version);
              if (window.installs.length === 1) throw '校验失败';
              return new Promise(resolve => { window.restart = resolve; });
            }
            if (cmd === 'list_devices') { window.scans++; return rows; }
            if (cmd === 'local_desktop') return {name:'Studio-PC', addresses:['192.168.1.102']};
            if (cmd === 'share') return new Promise(resolve => {
              window.finish = resolve;
              window.eventFromWorker = args.status.onmessage;
              window.eventFromWorker('PAIR 01234567 1');
            });
            if (cmd === 'invite_again') return window.eventFromWorker('PAIR 76543210 1');
            if (cmd === 'approve_share') {
              if (args.request === 1 && !args.allow) return window.finish();
              if (args.request === 2) {
                if (!args.allow) return window.eventFromWorker('REJECTED 2');
                window.eventFromWorker('PAIRED 192.168.1.37 2 code');
                window.eventFromWorker('CONNECTED 2');
                return;
              }
              window.eventFromWorker('PAIRED 192.168.1.36 1 code');
              window.eventFromWorker('CONNECTED 1');
              return;
            }
            if (cmd === 'connect') {
              window.requests.push({...args.request});
              return new Promise(resolve => {
                window.finish = resolve;
                args.status.onmessage();
              });
            }
            if (cmd === 'disconnect') return window.finish('closed');
            if (cmd === 'forget') return rows.splice(rows.findIndex(d => d.id === args.id), 1);
            throw Error(cmd);
          }
        }
      };
    });
    await page.goto(pathToFileURL(path.resolve(__dirname, '../client/ui/index.html')).href);
    const get = s => page.locator(s);
    const click = s => get(s).click();
    const latest = () => page.evaluate(() => window.requests.at(-1));
    const shot = async name => {
      if (process.env.MINI_UI_PREVIEW) await page.screenshot({path:path.join(process.env.MINI_UI_PREVIEW,name+'.png')});
    };
    assert.equal(await page.evaluate(() => window.scans), 0);
    await page.evaluate(() => {
      window.inTray = false;
      window.dispatchEvent(new Event('focus'));
    });
    await get('.quick').first().waitFor();
    assert.equal(await page.evaluate(() => window.checks),0);
    await shot('windows');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/无法连接到 GitHub/);
    assert(await get('#install-update').isHidden());
    await click('#dismiss-update');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/0\.6\.0 已是最新/);
    assert(await get('#install-update').isHidden());
    await page.keyboard.press('Escape');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/0\.6\.0.*0\.6\.1/);
    await shot('windows-update');
    await click('#dismiss-update');
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    await click('#check-update');
    await click('#install-update');
    assert.match(await get('#update-message').textContent(),/校验失败/);
    assert.deepEqual(await page.evaluate(() => window.installs),['0.6.1']);
    await click('#dismiss-update');
    await click('.device:first-child .quick');
    assert(await get('#check-update').isDisabled());
    assert.equal((await latest()).mode,'trusted');
    await click('#in');
    assert.equal(await get('#hostname').textContent(),'Studio-PC');
    assert.match(await get('#info').textContent(),/RK3588-01/);
    await shot('windows-local');
    await click('#disconnect');
    await get('#disconnect').waitFor({state:'hidden'});
    await click('#share');
    assert(await get('#check-update').isDisabled());
    assert.equal(await get('#invite-code').textContent(),'01-234567');
    await shot('windows-share');
    await click('#out');
    assert(await get('#connect').isDisabled());
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.36 code 1'));
    assert(await get('#approval').isVisible());
    await click('#deny');
    await click('#share');
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.36 code 1'));
    await click('#allow');
    assert.equal(await get('#sharing').textContent(),'正在被控');
    assert.equal(await get('#invite-code').textContent(),'192.168.1.36');
    assert.equal(await get('#share').textContent(),'邀请更多人');
    await click('#share');
    assert.equal(await get('#invite-code').textContent(),'76-543210');
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.37 code 2'));
    await click('#deny');
    assert.equal(await get('#invite-code').textContent(),'192.168.1.36');
    await click('#share');
    await page.evaluate(() => window.eventFromWorker('EXPIRED'));
    assert.equal(await get('#sharing').textContent(),'正在被控');
    await click('#share');
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.37 code 2'));
    await click('#allow');
    assert.equal(await get('#end-share').textContent(),'断开全部');
    assert(await get('#share').isVisible());
    assert.match(await get('#invite-message').textContent(),/192.168.1.36、192.168.1.37/);
    await page.evaluate(() => window.eventFromWorker('LEFT 1'));
    assert.equal(await get('#invite-code').textContent(),'192.168.1.37');
    assert(await get('#share').isVisible());
    await click('#end-share');
    await get('#in').press('ArrowUp');
    await click('#use-code');
    await click('#manual');
    await get('#code').fill('192.168.1.52');
    await click('#connect');
    assert.equal(await get('#ip').inputValue(),'192.168.1.52');
    await click('.device:nth-child(2) .quick');
    await get('#code').fill('99123456');
    await click('#connect');
    assert.match(await get('#info').textContent(),/不符/);
    await get('#code').fill('36-123456');
    await get('#remember').check();
    await click('#in');
    await click('#out');
    await click('#connect');
    assert.equal((await latest()).mode,'enroll');
    assert.equal((await latest()).code,'36123456');
    await click('#disconnect');
    await click('#use-password');
    await get('#password').fill('do-not-keep');
    await click('#in');
    await click('#out');
    assert.equal(await get('#password').inputValue(),'');
    await get('#password').fill('测试1234');
    await click('#connect');
    assert.equal((await latest()).mode,'password');
    assert.equal((await latest()).code,'测试1234');
    assert.equal(await get('#password').inputValue(),'');
    await click('#disconnect');
    await click('.device:last-child .quick');
    assert.equal(await page.evaluate(() => window.requests.length),3);
    await click('#forget');
    await click('#remove');
    await get('.device:nth-child(3)').waitFor({state:'detached'});
    await page.setViewportSize({width:430,height:440});
    for (const tab of ['#out','#in']) {
      await click(tab);
      assert(await page.evaluate(() => document.body.scrollWidth <= innerWidth &&
        document.querySelector('main').scrollWidth <= document.querySelector('main').clientWidth));
    }
    await click('#check-update');
    await shot('windows-update-narrow');
    await click('#install-update');
    await page.keyboard.press('Escape');
    assert(await get('#update progress').isVisible());
    assert(await get('#dismiss-update').isDisabled());
    assert(await get('#install-update').isHidden());
    await page.evaluate(() => window.restart());
    assert.match(await get('#update-message').textContent(),/正在重启/);
    assert.deepEqual(await page.evaluate(() => window.installs),['0.6.1','0.6.1']);
    assert.deepEqual(errors,[]);
    console.log('Updates, tabs, LAN selection, connection modes, disconnect, forget and narrow window passed');
  } finally { await browser.close(); }
}
run().catch(e => { console.error(e); process.exitCode = 1; });
