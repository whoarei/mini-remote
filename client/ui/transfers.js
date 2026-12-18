'use strict';
// Only attach actions available for this message. The closure captures the room
// that received the offer, even if the user switches rooms during a native dialog.
window.chatTransfers=(()=>{
 const paths={
  "download": "M12 3v12M7 10l5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4",
  "folder": "M3 19V6q0-2 2-2h4l2.5 2.5H19q2 0 2 2V10M3 19l2-7.5q.3-1.5 2-1.5h14a1 1 0 0 1 1 1.4l-1.8 7.4c-.2.8-.7 1.2-1.5 1.2H4q-1 0-1-1Z",
  "as": "M10 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h10l4 4v2M7 3v6h8V3M7 20v-7h5m1 5 6.5-6.5a1.4 1.4 0 0 1 2 2L15 20l-3 1Z",
  "play": "M7 4v16l13-8Z",
  "pause": "M8 5v14m8-14v14",
  "x": "M6 6l12 12M6 18 18 6",
  "locate": "M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0ZM12 2v4m0 12v4M2 12h4m12 0h4m-8-10a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z",
  "refresh": "M20.5 10a8.5 8.5 0 0 0-15-4L3 9m0-5v5h5M3.5 14a8.5 8.5 0 0 0 15 4l2.5-3m0 5v-5h-5",
  "clip": "M20.5 11.5 12 20a6 6 0 0 1-8.5-8.5l9-9a4.25 4.25 0 0 1 6 6L9.4 17.6a2.3 2.3 0 0 1-3.2-3.2l8.6-8.6",
  "photo": "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM4 18l5-5 3 3 4-5 5 6M10 8a1.5 1.5 0 1 1-3 0 1.5 1.5 0 1 1 3 0Z",
  "send": "M3 10 21 3l-7 18-3-8ZM11 13 21 3",
  "cast": "M3 14V5q0-2 2-2h14q2 0 2 2v11q0 2-2 2h-4m-12 3h.1M3 16q5 0 5 5m-5-10q10 0 10 10",
  "pointer": "M8.5 19H4q-2 0-2-2V5q0-2 2-2h15q2 0 2 2v6M11 10l11 5-5 1.5-2 5.5Z",
  "check": "m4 12 5 5L20 6",
  "files": "M6 3h9l5 5v11a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM14 3v6h6M8 13h8m-8 4h5",
  "done": "M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM7 12l3.5 3.5 6.5-7",
  "copy": "M10 8h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2ZM4 15a2 2 0 0 1-1-1.73V5a2 2 0 0 1 2-2h8.27A2 2 0 0 1 15 4",
  "expand": "M6 18 18 6M7 6h11v11"
};
 const svg=k=>'<svg aria-hidden="true" viewBox="0 0 24 24"><path d="'+paths[k]+'"/></svg>';
 const size=n=>n>=1048576?(n/1048576).toFixed(1)+' MB':n>=1024?(n/1024).toFixed(1)+' KB':n+' B';
 const percent=m=>Math.min(100,Math.floor((m.bytes||0)*100/Math.max(1,m.size)));
 function remaining(seconds){
  if(!Number.isFinite(seconds))return '估算中…';
  const h=Math.floor(seconds/3600),min=Math.floor(seconds/60)%60,s=seconds%60;
  if(h)return h+' 小时 '+min+' 分';
  return (min?min+' 分 ':'')+s+' 秒';
 }
 function updateRate(root,m){
  const row=root.querySelector('.transfer-rate');
  if(!row)return;
  row.firstChild.textContent=m.speed==null?'测速中…':size(m.speed)+'/s';
  row.lastChild.textContent='剩余 '+remaining(m.eta);
 }
 function node(tag,cls,text){
  const el=document.createElement(tag);
  if(cls)el.className=cls;
  if(text!==undefined)el.textContent=text;
  return el;
 }
 const hint=node('div','transfer-hint');
 hint.hidden=true;hint.setAttribute('role','tooltip');document.body.append(hint);
 let timer,target;
 function clearHint(){
  clearTimeout(timer);hint.hidden=true;target=null;
 }
 function describe(b,label,detail=''){
  b.setAttribute('aria-label',label);
  b.dataset.hint=detail?label+'\n'+detail:label;
 }
 function showHint(b,delay){
  if(!b||b.disabled||b===target)return;
  clearHint();target=b;
  timer=setTimeout(()=>{
   if(!b.isConnected||!b.getClientRects().length)return clearHint();
   hint.textContent=b.dataset.hint;hint.hidden=false;
   const r=b.getBoundingClientRect(),h=hint.offsetHeight,w=hint.offsetWidth;
   hint.style.left=Math.max(6,Math.min(innerWidth-w-6,r.left+(r.width-w)/2))+'px';
   hint.style.top=(r.top>h+10?r.top-h-6:r.bottom+6)+'px';
  },delay);
 }
 document.addEventListener('pointerover',e=>showHint(e.target.closest('[data-hint]'),220));
 document.addEventListener('pointerout',e=>{if(target&&!target.contains(e.relatedTarget))clearHint()});
 document.addEventListener('focusin',e=>{if(e.target.matches('[data-hint]:focus-visible'))showHint(e.target,0)});
 document.addEventListener('focusout',clearHint);
 document.addEventListener('pointerdown',clearHint);
 document.addEventListener('keydown',e=>{if(e.key==='Escape')clearHint()});
 document.addEventListener('scroll',clearHint,true);
 window.addEventListener('blur',clearHint);
 function tool(icon,label,cb,detail){
  const b=node('button','transfer-tool');
  b.type='button';b.dataset.icon=icon;b.innerHTML=svg(icon);
  describe(b,label,detail);
  b.onclick=()=>{clearHint();cb()};
  return b;
 }
 function status(m){
  const el=node('small','file-status');
  const progress=m.started&&!m.done;
  el.textContent=size(m.size)+'  ·  '+(m.saving?'保存中…':m.state)+(progress?'  '+percent(m)+'%':'');
  return el;
 }
 function updateProgress(m){
  const progress=m.element?.querySelector('progress');
  if(!progress)return;
  progress.value=percent(m);
  m.element.querySelector('.file-status').textContent=status(m).textContent;
  updateRate(m.element,m);
 }
 function actions(m,opts,preview=false){
  const {closed,folder,save,run,reveal,locate,stop,retry}=opts;
  const picture=!!m.picture;
  const tools=node('div','file-tools');
  tools.setAttribute('role','group');tools.setAttribute('aria-label',picture?'图片操作':'文件操作');
  const available=picture&&!closed,source=m.path||m.source;
  const add=(...args)=>tools.append(tool(...args));
  if(available)add('copy','复制图片',()=>run('copy_image'));
  if(m.done){
   if(source)add('folder','打开所在目录',()=>reveal(source),source);
   else if(available&&!m.out)add('download','保存原图',()=>save(false),folder);
   if(!m.out&&(available||m.path))add('as','另存为',()=>save(true));
   if(available&&!preview)add('expand','放大预览',()=>run('preview'));
   if(!closed&&m.retrySource)add('refresh','重新发送',retry);
  }else if(!closed){
   if(m.started){
    add(m.paused?'play':'pause',m.paused?'继续传输':'暂停传输',()=>run(m.paused?'resume':'pause'));
   }else if(!m.out&&!m.image){
    add(m.retry?'refresh':'download',m.retry?'重试接收':'接收',()=>save(false),folder);
    add('as','另存为',()=>save(true));
   }
   add('x',m.started||m.image?'取消传输':m.out?'取消发送':'拒绝接收',stop);
  }
  if(locate&&!preview)add('locate','定位到消息',locate);
  if(m.saving)for(const b of tools.querySelectorAll('[data-icon=download],[data-icon=as],[data-icon=refresh]'))b.disabled=true;
  if(preview)for(const b of tools.children){
   // A document-level tooltip cannot overlay a native modal dialog.
   b.title=b.dataset.hint;delete b.dataset.hint;
  }
  return tools;
 }
 function card(m,opts){
  const {closed,run}=opts;
  const picture=!!m.picture,source=m.path||m.source;
  const tools=actions(m,opts);
  const root=node('div',picture?'picture-card':'file-card transfer-card');
  const name=node('span','attachment-name',m.name);
  name.title=source||m.name;
  if(picture){
   const photo=node('button','chat-picture'),img=new Image();
   img.alt=m.name;img.src=m.picture;photo.append(img);
   photo.disabled=closed;photo.setAttribute('aria-label','预览 '+m.name);
   photo.onclick=()=>run('preview');
   const meta=node('div','image-meta'),format=node('i','image-format');
   format.innerHTML=svg('photo');
   meta.append(format,name,node('small','',size(m.size)));
   if(m.saving||m.path||m.out||closed){
    const label=m.saving?'保存中…':m.path?'已保存':m.out?'已发送':'已结束';
    const tag=node('small','image-state',label);
    if(m.path||m.out)tag.insertAdjacentHTML('afterbegin',svg('check'));
    meta.append(tag);
   }
   root.append(tools,photo,meta);
  }else{
   const main=node('div','transfer-main'),type=node('i','file-type');
   const ext=m.name.includes('.')?m.name.split('.').pop().toUpperCase():'';
   type.textContent=/^[A-Z0-9]{1,4}$/.test(ext)?ext:'FILE';
   type.dataset.ext=type.textContent;
   const meta=node('div','file-meta');
   meta.append(name,status(m));main.append(type,meta,tools);root.append(main);
   if(m.started&&!m.done){
    const bar=node('progress');bar.max=100;bar.value=percent(m);
    bar.setAttribute('aria-label',m.out?'发送进度':'接收进度');root.append(bar);
    if(!m.paused){
     const rate=node('small','transfer-rate');
     rate.append(node('span'),node('span'));root.append(rate);
     updateRate(root,m);
    }
   }
  }
  return root;
 }
 function png(data){
  if(Uint8Array.fromBase64)return new Blob([Uint8Array.fromBase64(data)],{type:'image/png'});
  const binary=atob(data),bytes=new Uint8Array(binary.length);
  for(let i=0;i<bytes.length;i++)bytes[i]=binary.charCodeAt(i);
  return new Blob([bytes],{type:'image/png'});
 }
 return {card,actions,tool,describe,svg,png,updateProgress,clearHint};
})();
