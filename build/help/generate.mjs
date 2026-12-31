import {readFileSync, readdirSync, writeFileSync, mkdirSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {execFileSync} from 'node:child_process';
import MarkdownIt from 'markdown-it';

const root = new URL('../../', import.meta.url);
const path = file => fileURLToPath(new URL(file, root));
const read = file => readFileSync(path(file), 'utf8').replace(/\r\n/g, '\n');
const version = JSON.parse(read('client/tauri.conf.json')).version;
if (!read('build/deb/control').includes(`Version: ${version}\n`)) throw Error('DEB version mismatch');
const md = new MarkdownIt({html:false});
const esc = md.utils.escapeHtml;
const used = new Set();
function gallery(lines) {
  const pictures = lines.split('\n').map(line => {
    const match = line.match(/^!\[([^\]]+)\]\(images\/([\w-]+)\.png(?: "([\d ,]+)")?\)$/);
    if (!match) throw Error('Invalid screenshot: ' + line);
    const [,alt,name,coords] = match;
    const bytes = readFileSync(path(`docs/help/images/${name}.png`));
    const w = bytes.readUInt32BE(16), h = bytes.readUInt32BE(20);
    used.add(name);
    const pins = coords?.split(' ').map((pair,i) => {
      const [x,y] = pair.split(',').map(Number);
      if (!(x>0 && x<100 && y>0 && y<100)) throw Error('Invalid marker in ' + line);
      return `<i aria-hidden="true" style="left:${x}%;top:${y}%">${i+1}</i>`;
    }).join('') || '';
    const platform = name.startsWith('deepin') ? 'deepin' : 'windows';
    return `<figure data-os="${platform}"><div class="shot" style="max-width:${w}px"><img alt="${esc(alt)}" width="${w}" height="${h}" src="data:image/png;base64,${bytes.toString('base64')}">${pins}</div><figcaption>${esc(alt)}</figcaption></figure>`;
  });
  return `<div class="gallery g${pictures.length}">${pictures.join('')}</div>`;
}
const rules = md.renderer.rules;
rules.table_open = () => '<div class="table-wrap"><table>';
rules.table_close = () => '</table></div>';
rules.blockquote_open = () => '<div class="callout amber">';
rules.blockquote_close = () => '</div>';
const cliIds = new Map(Object.entries({
  '准备':'setup','两台电脑完成一次协助':'first-connection','同时远控多台电脑':'sessions','命令表':'commands',
  '在已连接的会话中操作桌面':'desktop','文字输入与剪贴板':'text','批处理与操作记录':'batch',
  'AI Skill':'skill','访问管理和诊断':'diagnose','供脚本和 AI 使用':'ai'
}));
function cliGuide(){
  let source = read('docs/cli.md');
  if(!source.startsWith('# mrctl 命令行指南 · '+version+'\n')) throw Error('Update CLI version before publishing');
  source = source.replace(/^# .+\n\n\[返回首页\].+\n/, '# CLI 与 AI\n')
    .replace('[Skill](../skills/mini-remote/SKILL.md)', '`skills/mini-remote/SKILL.md`')
    .replaceAll('172.16.0.79','192.168.1.52');
  return source.replace(/^(###?) (.+)$/gm, (_,level,title)=>{
    if (!cliIds.has(title)) throw Error('Assign a stable anchor to '+title);
    return `${level} ${title} {#cli-${cliIds.get(title)}}`;
  });
}
function chapter(id, source) {
  const [title,...body] = source.trim().split('\n');
  if (!title.startsWith('# ')) throw Error('Missing chapter title for ' + id);
  let html = '', platformOpen = false;
  // Split only between blocks, never inside code examples.
  const blocks = body.join('\n').trim().split(/\n\n(?=#{2,3} |!\[)/);
  for (let block of blocks) {
    const heading = block.match(/^(###?) (.+?)(?: \{#([\w-]+)\})?(?:\n+|$)/);
    if (heading) {
      if (platformOpen) html+='</div>';
      const [, level, label, anchor] = heading;
      // Keep the existing filter ID for offline bookmarks and board screenshots.
      const platform = label.startsWith('Linux · ') ? 'deepin' : label.match(/^(Windows|Deepin) · /)?.[1].toLowerCase();
      platformOpen = Boolean(platform);
      if(platform) html+=`<div data-os="${platform}">`;
      const tag = 'h'+(level.length+1);
      html += `<${tag}${anchor?' id="'+anchor+'"':''}>${esc(label)}</${tag}>`;
      block = block.slice(heading[0].length);
    }
    if (block.startsWith('![')) {
      const [images,...more] = block.split('\n\n');
      html+=gallery(images);
      block=more.join('\n\n');
    }
    html+=md.render(block);
  }
  if(platformOpen) html+='</div>';
  if (id==='cli' || id==='faq') {
    const links = Array.from(html.matchAll(/<h[34] id="([\w-]+)">([^<]+)<\/h[34]>/g),
      ([,key,text])=>'<a href="#'+key+'">'+text+'</a>');
    html = '<div class="chapter-links">'+links.join('')+'</div>'+html;
  }
  return {id,title:title.slice(2),html};
}
const sections = readdirSync(path('docs/help')).filter(f=>/^\d\d-.*\.md$/.test(f)).sort()
  .map(f=>chapter(f.slice(3,-3), read('docs/help/'+f).replaceAll('{{VERSION}}', version)));
sections.push(chapter('cli', cliGuide()));
for(const [i,s] of sections.entries()){
  const prev=sections[i-1], next=sections[i+1];
  s.html+=`<div class="pager">${prev?`<a href="#${prev.id}">← ${prev.title}</a>`:'<span></span>'}${next?`<a href="#${next.id}">${next.title} →</a>`:'<a href="#top">返回首页 ↑</a>'}</div>`;
}
const spec = {
  title:'mini-remote 使用手册', project:'mini-remote', documentId:'mini-remote-help',
  subtitle:'操作帮助　/　v'+version, version, eyebrow:'Windows x64　 /　 Linux X11 amd64、arm64　 ·　 v'+version,
  introHtml:`<p class="lead">在能互相访问的可信网络中，两台电脑都能发起或接受远控。选择你现在要做的事。</p>
    <div class="shortcuts"><a href="#discover"><b>我要控制另一台电脑</b><span>连接 · 查找设备并连接 →</span></a><a href="#receive-control"><b>我要请别人帮忙</b><span>本机 · 复制 IP 并确认请求 →</span></a></div>
    <div class="popular"><a href="#conversations">设备会话与文件</a><a href="#direct">跨网段添加设备</a><a href="#stop">结束控制</a><a href="#share">共享剪贴板</a><a href="#allow-sound">开启声音</a><a href="#missing">连接排查</a><a href="#cli-setup">使用 mrctl</a></div>`,
  footer:'mini-remote · v'+version+'　界面截图使用演示数据。平台筛选保留跨平台操作与命令参考。', sections
};
mkdirSync(path('.cache/help'), {recursive:true});
const input=path('.cache/help/manual.json'), output=path('dist/mini-remote-help.html');
writeFileSync(input,JSON.stringify(spec));
execFileSync(process.execPath,[path('build/help/scripts/render.mjs'),'--input',input,'--output',output,'--force'],{stdio:'inherit'});
const html=readFileSync(output,'utf8');
const ids=Array.from(html.matchAll(/ id="([^"]+)"/g),m=>m[1]);
if (new Set(ids).size!==ids.length || html.includes('{{VERSION}}')) throw Error('Duplicate id or unresolved version');
const external = new Set(['https://github.com/whoarei/mini-remote/releases',
  'https://github.com/MolotovCherry/virtual-display-rs/releases/latest']);
for(const [,href] of html.matchAll(/ href="([^"]+)"/g)){
  if(href.startsWith('#') ? !ids.includes(href.slice(1)) : !external.has(href))
    throw Error('Missing anchor or unexpected external URL: '+href);
}
console.log(`${used.size} screenshots, ${ids.length} anchors, ${Buffer.byteLength(html)} bytes`);
