// Run with Node + Playwright on Windows. No real network, credentials or desktop.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { pathToFileURL } = require('node:url');
const path = require('node:path');
const contract = require('./ui-contract.json');

async function run() {
  const [main] = require('../client/tauri.conf.json').app.windows;
  assert.deepEqual([main.width, main.height, main.decorations], [...contract.window,false]);
  const browser = await chromium.launch({ channel: 'msedge' });
  try {
    const page = await browser.newPage({viewport:{width:main.width,height:main.height}});
    page.setDefaultTimeout(4000);
    const errors = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.addInitScript(({version,contract}) => {
      if (location.search === '?schedule') {
        const start = Date.now();
        Date.now = () => start;
      }
      Object.defineProperty(navigator, 'clipboard', {value:{writeText:async text => { window.copied = text; }}});
      const rows = [
        {name:'RK3588-01', os:'linux', ip:'192.168.1.36', saved:true, trusted:true, id:'id1'},
        {name:'Office-PC', os:'windows', ip:'192.168.1.52', password:true, enroll_v2:true},
        {name:'RK3588-02', ip:'192.168.1.38', saved:true, trusted:true, offline:true, id:'id2'}
      ];
      window.officeIdle = idle => {
        rows[1] = {...rows[1], idle, password:!idle, enroll_v2:!idle};
      };
      window.requests = [];
      window.workers = new Map();
      window.focused = [];
      window.inTray = true;
      window.scans = 0;
      window.checks = 0;
      window.customName = '机灵的耳廓狐';
      window.installs = [];
      window.downloads = [];
      window.discards = 0;
      window.__TAURI__ = {
        app: {getVersion: async () => version},
        webview: {getCurrentWebview: () => ({
          setZoom: async scale => { window.pageZoom = scale; }
        })},
        window: {getCurrentWindow: () => ({
          isDecorated: async () => location.search === '?native',
          minimize: async () => { window.inTray = true; },
          isVisible: async () => !window.inTray
        })},
        core: {
          Channel: class {},
          invoke: async (cmd, args) => {
            if (cmd === 'storage') {
              const q=args.request;
              if(q.op==='status')return {root:'demo',database:4096,media:0,logs:0,backups:0,cache:0,devices:[]};
              if(q.op==='history_policy')return window.historyPolicy||{chat:true,transfer:false,connection:false,days:0};
              if(q.op==='history_set'){window.historyPolicy=q.policy;return true}
              if(q.op==='history_list')return [{kind:'chat',id:'1',stamp:123456789,data:{text:'<b>已保存</b>',out:false,ip:'192.168.0.2',session:'abcd'}}];
              if(q.op==='devices')return [];
              if(q.op==='web')return q.data;
              return {};
            }
            if (cmd === 'chat' && args.request.op==='listen') { window.chatListening=args.request.on; return; }
            if (cmd === 'set_theme_icon') { window.iconColor = args.rgb; return; }
            if (cmd === 'open_help') { (window.helpTopics ||= []).push(args.topic); return; }
            if (cmd === 'login_setting') {
              if (window.loginDenied) throw '拒绝写入';
              if (args.enabled !== undefined) window.loginEnabled=args.enabled;
              return !!window.loginEnabled;
            }
            if (cmd === 'diagnostics') {
              window.health=args.state;
              if(window.failReport)throw '模拟故障';
              return contract.diagnosis;
            }
            if (cmd === 'cli_register') {
              window.cli = request => new Promise(resolve => {
                window.resolveCli = resolve;
                args.channel.onmessage({id:1, request});
              });
              return;
            }
            if (cmd === 'cli_publish') { (window.feed ||= []).push(args.state); return; }
            if (cmd === 'cli_reply') return window.resolveCli(args.response);
            if (cmd === 'cli_show') return;
            if (cmd === 'set_access_paused') {window.savedPause=args.paused;return}
            if (cmd === 'remote_input_active') return !!window.remoteActive;
            if (cmd === 'clipboard_options') {
              if (args?.options) sessionStorage.setItem('clipboard_options', JSON.stringify(args.options));
              return JSON.parse(sessionStorage.getItem('clipboard_options')) || {files:true, auto_download:false};
            }
            if (cmd === 'clipboard_setting') {
              if (args?.enabled !== undefined) {
                if (window.clipboardSaveFailed) throw '无法保存设置';
                sessionStorage.setItem('clipboard', String(args.enabled));
              }
              return sessionStorage.getItem('clipboard') !== 'false';
            }
            if (cmd === 'access_change') {window.savedAccess=args.change;return {devices:[]}}
            if (cmd === 'access_status') return {devices:[],confirm:true,paused:!!window.savedPause};
            if (cmd === 'audio_settings') return [{
              devices:[{id:'a',name:'HDMI-1'},{id:'b',name:'HDMI-2'}],
              config: window.audioConfig || {enabled:false,allowed:[],mapping:{}}
            }, [{id:1,primary:true},{id:2,primary:false}]];
            if (cmd === 'save_audio') {window.audioConfig = args.config; return;}
            if (cmd === 'check_update') {
              window.checks++;
              if (location.search === '?schedule') {
                if (window.checks > 1) throw '离线';
                return {current:version, latest:'99.0.0', available:true, package:'setup'};
              }
              if (window.checks === 1) throw '无法连接到 GitHub';
              const available = window.checks > 2;
              window.updateKind = window.checks === 3 ? 'zip' : 'setup';
              return {current:'0.6.0', latest:available ? '0.6.1' : '0.6.0', available,package:window.updateKind};
            }
            if (cmd === 'prepare_update') {
              if (args.package !== window.updateKind) throw Error('unexpected update type');
              window.downloads.push(args.version);
              if (window.downloads.length === 1) throw '校验失败';
              if (window.resumeScan) {
                window.resumeScan(rows);
                window.resumeScan = null;
                await new Promise(resolve => { window.downloadDone = resolve; });
              }
              return;
            }
            if (cmd === 'discard_update') { window.discards++; return; }
            if (cmd === 'authorize_update') {
              if (window.denyUpdate) throw '未获得管理员授权';
              if (window.newPeer) window.eventFromWorker('ADMITTED 192.168.1.36 3 trusted');
              window.authorizedVersion=args.version;
              return;
            }
            if (cmd === 'install_update') {
              if (args.version !== window.authorizedVersion) throw Error('missing authorization');
              window.authorizedVersion=null;
              window.installs.push(args.version);
              if (window.installs.length === 1) throw '无法准备更新';
              return new Promise(resolve => { window.restart = resolve; });
            }
            if (cmd === 'list_devices') {
              window.scans++;
              if(args?.trustedIp)window.trustedTarget=args.trustedIp;
              if(window.labTrusted)return [{ip:'192.168.1.91',saved:true,trusted:true,id:'lab-id'}];
              if(window.scanFailed)throw '模拟查找失败';
              if(window.missing)return [{...rows[0],offline:true},...rows.slice(1)];
              if(window.blocked)return [{...rows[0],control_reachable:false},...rows.slice(1)];
              return rows;
            }
            if (cmd === 'direct_peers') {
              if(args.remove)window.directValue=window.directValue.filter(ip=>ip!==args.remove);
              return (window.directValue||=['10.22.33.44']).slice();
            }
            if (cmd === 'chat' && args.request.op==='direct_add') {
              const {value,sid}=args.request;
              if(value==='bad')return args.events.onmessage({t:'direct_result',sid,error:'请输入对方的 IPv4 地址'});
              args.events.onmessage({t:'direct_progress',sid,ip:value,waiting:true});
              window.finishDirect=error=>{
                if(!error&&!window.directValue.includes(value))window.directValue.push(value);
                args.events.onmessage({t:'direct_result',sid,error});
              };
              if(window.restored)window.finishDirect('');
              return;
            }
            if (cmd === 'needs_direct') return args.ip.startsWith('10.')&&!window.directValue?.includes(args.ip);
            if (cmd === 'direct_status') return window.directValue.map(ip=>({ip,source:'192.168.1.102',
              device:ip==='10.22.33.44'||window.restored?{name:'Studio-PC',ip,idle:true}:null}));
            if (cmd === 'local_desktop') return {name:window.customName || 'Studio-PC', hostname:'Studio-PC', addresses:['192.168.1.102']};
            if (cmd === 'suggest_device_name') {
              window.excluded = args.taken;
              return ['好奇的水獭','慢悠悠的树懒','机灵的海鹦'].find(n => !args.taken.includes(n));
            }
            if (cmd === 'save_device_name') {
              if (window.nameSaveFailed) throw '无法保存设备名称';
              window.customName = args.name;
              return args.name || 'Studio-PC';
            }
            if (cmd === 'share') {
              window.finishHost = () => { window.finishHost = null; args.status.onmessage('HOST_ENDED'); };
              window.eventFromWorker = args.status.onmessage;
              return;
            }
            if (cmd === 'approve_share') {
              if (args.request === 1 && !args.allow) return window.finishHost();
              if (args.request === 2) {
                if (!args.allow) return window.eventFromWorker('REJECTED 2');
                window.eventFromWorker('ADMITTED 192.168.1.37 2 password');
                window.eventFromWorker('CONNECTED 2');
                return;
              }
              window.eventFromWorker('ADMITTED 192.168.1.36 1 password');
              window.eventFromWorker('CONNECTED 1');
              return;
            }
            if (cmd === 'focus_viewer') {
              if (!window.workers.has(args.clientId)) throw Error('no such viewer');
              window.focused.push(args.clientId);
              return;
            }
            if (cmd === 'connect') {
              window.requests.push({...args.request});
              return new Promise(resolve => {
                const done=()=>{window.workers.delete(args.clientId);resolve('closed');};
                window.workers.set(args.clientId,done);
                window.finish = done;
                const connected=()=>{
                  args.status.onmessage('CONNECTED ' + (args.request.ip || '192.168.1.52'));
                  args.status.onmessage('STATS 58 7');
                };
                window.retry = ()=>{
                  args.status.onmessage('RETRYING');
                  window.resumeScan=connected;
                };
                if (window.delayConnect) window.completeConnect = connected;
                else connected();
              });
            }
            if (cmd === 'disconnect_peer') {
              window.stopped = args.id;
              return window.eventFromWorker('LEFT ' + args.id);
            }
            if (cmd === 'disconnect') {
              if (args?.scope==='update') {
                if (!window.authorizedVersion) throw Error('disconnect before authorization');
                window.updateStops=(window.updateStops||0)+1;
              }
              if (window.failStop) throw '正在启动或更新';
              if (args?.clientId) return window.workers.get(args.clientId)();
              if (args.scope==='update'||args.scope==='viewers') for (const done of window.workers.values()) done();
              if ((args.scope==='update'||args.scope==='host') && window.finishHost) window.finishHost();
              return;
            }
            if (cmd === 'forget') return rows.splice(rows.findIndex(d => d.id === args.id), 1);
            throw Error(cmd);
          }
        }
      };
    }, {version:require('../client/tauri.conf.json').version,contract});
    const url = pathToFileURL(path.resolve(__dirname, '../client/ui/index.html')).href;
    await page.goto(url + '?schedule');
    const get = s => page.locator(s);
    const click = s => get(s).click();
    const latest = () => page.evaluate(() => window.requests.at(-1));
    const shot = async name => {
      if (!process.env.MINI_UI_PREVIEW) return;
      await page.mouse.move(1,1);
      // Keep synthetic upgrade versions out of unrelated manual illustrations.
      const versionState = name.includes('update') ? null : await page.evaluate(async()=>{
        const saved={currentVersion,newerVersion};
        currentVersion=await window.__TAURI__.app.getVersion();
        newerVersion='';showVersion();
        return saved;
      });
      try {
        await page.screenshot({animations:'disabled', path:path.join(process.env.MINI_UI_PREVIEW,name+'.png')});
      } finally {
        if(versionState)await page.evaluate(saved=>{
          currentVersion=saved.currentVersion;newerVersion=saved.newerVersion;showVersion();
        },versionState);
      }
    };
    await get('#version i').waitFor();
    assert.equal(await get('#version span').textContent(), 'v'+require('../client/tauri.conf.json').version);
    assert.match(await get('#version').getAttribute('title'), /99\.0\.0/);
    await click('#settings');
    const frequency = get('#update-frequency');
    const adaptive = get('#adaptive-bitrate');
    const clipboard = get('#clipboard-enabled');
    const clipFiles = get('#clipboard-files'), clipAuto = get('#clipboard-auto');
    assert(await clipboard.isChecked() && await clipFiles.isChecked() && !await clipAuto.isChecked());
    await click('#clipboard-settings');
    assert(await get('#clipboard-dialog').isVisible());
    await clipAuto.check();
    await clipFiles.uncheck();
    assert(await clipboard.isChecked() && !await clipAuto.isEnabled());
    await clipFiles.check();
    assert(await clipAuto.isChecked() && await clipAuto.isEnabled());
    await clipAuto.uncheck();
    await click('#clipboard-dialog form button');
    await clipboard.uncheck();
    assert(!await clipFiles.isEnabled() && !await clipAuto.isEnabled());
    assert(await adaptive.isChecked());
    await adaptive.uncheck();
    assert.equal(await page.evaluate(() => localStorage.adaptiveBitrate), 'false');
    assert.equal(await frequency.inputValue(), '1');
    const advance = ms => page.evaluate(delta => {
      const now = Date.now() + delta;
      Date.now = () => now;
      window.dispatchEvent(new Event('focus'));
      return window.checks;
    }, ms);
    let count = 1;
    for (const days of [1, 7, 30]) {
      if (days !== 1) await frequency.selectOption(String(days));
      assert.equal(await advance(days * 86400000 - 1), count);
      assert.equal(await advance(1), ++count);
    }
    assert(await get('#update').isHidden() && await get('#version i').isVisible());
    assert.deepEqual(await page.evaluate(() => window.downloads), []);
    await frequency.selectOption('0');
    assert.equal(await advance(365 * 86400000), count);
    await page.setViewportSize({width:main.minWidth,height:main.minHeight});
    await frequency.scrollIntoViewIfNeeded();
    await shot('narrow-update-frequency');
    assert(await get('.update-settings').evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.setViewportSize({width:main.width,height:main.height});
    // An upgrade invalidates the old result but must not re-enable automatic checks.
    await page.evaluate(() => {
      const cached = JSON.parse(localStorage.updateCheck);
      localStorage.updateCheck = JSON.stringify({...cached, currentVersion:'0.0.1'});
    });
    await page.reload();
    await get('#version').waitFor();
    assert(!await clipboard.isChecked());
    await clipboard.check();
    assert.equal(await adaptive.isChecked(), false);
    await adaptive.check();
    assert.equal(await frequency.inputValue(), '0');
    assert.equal(await advance(0), 0);
    assert(await get('#version i').isHidden());
    await click('#check-update');
    await get('#version i').waitFor();
    await click('#dismiss-update');
    assert.equal(await frequency.inputValue(), '0');
    await frequency.selectOption('1');
    assert.equal(await advance(0), 1);
    await click('#chats');
    await click('#palette');
    await click('#modes input[value=light]');
    await click('#swatches input[aria-label="珊瑚橙"]');
    await shot('windows-palette');
    const accent = () => page.evaluate(() => getComputedStyle(document.querySelector('.brand')).color);
    const orange = await accent();
    assert.equal(orange, await page.evaluate(() => 'rgb(' + window.iconColor.join(', ') + ')'));
    await get('#connect').evaluate(el => Promise.all(el.getAnimations().map(a => a.finished)));
    assert.equal(orange, await get('#connect').evaluate(el => getComputedStyle(el).backgroundColor));
    await page.goto(url);
    assert.equal(await accent(), orange);
    await click('#palette');
    await click('#modes input[value=system]');
    await page.emulateMedia({colorScheme:'dark'});
    await page.waitForFunction(() => document.documentElement.style.colorScheme === 'dark');
    assert.notEqual(await accent(), orange);
    await shot('windows-palette-dark');
    await get('#custom input').evaluate(el => {
      el.value = '#00ff11';
      el.dispatchEvent(new Event('change', {bubbles:true}));
    });
    assert.equal(await page.evaluate(() => localStorage.accent), '#00ff11');
    await click('#swatches input[aria-label="蓝色"]');
    await page.emulateMedia({colorScheme:'light'});
    await page.keyboard.press('Escape');
    assert(await get('#appearance').isHidden());
    await get('#version i').waitFor();
    assert.equal(await page.evaluate(() => window.scans), 0);
    assert.equal(await page.evaluate(() => window.chatListening), true);
    await page.evaluate(() => {
      window.inTray = false;
      window.dispatchEvent(new Event('focus'));
    });
    await get('.chat-peer').first().waitFor();
    await click('#out');
    await get('.quick').first().waitFor();
    assert.deepEqual(await get('header button').evaluateAll(nodes=>nodes.map(b=>b.id)),
      ['version','palette','minimize']);
    assert.equal(await get('#minimize').getAttribute('aria-label'),'最小化到托盘');
    await click('header #minimize');
    assert.equal(await page.evaluate(() => window.inTray), true);
    await page.evaluate(() => { window.inTray = false; });
    assert.equal(await page.evaluate(() => window.checks),0);
    assert(await get('footer').isHidden());
    await shot('windows');
    await click('#help');
    await page.keyboard.press('F1');
    assert.deepEqual(await page.evaluate(()=>window.helpTopics),['top','controller']);
    assert(await get('#controller').isVisible());
    await get('#ip').fill('192.168.1.52');
    assert.equal(await get('#windows-login, #rdp').count(), 0);
    assert(await get('#ip').isVisible());
    await get('#ip').press('Escape');
    assert.equal(await get('#password').inputValue(),'');
    assert.equal(await get('#out').evaluate(el => getComputedStyle(el,'::before').content),'none');
    await get('#out').press('End');
    assert.equal(await get('#settings').getAttribute('aria-selected'),'true');
    assert(await get('#preferences').isVisible() && await get('#controller').isHidden());
    assert.equal(await get('dialog[open]').count(), 0);
    await get('#settings').press('ArrowDown');
    assert(await get('#conversations').isVisible());
    await get('#chats').press('ArrowDown');
    assert(await get('#controller').isVisible());
    await get('#out').press('ArrowUp');
    await get('#chats').press('ArrowUp');
    assert(await get('#preferences').isVisible());
    await click('#theme');
    await click('#modes input[value=dark]');
    await page.keyboard.press('Escape');
    await click('#out');
    await shot('windows-dark');
    await click('#settings');
    await shot('windows-settings-dark');
    await click('#open-storage');
    assert.match(await get('#usage').textContent(),/4 KB/);
    await click('[data-page=history]');
    await get('#records article').waitFor();
    assert(await get('#save-chat').isChecked());
    assert(!await get('#save-transfer').isChecked());
    assert.equal(await get('#records article div').textContent(),'<b>已保存</b>');
    assert.equal(await get('#records b').count(),0);
    await click('#save-transfer');
    await click('#history-save');
    assert.deepEqual(await page.evaluate(()=>window.historyPolicy),{chat:true,transfer:true,connection:false,days:0});
    await shot('windows-history');
    await click('[data-page=backup]');
    assert(await get('#store-pass').isVisible());
    await click('#close-store');
    await click('#theme');
    await click('#modes input[value=light]');
    await page.keyboard.press('Escape');
    await shot('windows-settings');
    assert(await get('main').evaluate(el => el.scrollHeight <= el.clientHeight));
    await page.keyboard.press('F1');
    assert.deepEqual((await get('nav [role=tab]').allTextContents()).map(s=>s.trim()),contract.tabs);
    assert.deepEqual(await get('.preference .topic').evaluateAll(nodes=>nodes.map(b=>
      [b.parentElement.firstChild.textContent,b.dataset.help])),contract.settings);
    assert(await get('.preference .topic').evaluateAll(nodes=>nodes.every(b=>
      b.offsetWidth>=24 && b.offsetHeight>=24)));
    for (const [name] of contract.settings) await click('[aria-label="'+name+'帮助"]');
    assert.deepEqual(await page.evaluate(n=>window.helpTopics.slice(-n),contract.settings.length+1),
      ['settings',...contract.settings.map(([,topic])=>topic)]);
    assert.deepEqual(await get('#preferences .preference > button:not(#theme)').allTextContents(),contract.actions);
    await click('#edit-direct');
    assert.equal(await get('#direct-input').inputValue(),'');
    assert.match(await get('#direct-list').innerText(),/10.22.33.44/);
    await get('#direct-input').fill('bad');
    await click('#direct-save');
    assert.match(await get('#direct-error').innerText(),/IPv4/);
    await click('#direct-copy');
    const invitation=await page.evaluate(()=>window.copied);
    assert.match(invitation,/192\.168\.1\.102/);
    await get('#direct-input').fill(invitation.replace('192.168.1.102','100.64.10.20'));
    assert.equal(await get('#direct-input').inputValue(),'100.64.10.20');
    await click('#direct-save');
    await get('#direct-wait').waitFor();
    assert.match(await get('#direct-wait').innerText(),/等待对方确认/);
    assert.deepEqual(await page.evaluate(()=>window.directValue),['10.22.33.44']);
    await shot('windows-direct-wait');
    await click('#direct-stop');
    await page.evaluate(()=>window.finishDirect('迟到的回复'));
    assert.match(await get('#direct-error').innerText(),/已取消/);
    await click('#direct-save');
    await page.evaluate(()=>window.finishDirect('对方已拒绝添加'));
    assert.match(await get('#direct-error').innerText(),/已拒绝/);
    await click('#direct-save');
    await page.evaluate(()=>window.finishDirect(''));
    assert.deepEqual(await page.evaluate(()=>window.directValue),['10.22.33.44','100.64.10.20']);
    await get('#direct-help').waitFor();
    await shot('windows-direct');
    await click('#direct-help button');
    assert.equal(await page.evaluate(()=>window.helpTopics.at(-1)),'missing');
    await page.setViewportSize({width:370,height:480});
    assert(await get('#direct').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await shot('windows-direct-narrow');
    await page.setViewportSize({width:main.width,height:main.height});
    await page.evaluate(()=>window.restored=true);
    await click('.direct-peer:first-child .direct-primary');
    assert.equal(await get('.direct-peer:first-child .state').innerText(),'已发现');
    await click('[aria-label="移除 100.64.10.20"]');
    await click('.direct-confirm');
    assert.deepEqual(await page.evaluate(()=>window.directValue),['10.22.33.44']);
    await click('#direct-cancel');
    await click('#settings-name');
    assert.equal(await get('#name-input').getAttribute('placeholder'),'Studio-PC');
    assert.equal(await get('#name-input').inputValue(),'机灵的耳廓狐');
    await click('#suggest-name');
    assert.equal(await get('#name-input').inputValue(),'好奇的水獭');
    assert(await page.evaluate(()=>window.excluded.includes('Office-PC')));
    await shot('windows-device-name');
    await click('#suggest-name');
    assert.equal(await get('#name-input').inputValue(),'慢悠悠的树懒');
    await click('#suggest-name');
    assert.equal(await get('#name-input').inputValue(),'机灵的海鹦');
    await click('#cancel-name');
    assert.equal(await get('#settings-device-name').innerText(),'机灵的耳廓狐');
    await click('#settings-name');
    await click('#suggest-name');
    assert.equal(await get('#name-input').inputValue(),'好奇的水獭');
    await get('#name-input').fill('  书房 PC-2  ');
    await page.evaluate(()=>{window.nameSaveFailed=true});
    await click('#save-name');
    assert.match(await get('#name-error').innerText(),/无法保存/);
    assert.equal(await get('#hostname').textContent(),'机灵的耳廓狐');
    await page.evaluate(()=>{window.nameSaveFailed=false});
    await get('#name-input').press('Enter');
    await get('#device-name').waitFor({state:'hidden'});
    assert.equal(await get('#settings-device-name').innerText(),'书房 PC-2');
    assert.equal(await page.evaluate(()=>window.feed.at(-1).device),'书房 PC-2');
    await click('#in');
    assert.equal(await get('#hostname').innerText(),'书房 PC-2');
    await click('#edit-device-name');
    assert.equal(await get('#name-input').inputValue(),'书房 PC-2');
    await click('#reset-name');
    await click('#save-name');
    assert.equal(await get('#hostname').innerText(),'Studio-PC');
    assert.equal(await page.evaluate(()=>window.customName),'');
    await click('#settings');
    await get('#login-enabled').check();
    assert(await page.evaluate(()=>window.loginEnabled));
    await page.evaluate(()=>{window.loginDenied=true});
    await click('#login-enabled');
    assert(await get('#login-enabled').isChecked());
    await page.evaluate(()=>{window.loginDenied=false;window.loginEnabled=false});
    await page.keyboard.press('F5');
    await page.waitForFunction(()=>!document.querySelector('#login-enabled').checked);
    await click('#diagnose');
    await get('#diag-checks strong').first().waitFor();
    assert.deepEqual(await page.evaluate(()=>Object.keys(window.health).sort()),contract.healthKeys);
    assert.deepEqual(await get('#diag-checks span').allTextContents(),contract.diagnosis.checks.map(c=>c.label));
    await shot('windows-diagnostics');
    await click('#diag-copy');
    assert.equal(await page.evaluate(()=>window.copied),contract.diagnosis.summary);
    await page.evaluate(()=>{window.failReport=true});
    await click('#diag-refresh');
    assert(await get('#diag-copy').isDisabled());
    assert.match(await get('#diag-info').textContent(),/重新检查/);
    await page.evaluate(()=>{window.failReport=false});
    await click('#diag-refresh');
    assert(await get('#diag-copy').isEnabled());
    await page.keyboard.press('Escape');
    for(let i=0;i<contract.tabs.length;i++){
      await page.keyboard.press('Control+'+(i+1));
      assert.equal((await get('nav [aria-selected=true]').textContent()).trim(),contract.tabs[i]);
    }
    assert(await get('#cli-enabled').isChecked() && await clipboard.isChecked());
    assert.equal(await page.evaluate(()=>window.checks),0);
    await click('#audio-settings');
    assert.equal(await get('#audio-enabled').isChecked(),false);
    await click('#audio-enabled');
    const audioDevices = get('#audio-outputs input'), audioMappings = get('#audio-mappings select');
    await audioDevices.nth(0).check();
    await audioDevices.nth(1).check();
    assert.match(await get('#audio-hint').textContent(),/混合声音/);
    await audioMappings.nth(0).selectOption('a');
    await audioMappings.nth(1).selectOption('b');
    await shot('windows-audio');
    await click('#audio-save');
    await get('#audio').waitFor({state:'hidden'});
    assert.deepEqual(await page.evaluate(() => window.audioConfig),
        {enabled:true,allowed:['a','b'],mapping:{1:'a',2:'b'}});
    await click('#audio-settings');
    assert.equal(await audioMappings.nth(1).inputValue(),'b');
    await audioDevices.nth(1).uncheck();
    assert.match(await get('#audio-hint').textContent(),/未共享/);
    await click('#audio-cancel');
    await click('#out');
    await click('#offline-toggle');
    assert(await get('.offline.device').isHidden());
    await click('#offline-toggle');
    await get('.device').first().click({button:'right'});
    await shot('windows-menu');
    await click('#edit-alias');
    await get('#alias').fill('工作电脑');
    await click('#save-rename');
    assert.equal(await get('.identity strong').first().textContent(),'工作电脑');
    await get('.more').first().click();
    await click('#edit-alias');
    await get('#alias').fill('');
    await click('#save-rename');
    assert.equal(await get('.identity strong').first().textContent(),'RK3588-01');
    await click('#settings');
    await click('#version');
    assert.match(await get('#update-message').textContent(),/无法连接到 GitHub/);
    assert(await get('#version i').isVisible());
    assert(await get('#install-update').isHidden());
    await click('#dismiss-update');
    await click('#settings');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/0\.6\.0 已是最新/);
    assert(await get('#version i').isHidden());
    assert(await get('#install-update').isHidden());
    await page.keyboard.press('Escape');
    await click('#settings');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/0\.6\.0.*0\.6\.1/);
    assert.match(await get('#update-message').textContent(),/便携版.*ZIP.*清单/);
    assert(await get('#version i').isVisible());
    await shot('windows-update');
    await click('#dismiss-update');
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    await click('#settings');
    await click('#check-update');
    assert.match(await get('#update-message').textContent(),/安装版.*静默覆盖安装/);
    await click('#install-update');
    assert.match(await get('#update-message').textContent(),/校验失败/);
    assert.deepEqual(await page.evaluate(() => window.downloads),['0.6.1']);
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    await click('#dismiss-update');
    await click('#out');
    await click('.device:first-child .quick');
    await click('#settings');
    await click('#check-update');
    assert.equal(await get('#install-update').textContent(),'下载更新');
    await click('#install-update');
    assert.match(await get('#update-message').textContent(),/断开全部远程连接/);
    assert(await get('#dismiss-update').evaluate(el => el === document.activeElement));
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => window.discards === 1);
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    assert.equal((await latest()).mode,'trusted');
    await click('#in');
    assert.equal(await get('#hostname').textContent(),'Studio-PC');
    assert.match(await get('#info').textContent(),/RK3588-01/);
    assert.equal(await get('#stats').textContent(),'58 FPS · 7 ms');
    await shot('windows-local');
    await click('#disconnect');
    await get('#disconnect').waitFor({state:'hidden'});
    assert(await get('#stats').isHidden());
    await click('#out');
    await click('#in');
    assert(await get('footer').isHidden());
    const startHost = () => page.evaluate(()=>{ void beginHost(true); });
    await shot('windows-idle');
    // Stop before the first worker notification. A late event
    // from this worker must never affect the next host session.
    await startHost();
    await page.evaluate(()=>{window.previousWorker=window.eventFromWorker});
    await click('#end-share');
    await get('#end-share').waitFor({state:'hidden'});
    await click('#copy-ip');
    assert.equal(await page.evaluate(() => window.copied),'192.168.1.102');
    if (process.env.MINI_UI_PREVIEW) await get('#toast').waitFor({state:'hidden'});
    await startHost();
    await click('#edit-device-name');
    await click('#suggest-name');
    await click('#save-name');
    assert.equal(await get('#hostname').innerText(),'好奇的水獭');
    await click('#edit-device-name');
    await click('#reset-name');
    await click('#save-name');
    await click('#settings');
    await click('#check-update');
    await click('#dismiss-update');
    await click('#in');
    if (process.env.MINI_UI_PREVIEW) await get('#toast').waitFor({state:'hidden'});
    await shot('windows-share');
    await page.evaluate(()=>{
      window.previousWorker('APPROVE once 192.168.1.99 password 1');
      window.failStop=true;
    });
    await click('#end-share');
    assert(await get('#end-share').isEnabled());
    assert.equal(await page.evaluate(()=>window.cli({cmd:'host.status'}).then(s=>s.state)),'starting');
    assert.equal(await page.evaluate(()=>window.cli({cmd:'host.stop'}).then(s=>s.error)),'failed');
    assert.equal(await page.evaluate(()=>window.cli({cmd:'host.status'}).then(s=>s.paused)),false);
    await page.evaluate(()=>{window.failStop=false});
    await page.keyboard.press('F1');
    assert.equal(await page.evaluate(()=>window.helpTopics.at(-1)),'host');
    await click('#out');
    assert(await get('#connect').isDisabled());
    await click('#settings');
    await click('#audio-settings');
    await get('#audio').waitFor();
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.36 password 1'));
    assert(await get('#audio').isHidden());
    assert(await get('#preferences').isHidden());
    assert(await get('#approval').isVisible());
    assert.equal(await get('#host-detail').textContent(),'192.168.1.36');
    await shot('windows-approval');
    await page.evaluate(()=>{window.failStop=true});
    await click('#end-share');
    assert(await get('#approval').isVisible() && await get('#deny').isEnabled());
    await page.evaluate(()=>{window.failStop=false});
    assert(await get('#instructions').isHidden());
    await click('#deny');
    await startHost();
    await click('#edit-device-name');
    await page.evaluate(() => window.eventFromWorker('APPROVE bind_password 192.168.1.36 1234567890abcdef 书房 水獭 1'));
    assert(await get('#device-name').isHidden());
    assert.match(await get('#host-title').innerText(),/书房 水獭/);
    await click('#allow');
    assert.equal(await get('#sharing').textContent(),'正在被控');
    assert.equal(await get('#peer-list .state').textContent(),'192.168.1.36');
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.37 password 2'));
    await click('#deny');
    assert.equal(await get('#peer-list .state').textContent(),'192.168.1.36');
    assert.equal(await get('#sharing').textContent(),'正在被控');
    await page.evaluate(() => window.eventFromWorker('APPROVE once 192.168.1.37 password 2'));
    await click('#allow');
    assert.equal(await get('#end-share').textContent(),'断开全部');
    assert.deepEqual(await get('#peer-list .state').allTextContents(),['192.168.1.36','192.168.1.37']);
    await page.waitForFunction(() => document.querySelector('#peer-list time').textContent !== '00:00:00');
    await shot('windows-peers');
    // Fill the smallest window with multiple sessions sharing an address.
    await page.setViewportSize({width:430,height:440});
    await click('#palette');
    await shot('narrow-palette');
    assert(await get('#appearance').evaluate(el => el.scrollWidth <= el.clientWidth &&
      el.getBoundingClientRect().left >= 0 && el.getBoundingClientRect().right <= innerWidth));
    await page.keyboard.press('Escape');
    await page.evaluate(() => {
      for (let id = 3; id <= 16; id++) {
        window.eventFromWorker('ADMITTED 192.168.1.36 ' + id + ' password');
        window.eventFromWorker('CONNECTED ' + id);
      }
    });
    assert.equal(await get('#peer-list button').count(),16);
    assert(await get('#share').isHidden() && await get('#end-share').isVisible());
    await get('#peer-list button').last().click();
    assert.equal(await page.evaluate(() => window.stopped),16);
    assert.equal(await get('#peer-list button').count(),15);
    assert(await get('main').evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.evaluate(() => {
      for (let id = 3; id < 16; id++) window.eventFromWorker('LEFT ' + id);
    });
    await page.setViewportSize({width:main.width,height:main.height});
    await get('#peer-list button').first().click();
    assert.equal(await page.evaluate(() => window.stopped),1);
    assert.equal(await get('#peer-list .state').textContent(),'192.168.1.37');
    await click('#end-share');
    await get('#end-share').waitFor({state:'hidden'});
    await startHost();
    await page.evaluate(() => window.eventFromWorker('ADMITTED 192.168.1.37 2 password'));
    await click('#settings');
    await click('#check-update');
    await click('#install-update');
    assert.equal(await get('#install-update').textContent(),'更新并尝试重连');
    await page.evaluate(()=>{window.denyUpdate=true});
    await click('#install-update');
    assert.match(await get('#update-message').textContent(),/未获得管理员授权/);
    assert.equal(await page.evaluate(()=>window.updateStops||0),0);
    assert.equal(await get('#peer-list button').count(),1);
    await click('#dismiss-update');
    await page.evaluate(()=>{window.denyUpdate=false;window.newPeer=true});
    await click('#check-update');
    await click('#install-update');
    await click('#install-update');
    assert.match(await get('#update-message').textContent(),/准备期间有新连接/);
    assert.equal(await page.evaluate(()=>window.updateStops||0),0);
    await click('#dismiss-update');
    await page.evaluate(()=>{window.newPeer=false;window.eventFromWorker('LEFT 3')});
    await click('#check-update');
    await click('#install-update');
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    await page.evaluate(() => {
      const finish = window.finishHost;
      window.finishHost = () => { window.completeStop = finish; };
    });
    await click('#install-update');
    assert.deepEqual(await page.evaluate(() => window.installs),[]);
    assert.equal(await page.evaluate(()=>window.updateStops),1);
    await page.evaluate(() => window.completeStop());
    await get('#dismiss-update:enabled').waitFor();
    assert.match(await get('#update-message').textContent(),/无法准备更新/);
    await click('#dismiss-update');
    await click('#in');
    await get('#in').press('ArrowUp');
    await click('.device:nth-child(2) .quick');
    await get('#password').fill('test-password');
    await get('#remember').check();
    await click('#connect');
    assert.equal((await latest()).mode,'enroll_password');
    assert.equal((await latest()).secret,'test-password');
    await click('#disconnect');
    await get('#password').fill('do-not-keep');
    await click('#in');
    await click('#out');
    assert.equal(await get('#password').inputValue(),'');
    await get('#password').fill('clear-when-opening-settings');
    await click('#settings');
    assert.equal(await get('#password').inputValue(),'');
    await click('#out');
    await get('#password').fill('测试1234');
    await click('#connect');
    assert.equal((await latest()).mode,'password');
    assert.equal((await latest()).secret,'测试1234');
    assert.equal(await get('#password').inputValue(),'');
    await click('#disconnect');
    await click('.device:last-child .quick');
    assert(await get('#ip').evaluate(el => el === document.activeElement && el.selectionEnd === el.value.length));
    assert.equal(await page.evaluate(() => window.requests.length),3);
    await get('.more').last().click();
    await click('#menu-forget');
    await click('#keep');
    assert.equal(await page.evaluate(() => window.requests.length),3);
    await get('.more').last().click();
    await click('#menu-forget');
    await click('#remove');
    assert.equal(await page.evaluate(() => window.requests.length),3);
    await get('.device:nth-child(3)').waitFor({state:'detached'});
    await click('.device:nth-child(2) .select');
    await get('#password').fill('test-password');
    await click('#connect');
    assert.equal((await latest()).secret,'test-password');
    assert.equal((await latest()).ip,'192.168.1.52');
    await click('#disconnect');
    await get('#ip').fill('192.168.1.53');
    await click('.device:nth-child(2) .select');
    await get('#password').fill('test-password');
    await page.evaluate(() => window.officeIdle(true));
    await click('#refresh');
    assert.equal(await get('.idle .state').textContent(),'在线 · 可请求控制');
    assert(await get('.idle .select').isEnabled());
    assert.equal(await get('#password').inputValue(),'');
    assert.match(await get('#info').textContent(),/设备在线/);
    await click('.idle .more');
    await click('#copy-device');
    assert.equal(await page.evaluate(() => window.copied),'192.168.1.52');
    assert.equal(await page.evaluate(() => window.requests.length),4);
    await click('.idle .quick');
    assert.equal((await latest()).mode,'request');
    assert.equal((await latest()).secret,'');
    assert.equal(await get('.idle .state').textContent(),'正在控制');
    assert.equal(await get('.idle .quick').textContent(),'切回');
    assert.equal(await get('.idle .quick').getAttribute('aria-label'),'切回 Office-PC');
    assert.equal(await get('.device:first-child .state').textContent(),'已绑定');
    await click('#connect');
    assert.equal(await page.evaluate(()=>window.focused.length),1);
    await click('.idle .quick');
    assert.equal(await page.evaluate(()=>window.requests.length),5);
    assert.equal(await page.evaluate(()=>window.focused.at(-1)),await get('#client-picker').inputValue());
    await click('#disconnect');
    assert.equal(await get('.idle .state').textContent(),'在线 · 可请求控制');
    assert.equal(await get('.idle .quick').textContent(),'请求控制');
    // A download-only choice during reconnect is never consent to install.
    await click('.device:first-child .quick');
    assert.equal(await get('.device:first-child .state').textContent(),'正在控制');
    await page.evaluate(() => window.retry());
    await get('#cancel').waitFor();
    assert.equal(await get('.device:first-child .state').textContent(),'正在重连');
    await click('.device:first-child .quick');
    assert.equal(await page.evaluate(()=>window.requests.length),6);
    assert.equal(await page.evaluate(()=>window.focused.length),2);
    await click('#settings');
    await click('#check-update');
    assert.equal(await get('#install-update').textContent(),'下载更新');
    await click('#install-update');
    await get('#disconnect').waitFor();
    await page.evaluate(() => window.finish('closed'));
    await get('#disconnect').waitFor({state:'hidden'});
    await page.evaluate(() => window.downloadDone());
    await get('#install-update').waitFor();
    assert.equal(await get('#install-update').textContent(),'安装并重启');
    assert.deepEqual(await page.evaluate(() => window.installs),['0.6.1']);
    await click('#dismiss-update');
    const cli = (cmd, fields={}) => page.evaluate(q=>window.cli(q),{cmd,...fields});
    assert.equal((await cli('status')).management,true);
    await click('#settings');
    await get('#cli-enabled').uncheck();
    assert.equal((await cli('status')).management,false);
    assert.equal((await cli('host.stop')).error,'disabled');
    assert.equal((await cli('client.snapshot')).error,'disabled');
    await get('#cli-enabled').check();
    const report=await cli('doctor');
    assert.equal(report.lan,true);
    assert.equal(report.diagnostics.schema,contract.diagnosis.schema);
    assert.equal((await cli('host.capabilities')).displays,2);
    assert.equal((await cli('host.audio.devices'))[0].id,'a');
    assert.equal((await cli('host.access.status')).clipboard,true);
    assert.equal((await cli('host.pause')).accepted,true);
    assert.equal(await page.evaluate(()=>window.savedPause),true);
    assert.equal((await cli('host.resume')).accepted,true);
    assert.equal(await page.evaluate(()=>window.savedPause),false);
    await startHost();
    await page.evaluate(()=>window.eventFromWorker('READY'));
    await click('#settings');
    assert(await clipboard.isEnabled());
    await clipboard.check();
    assert.equal((await cli('host.access.status')).clipboard,true);
    await clipboard.uncheck();
    assert.equal((await cli('host.access.status')).clipboard,false);
    await page.evaluate(()=>window.eventFromWorker('APPROVE once 192.168.1.36 password 1'));
    const [pending] = await cli('host.requests');
    assert.equal(pending.ip,'192.168.1.36');
    assert.equal((await cli('client.connect',{ip:'192.168.1.91',mode:'trusted'})).error,'busy');
    assert.equal((await cli('host.reject',{id:'r0'})).error,'not_found');
    await click('#allow');
    const [session] = await cli('host.sessions');
    assert.equal(session.state,'connected');
    await click('#settings');
    await page.evaluate(()=>{window.clipboardSaveFailed=true});
    await clipboard.click();
    assert(!await clipboard.isChecked() && await clipboard.isEnabled());
    await page.evaluate(()=>{window.clipboardSaveFailed=false;window.remoteActive=true});
    const prompts=[];
    const unexpectedPrompt=d=>{ prompts.push(d.message());return d.dismiss(); };
    page.on('dialog',unexpectedPrompt);
    for (const enabled of [true,false,true,false]) {
      await clipboard.setChecked(enabled);
      assert.equal((await cli('host.access.status')).clipboard,enabled);
      assert.equal((await cli('host.sessions'))[0].id,session.id);
    }
    page.off('dialog',unexpectedPrompt);
    assert.deepEqual(prompts,[]);
    await page.evaluate(()=>{window.remoteActive=false});
    assert.equal((await cli('host.access.settings')).accepted,true);
    assert(await get('#host #access-policy').isVisible());
    assert(await get('#peers').isVisible());
    assert.equal((await cli('host.sessions'))[0].id,session.id);
    await page.evaluate(()=>window.eventFromWorker('STATS 1 2 29 1700 80 h264'));
    assert.equal((await cli('host.stats'))[0].stats.fps,29);
    assert.equal((await cli('host.status')).sessions,1);
    // A -> B -> C. A reverse attempt must leave both the original controller
    // and every unrelated viewer intact, including from the CLI.
    await click('#out');
    assert(await get('#connect').isEnabled());
    await get('#ip').press('Escape');
    const beforeReverse = await page.evaluate(()=>window.requests.length);
    await get('#ip').fill(session.ip);
    await click('#connect');
    assert.match(await get('#info').textContent(),/互相控制/);
    assert.equal((await cli('client.connect',{ip:session.ip,mode:'password',secret:'fake-password'})).error,'busy');
    assert.equal(await page.evaluate(()=>window.requests.length),beforeReverse);
    await get('#ip').fill('192.168.1.52');
    await get('#password').fill('fake-password');
    await click('#connect');
    assert.equal((await cli('client.status')).state,'connected');
    assert.equal((await cli('host.sessions'))[0].id,session.id);
    assert.equal(await get('#end-share').textContent(),'结束被控');
    assert.equal(await get('#disconnect').textContent(),'断开远控');
    assert.equal((await cli('client.connect',{ip:'192.168.1.53',mode:'password',secret:'fake-password'})).accepted,true);
    assert.equal((await cli('client.sessions')).length,2);
    assert.equal((await cli('client.disconnect_all')).accepted,true);
    assert.deepEqual(await cli('client.sessions'),[]);
    assert.equal((await cli('host.sessions'))[0].id,session.id);
    assert.equal((await cli('host.disconnect',{id:'s0'})).error,'not_found');
    assert.equal((await cli('host.disconnect',{id:session.id})).accepted,true);
    await page.evaluate(()=>window.finishHost());
    await page.evaluate(()=>{window.delayConnect=true});
    assert.equal((await cli('client.connect',{ip:'192.168.1.52',mode:'password',secret:'test-password-0'})).accepted,true);
    assert.equal((await cli('client.status')).state,'connecting');
    assert.equal((await cli('client.connect',{ip:'192.168.1.52',mode:'trusted'})).error,'busy');
    await page.evaluate(()=>{window.delayConnect=false;window.completeConnect()});
    assert.equal((await cli('client.status')).state,'connected');
    assert.equal((await cli('client.snapshot')).worker,true);
    assert.equal((await cli('client.select',{display:1})).worker,true);
    const one=(await cli('client.status')).id;
    const two=(await cli('client.connect',{ip:'192.168.1.53',mode:'password',secret:'other-password'})).session;
    assert.notEqual(one,two);
    const route=(target,operation)=>cli('client.route',{target,operation});
    assert.equal((await cli('client.sessions')).length,2);
    assert.equal((await cli('status')).client.state,'multiple');
    await click('#in');
    await get('#policy-pass').check();
    await get('#new-password').fill('local-only');
    await click('#access-save');
    await page.waitForFunction(()=>window.savedAccess?.password==='local-only');
    assert.equal((await cli('client.sessions')).length,2);
    await click('#out');
    assert.equal((await cli('client.snapshot')).error,'ambiguous_session');
    assert.equal((await cli('client.disconnect')).error,'ambiguous_session');
    assert.equal((await route('192.168.1.52','client.stats')).session,one);
    assert.equal((await route(two,'client.snapshot')).session,two);
    await get('#client-picker').selectOption(one);
    assert.equal((await cli('client.input')).error,'ambiguous_session');
    assert.equal((await route(two,'client.input')).session,two);
    assert.equal((await route(two,'client.text')).session,two);
    await get('#client-picker').selectOption(two);
    await click('.device:nth-child(2) .quick');
    assert.equal(await get('#client-picker').inputValue(),one);
    assert.equal(await page.evaluate(()=>window.focused.at(-1)),one);
    assert.equal(await page.evaluate(()=>window.workers.size),2);
    const feed = await page.evaluate(()=>window.feed);
    assert(feed.some(s=>s.clients.length===2 && s.client.state==='multiple'));
    assert(!JSON.stringify(feed).includes('36000000'));
    assert.equal((await route(two,'client.disconnect')).accepted,true);
    assert.equal((await route(two,'client.status')).error,'not_found');
    assert.equal((await cli('client.status')).id,one);
    assert.equal((await cli('client.connect',{ip:'192.168.1.52',mode:'password',secret:'test-password-1'})).error,'busy');
    assert.equal((await route('192.168.1.52','client.stats')).session,one);
    assert.equal(await page.evaluate(()=>window.focused.length),3);
    await click('#disconnect');
    const again=(await cli('client.connect',{ip:'192.168.1.52',mode:'password',secret:'test-password-1'})).session;
    assert.notEqual(again,one);
    assert.equal((await cli('client.status')).id,again);
    assert.equal((await cli('client.disconnect')).accepted,true);
    await get('#disconnect').waitFor({state:'hidden'});
    assert.equal((await cli('client.status')).state,'idle');
    for (const ip of ['192.168.1.52','192.168.1.53']) await cli('client.connect',{ip,mode:'password',secret:'test-password-0'});
    assert.equal((await cli('client.disconnect_all')).accepted,true);
    assert.deepEqual(await cli('client.sessions'),[]);
    // Standby stays attached during outbound sessions. Ending the new
    // inbound connection must not stop the existing viewer.
    await startHost();
    await page.evaluate(()=>{window.labTrusted=true;window.eventFromWorker('READY')});
    assert.equal((await cli('client.connect',{ip:'192.168.1.92',mode:'trusted'})).error,'not_found');
    assert.equal(await page.evaluate(()=>window.trustedTarget),'192.168.1.92');
    assert.equal((await cli('host.status')).state,'standby');
    const trusted=await cli('client.connect',{ip:'192.168.1.91',mode:'trusted'});
    assert.equal(await page.evaluate(()=>window.trustedTarget),'192.168.1.91');
    assert.equal(trusted.accepted,true);
    assert.equal((await cli('host.status')).state,'standby');
    await page.evaluate(()=>{
      window.eventFromWorker('ADMITTED 192.168.1.36 1 password');
      window.eventFromWorker('CONNECTED 1');
    });
    assert.equal((await cli('host.status')).state,'hosting');
    assert.equal((await cli('host.disconnect_all')).accepted,true);
    assert.equal((await cli('host.status')).state,'idle');
    assert.equal((await cli('client.status')).id,trusted.session);
    assert.equal((await route(trusted.session,'client.disconnect')).accepted,true);
    await page.evaluate(()=>{window.labTrusted=false});
    await page.setViewportSize({width:430,height:440});
    await click('#in');
    await click('#edit-device-name');
    await get('#name-input').fill('工作'.repeat(16));
    await shot('narrow-device-name');
    await click('#save-name');
    for (const tab of ['#out','#in','#settings']) {
      await click(tab);
      await shot('narrow-' + tab.slice(1));
      assert(await page.evaluate(() => document.body.scrollWidth <= innerWidth &&
        document.querySelector('main').scrollWidth <= document.querySelector('main').clientWidth));
    }
    await page.evaluate(() => window.officeIdle(false));
    await click('#out');
    await click('.device:nth-child(2) .select');
    await click('#settings');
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
    await page.goto(url+'?recovery');
    assert(await get('#preferences').isVisible());
    assert.equal(await get('dialog[open]').count(),0);
    await page.evaluate(()=>{window.inTray=false;window.scanFailed=true});
    await click('#out');
    await page.waitForFunction(()=>document.querySelector('#empty').textContent.includes('未能获取'));
    assert(await get('#refresh').isEnabled());
    await page.evaluate(()=>{window.scanFailed=false});
    await page.keyboard.press('F5');
    await get('.quick').first().waitFor();
    assert.doesNotMatch(await get('#info').textContent(),/查找失败/);
    await page.evaluate(()=>{window.missing=true});
    await click('#refresh');
    assert.equal(await get('.device:first-child .state').textContent(),'正在确认');
    await click('#refresh');
    assert.equal(await get('.device:first-child .state').textContent(),'离线');
    await page.evaluate(()=>{window.missing=false;window.blocked=true});
    await click('#refresh');
    assert.equal(await get('.device:first-child .state').textContent(),'远控未响应');
    await get('#ip').fill('10.5.4.3');
    await click('#connect');
    await get('#direct').waitFor();
    assert.equal(await get('#direct-input').inputValue(),'10.5.4.3');
    await click('#direct-cancel');
    await click('#connect-direct');
    assert.equal(await get('#direct-input').inputValue(),'10.5.4.3');
    await click('#direct-cancel');
    await get('#password').press('Escape');
    await get('#password').fill('test-password');
    await page.evaluate(() => activate(document.getElementById('in')));
    await page.goto(url + '?native');
    await get('#minimize').waitFor({state:'hidden'});
    assert(await get('#controller').isVisible());
    assert.equal(await get('#password').inputValue(),'');
    assert.equal(await page.evaluate(() => window.scans),0);
    await page.keyboard.press('Control+3');
    await page.reload();
    assert(await get('#host').isVisible());
    await page.evaluate(() => localStorage.setItem('mainTab', 'approval'));
    await page.reload();
    assert(await get('#conversations').isVisible());
    const zoom = () => page.evaluate(async () => { await zoomReady; return window.pageZoom; });
    await get('#chat-search').fill('Office');
    await page.keyboard.press('Control+Equal');
    await page.keyboard.press('Control+Shift+Equal');
    assert.equal(await zoom(), 1.2);
    assert.equal(await get('#main-zoom').innerText(),'120%');
    assert.equal(await get('#chat-search').inputValue(),'Office');
    assert(await get('#chat-search').evaluate(el => el === document.activeElement));
    await page.reload();
    assert.equal(await zoom(), 1.2);
    await page.keyboard.press('Control+Alt+Minus');
    await page.evaluate(() => document.dispatchEvent(new KeyboardEvent('keydown',
      {key:'-',ctrlKey:true,isComposing:true})));
    assert.equal(await zoom(), 1.2);
    for (let i=0; i<4; i++) await page.keyboard.press('Control+NumpadAdd');
    assert.equal(await zoom(), 1.5);
    // Simulate the CSS viewport of a minimum-size WebView at maximum zoom.
    await page.setViewportSize({width:Math.round(main.minWidth/1.5),height:Math.round(main.minHeight/1.5)});
    assert(await get('#chat-list').evaluate(el => el.clientHeight >= 60));
    assert(await page.evaluate(() => document.body.scrollWidth <= innerWidth));
    await click('#palette');
    assert(await get('#appearance').evaluate(el => el.scrollWidth <= el.clientWidth));
    await page.keyboard.press('Escape');
    // Playwright sends Insert for Numpad0 with Num Lock off. Preserve Ctrl+Insert.
    await page.keyboard.press('Control+Numpad0');
    assert.equal(await zoom(), 1.5);
    await page.dispatchEvent('body','keydown',{key:'0',code:'Numpad0',location:3,ctrlKey:true});
    assert.equal(await zoom(), 1);
    await page.keyboard.press('Control+NumpadSubtract');
    assert.equal(await zoom(), 0.9);
    await page.keyboard.press('Control+Minus');
    await page.keyboard.press('Control+Minus');
    assert.equal(await zoom(), 0.8);
    await page.keyboard.press('Control+0');
    assert.equal(await zoom(), 1);
    assert(await get('#main-zoom').isHidden());
    assert.deepEqual(errors,[]);
    console.log('Window controls, stop recovery, updates, tabs, LAN, disconnect and narrow window passed');
  } finally { await browser.close(); }
}
run().catch(e => { console.error(e); process.exitCode = 1; });
