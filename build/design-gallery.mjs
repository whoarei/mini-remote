// Optional single-file reader for the design docs. The SVGs are the editable
// sources. The Markdown index defines the order, groups and chapter links.
import {mkdirSync, readFileSync, readdirSync, writeFileSync} from 'node:fs';
import assert from 'node:assert/strict';

const root = new URL('../', import.meta.url);
const dir = new URL('docs/diagrams/', root);
const read = path => readFileSync(new URL(path, dir), 'utf8').replaceAll('\r\n','\n');
const escape = s => s.replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
const entries = [];
let group;
for (const line of read('README.md').split('\n')) {
  if (line.startsWith('## ')) group = line.slice(3);
  if (!/^\| \d/.test(line)) continue;
  const row = line.match(/^\| (\d+) \| \[([^\]]+)\]\(([a-z0-9-]+)\.svg\) \| \[[^\]]+\]\((\.\.\/design\/[\w-]+\.md)#([^)]+)\) \|$/);
  assert(row && group, 'Invalid diagram index entry: ' + line);
  const [,number,label,id,file,anchor] = row;
  const source = read(file);
  const sections = source.split(/^## /m).slice(1);
  const section = sections.find(s => s.split('\n', 1)[0].toLowerCase()
    .replace(/[^\p{L}\p{N} _-]/gu,'').replaceAll(' ','-') === anchor);
  assert(section, 'Missing chapter: ' + file + '#' + anchor);
  assert(section.includes('](../diagrams/' + id + '.svg)'), 'Missing image in ' + file + '#' + anchor + ': ' + id);
  const svg = read(id+'.svg');
  const desc = svg.match(/<desc id="desc">([^<]+)<\/desc>/)?.[1];
  assert(desc && svg.includes('<title id="title">') && svg.includes('>'+number+'</text>'), 'Check metadata: '+id);
  assert(!entries.some(e=>e.number===number || e.id===id), 'Duplicate diagram: '+id);
  entries.push({id, number, group:escape(group), label:escape(label), desc:desc.replaceAll('"','&quot;'),
    data:Buffer.from(svg).toString('base64')});
}
assert(entries.length && readdirSync(dir).filter(n=>n.endsWith('.svg')).length===entries.length,
  'List every SVG in docs/diagrams/README.md');
const nav = entries.map((item,i) =>
  (entries[i-1]?.group===item.group ? '' : '<h2>'+item.group+'</h2>') +
  `<a href="#${item.id}"><span>${item.number}</span>${item.label}</a>`).join('\n');
const options = entries.map(item=>`<option value="${item.id}">${item.number}　${item.label}</option>`).join('');
const figures = entries.map(item=>
  `<figure data-id="${item.id}" data-group="${item.group}"><img src="data:image/svg+xml;base64,${item.data}" alt="${item.desc}"></figure>`
).join('\n');

const html = `<!doctype html>
<html lang="zh-CN">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>mini-remote 设计图册</title>
<style>
*{box-sizing:border-box}
body{margin:0;font:15px/1.5 "Microsoft YaHei","PingFang SC","Noto Sans CJK SC",sans-serif;color:#122942;background:#f3f6fa;display:grid;grid-template-columns:252px minmax(0,1fr);height:100vh;height:100dvh}
aside{display:flex;flex-direction:column;background:#112740;color:#fff;min-height:0}
h1{margin:0;padding:20px;font-size:18px;border-bottom:1px solid #ffffff24}
h1 b{font-weight:500;color:#9bc3ff;margin-left:10px;font-size:15px}
h2{margin:16px 12px 5px;color:#aabed4;font-size:13px;font-weight:500}
nav{overflow:auto;padding:0 10px 20px;scrollbar-width:thin}
nav a{display:flex;align-items:center;text-decoration:none;color:#edf4ff;padding:7px 12px;border-radius:7px;gap:13px;font-size:14px}
nav a span{font:14px Consolas,monospace;color:#96b3d3}
nav a:hover{background:#223e60}
nav a[aria-current]{background:#2257c7;color:white}
nav a[aria-current] span{color:white}
:focus-visible{outline:3px solid #f5aa36;outline-offset:1px}
main{display:grid;grid-template-rows:auto minmax(0,1fr) auto;min-height:0}
header,footer,.tools{display:flex;align-items:center;gap:8px}
header,footer{padding:12px 22px;background:#fff;justify-content:space-between;flex-wrap:wrap}
header{border-bottom:1px solid #dbe4ee}
footer{border-top:1px solid #dbe4ee}
#section{font-weight:650}
button,.tools a,select{color:#254565;background:white;border:1px solid #cfdaea;padding:6px 12px;min-height:35px;border-radius:7px;cursor:pointer;line-height:1.3;font:inherit;font-size:14px;text-decoration:none}
button:hover:enabled,.tools a:hover{border-color:#2257c7;color:#2257c7;background:#edf4ff}
button:disabled{cursor:default;opacity:.45}
#next:enabled{color:#fff;background:#2257c7;border-color:#2257c7}
#reset{min-width:86px}
#counter{font-variant-numeric:tabular-nums;color:#455e76;font-size:14px}
#stage{overflow:auto;padding:20px;display:flex;min-height:0;min-width:0}
figure{display:none;flex:none;margin:auto}
figure.active{display:block}
img{width:100%;display:block;border-radius:12px;box-shadow:0 5px 24px #1127400d;cursor:zoom-in}
.zoomed img{cursor:zoom-out}
select,#summary{display:none}
@media(max-width:860px){
  body{grid-template-columns:minmax(0,1fr);grid-template-rows:100%}
  aside,#section{display:none}
  select{display:block;max-width:100%}
  header,footer{padding:10px 12px}
  #stage{padding:8px}
  .tools{gap:5px;flex-wrap:wrap}
  .tools a,.tools button{padding:6px 9px}
}
@media screen and (max-width:620px) and (min-height:520px){
  main{grid-template-rows:auto minmax(0,1fr) auto auto}
  #summary{display:block;color:#455e76;font-size:14px;line-height:1.7;margin:0 16px 16px}
  #summary b{display:block;margin-bottom:4px;color:#122942}
}
@media print{
  @page{size:A4 landscape;margin:9mm}
  body,main,#stage{display:block;overflow:visible;height:auto;background:white;padding:0}
  header,footer,aside{display:none}
  figure,figure.active{display:block;break-inside:avoid;width:100%!important}
  figure+figure{break-before:page}
  img{height:187mm;object-fit:contain;box-shadow:none}
}
</style>
<aside><h1>mini-remote<b>设计图册</b></h1><nav aria-label="设计图目录">${nav}</nav></aside>
<main>
<header>
 <div id="section"></div>
 <select aria-label="选择设计图">${options}</select>
 <div class="tools">
  <button id="minus" aria-label="缩小">−</button><button id="reset">适应窗口</button><button id="plus" aria-label="放大">＋</button>
  <a id="save">保存 SVG</a><button id="print">打印全部</button>
 </div>
</header>
<div id="stage" tabindex="0" aria-label="设计图，左右方向键切换">${figures}</div>
<div id="summary"><b>点图放大查看细节</b><span></span></div>
<footer><button id="prev">← 上一张</button><span id="counter" aria-live="polite"></span><button id="next">下一张 →</button></footer>
</main>
<script>
const $ = id=>document.getElementById(id);
const figures = [...document.querySelectorAll('figure')], links=[...document.querySelectorAll('nav a')];
const select=document.querySelector('select'), stage=$('stage');
let index=0, zoom=1;
function fit(){
 const fig=figures[index], img=fig.firstElementChild;
 if(!img.naturalWidth)return;
 const pad=2*parseFloat(getComputedStyle(stage).paddingLeft);
 const w=Math.min(stage.clientWidth-pad,(stage.clientHeight-pad)*img.naturalWidth/img.naturalHeight);
 fig.style.width=Math.max(1,Math.floor(w*zoom))+'px';
 stage.classList.toggle('zoomed',zoom>1);
 $('reset').textContent=zoom===1?'适应窗口':Math.round(100*zoom)+'%';
 $('minus').disabled=zoom<=.5;
 $('plus').disabled=zoom>=4;
}
function show(){
 index=Math.max(0,figures.findIndex(el=>el.dataset.id===location.hash.slice(1)));
 const fig=figures[index], id=fig.dataset.id;
 figures.forEach((el,i)=>el.classList.toggle('active',i===index));
 links.forEach((el,i)=>i===index?el.setAttribute('aria-current','page'):el.removeAttribute('aria-current'));
 links[index].scrollIntoView({block:'nearest'});
 select.value=id;
 $('section').textContent=fig.dataset.group+'　/　'+select.selectedOptions[0].textContent.slice(3);
 $('summary').lastElementChild.textContent=fig.firstElementChild.alt;
 $('counter').textContent=(index+1)+' / '+figures.length;
 $('prev').disabled=!index;
 $('next').disabled=index===figures.length-1;
 $('save').href=fig.firstElementChild.src;
 $('save').download=id+'.svg';
 zoom=1;fit();stage.scrollTo(0,0);
}
function step(delta){const fig=figures[index+delta];if(fig)location.hash=fig.dataset.id}
function scale(delta){zoom=delta?Math.max(.5,Math.min(4,zoom+delta)):1;fit()}
stage.onclick=event=>{
 const img=event.target;
 if(img.tagName!=='IMG')return;
 if(zoom>1){scale(0);return}
 const x=event.offsetX/img.clientWidth, y=event.offsetY/img.clientHeight;
 zoom=stage.clientWidth<620?3:2;
 fit();
 stage.scrollTo(x*img.clientWidth-stage.clientWidth/2,y*img.clientHeight-stage.clientHeight/2);
};
select.onchange=()=>location.hash=select.value;
$('prev').onclick=()=>step(-1);
$('next').onclick=()=>step(1);
$('minus').onclick=()=>scale(-.25);
$('plus').onclick=()=>scale(.25);
$('reset').onclick=()=>scale(0);
$('print').onclick=()=>window.print();
document.addEventListener('keydown',event=>{
 if(event.target===select||event.ctrlKey||event.altKey||event.metaKey)return;
 if(event.key==='ArrowRight'||event.key==='ArrowLeft'){
  event.preventDefault();step(event.key==='ArrowRight'?1:-1);
 }
});
window.addEventListener('hashchange',show);
new ResizeObserver(fit).observe(stage);
window.addEventListener('load',fit);
show();
</script>
</html>`;
mkdirSync(new URL('dist/',root),{recursive:true});
writeFileSync(new URL('dist/mini-remote-design.html',root),html);
console.log('dist/mini-remote-design.html  ·  '+entries.length+' diagrams');
