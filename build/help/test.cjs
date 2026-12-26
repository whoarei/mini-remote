// Run with Playwright available, just like build/test-tabs.cjs.
const {chromium} = require('playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const {pathToFileURL} = require('node:url');

async function test() {
  const manual=path.resolve(__dirname,'../../dist/mini-remote-help.html');
  const html=fs.readFileSync(manual,'utf8');
  if (process.argv[2]) {
    assert(fs.readFileSync(process.argv[2]).includes(Buffer.from(html)), 'Executable does not embed this exact manual');
  }
  const browser = await chromium.launch({channel:'msedge'});
  try {
    const page = await browser.newPage({offline:true, viewport:{width:1280,height:800}});
    const errors = [];
    page.on('pageerror', e=>errors.push(e.message));
    page.on('request', request=>{if(/^https?:/.test(request.url())) errors.push(request.url())});
    await page.addInitScript(()=>{
      // Keep tests isolated from the system clipboard.
      Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>{window.copied=text}}});
    });
    await page.goto(pathToFileURL(manual).href);
    page.setDefaultTimeout(3200);
    const $ = selector => page.locator(selector);
    assert.equal(await $('main section').count(),10);
    assert.equal(await $('main img').count(),29);
    assert.equal(await $('main img[alt*="只监听以太网和 Tailscale"]').count(),1);
    assert.equal(await $('.popular a[href="#direct"]').count(),1);
    assert.equal(await $('#direct').count(),1);
    assert.match(await $('main').textContent(),/仅填 IP/);
    assert.doesNotMatch(await $('main').textContent(),/每次连接均需在本机确认/);
    for (const section of ['faq','cli']) {
      const headings=await $(`#${section} h3[id], #${section} h4[id]`).evaluateAll(nodes=>nodes.map(h=>'#'+h.id));
      const links=await $(`#${section} .chapter-links a`).evaluateAll(nodes=>nodes.map(a=>a.hash));
      assert(headings.length>0);
      assert.deepEqual(links,headings,`Incomplete or out-of-order links in ${section}`);
    }
    assert.equal(await $('#faq .chapter-links a[href="#service-repair"]').count(),1);
    assert.equal(await $('#login').count(),1);
    assert.equal(await $('#faq .chapter-links a[href="#diagnostics"]').count(),1);
    const guide = require('node:fs').readFileSync(path.resolve(__dirname,'../../docs/cli.md'),'utf8').replace(/\r\n/g,'\n');
    const examples = [...guide.matchAll(/^```\w*\n([\s\S]*?)^```/gm)].map(m=>m[1].replaceAll('172.16.0.79','192.168.1.52'));
    assert.deepEqual(await $('#cli pre code').allTextContents(),examples);
    assert(await page.evaluate(()=>[...document.images].every(img=>img.complete&&img.naturalWidth===Number(img.getAttribute('width')))));
    assert(await page.evaluate(()=>[...document.links].every(a=>!a.hash||document.getElementById(a.hash.substring(1)))));
    assert(!await $('main').textContent().then(s=>/!\[|\{#|\{\{VERSION|172\.16\.0\.79/.test(s)));
    for (const target of ['windows','deepin','all']) {
      await $('button[data-pick='+target+']').click();
      const other=target==='windows'?'deepin':'windows';
      assert.equal(await $('main [data-os='+other+']:visible').count()>0,target==='all');
      assert(await $('main .shot:visible').count()>0);
      assert(await $('#cli-sessions').isVisible());
      assert(await $('#direct').isVisible());
      const controller=await $('#controller').innerText();
      assert(controller.includes('输入对方的 IPv4 地址') && controller.includes('同意添加') && controller.includes('Tailscale'));
      for (const os of ['windows','deepin']) {
        const figures = $('#direct ~ .gallery:not(#manual ~ .gallery) figure[data-os='+os+']');
        assert.equal(await figures.count(),2);
        for (const figure of await figures.all()) assert.equal(await figure.isVisible(),os===target || target==='all');
      }
    }
    assert(!await $('main').textContent().then(s=>/允许接收会话|发起会话|核对连接码/.test(s)));
    for(const word of ['跨网段添加设备','同意添加','正在确认','control_reachable','登录前远控','修改设备名称','运行诊断','清理剩余服务','保存原图','仅观看','前往本机','保存桌面设置','更新服务配置','长期密码','剪贴板','ambiguous_session','CLIPBOARD PUSH','原始比例']){
      await $('#search').fill(word);
      assert(await $('#matches a').count()>0);
      assert(await $('main mark').count()>0);
      await $('#search').press('Enter');
      await page.waitForFunction(()=>location.hash && document.querySelector(location.hash)?.querySelector('mark'));
      assert(await $('#matches').isHidden());
      await $('#search').press('Escape');
      assert.equal(await $('main mark').count(),0);
    }
    await $('#search').fill('找不到的关键词<test>');
    assert.equal(await $('#matches a').count(),0);
    await $('#search').fill('');
    for(const shot of await $('main .shot').all()){
      await shot.click();
      assert(await $('dialog').isVisible());
      assert.equal(await $('dialog img').getAttribute('alt'),await shot.locator('img').getAttribute('alt'));
      await page.keyboard.press('Escape');
      await $('dialog').waitFor({state:'hidden'});
    }
    const btn=$('.codehead button').first();
    await btn.click();
    assert.equal(await page.evaluate(()=>window.copied),(await $('pre code').first().textContent()).trimEnd());
    await page.evaluate(()=>{ navigator.clipboard.writeText=async()=>{throw Error('blocked')} });
    await btn.click();
    assert.equal(await page.evaluate(()=>getSelection().toString().trimEnd()),await page.evaluate(()=>window.copied));
    for (const width of [320,390,768,1024,1366]) {
      await page.setViewportSize({width,height:768});
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'Overflow at '+width);
    }
    await page.setViewportSize({width:390,height:844});
    await page.locator('.popular a[href="#share"]').click();
    await $('#back').click();
    await page.waitForFunction(()=>scrollY===0);
    const fileUrl=page.url().split('#')[0];
    // Exercise the same browser entry points used by the Windows cache and Deepin DEB.
    const cached=fileUrl.replace('help.html','help-share.html');
    await page.route(cached, route=>route.fulfill({contentType:'text/html; charset=utf-8',body:html}));
    await page.goto(cached);
    await page.waitForFunction(()=>location.hash==='#share');
    await page.goto(fileUrl+'#allow-sound');
    await page.waitForFunction(()=>document.getElementById('allow-sound').getBoundingClientRect().top<100);
    assert.deepEqual(errors,[]);
    console.log('Offline navigation, filtering, highlights, image viewer, clipboard fallback and responsive layout passed');
  } finally { await browser.close() }
}
test().catch(e=>{console.error(e);process.exitCode=1});
