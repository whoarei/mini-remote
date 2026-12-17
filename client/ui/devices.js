'use strict';
window.devicesPage=(()=>{
 const panel=$('#conversations'),modal=$('#conversation-box'),rooms=new Map(),blobs=new Map(),pending=new Map();
 const icons={
  pc:'M4 3h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2ZM8 21h8m-4-4v4',
  clip:'M21 11 12 20a6 6 0 0 1-8.5-8.5l9-9a4 4 0 0 1 5.7 5.7l-9 9a2 2 0 1 1-2.8-2.8l8-8',
  photo:'M3 3h18v18H3ZM3 17l6-6 4 4 3-3 5 5M16 8h-2',
  control:'M10 17H4q-2 0-2-2V5q0-2 2-2h16q2 0 2 2v7M7 21h5m-2-4v4m3-11 9 5-4 1 3 5-2 1-3-5-2 3Z',
  share:'M2 3h20v14H2ZM8 21h8m-4-4v4m0-8V7m-3 3 3-3 3 3',
  plus:'M12 4v16M4 12h16', folder:'M2 7V4h7l3 3h10v13H2ZM2 10h20',
  send:'M22 2 2 10l8 4 4 8ZM10 14 22 2',back:'M15 6l-6 6 6 6',close:'M6 6l12 12M6 18 18 6',
  copy:'M8 8h13v13H8ZM4 16H3V3h13v1',refresh:'M20 11a8 8 0 1 0-2 6M20 5v6h-6'
 };
 const svg=k=>`<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${icons[k]}"/></svg>`;
 const safe=s=>String(s).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
 const button=(id,k,label,show=false)=>`<button id="${id}" title="${label}" aria-label="${label}">${svg(k)}${show?label:''}</button>`;
 panel.innerHTML=`<aside><div class="chat-head"><h2>设备会话</h2>${button('chat-refresh','refresh','刷新')}${button('chat-add','plus','添加设备')}</div>
 <input type="search" id="chat-search" placeholder="搜索设备名或 IP" aria-label="搜索设备"><div id="chat-list"></div>
 <button id="chat-local">${svg('pc')}本机访问与配对码</button></aside>
 <div class="chat-body"><div class="chat-head">${button('chat-back','back','设备列表')}<div id="chat-title"></div>${button('chat-files','folder','会话文件',true)}${button('chat-close','close','结束会话')}</div>
 <div id="messages" role="log" aria-label="会话记录"></div>
 <div id="compose"><div id="staged"></div>
 <textarea id="draft" maxlength="8192" aria-label="消息" placeholder="输入消息或拖入文件 · Shift + Enter 换行"></textarea>
 <div class="chat-actions">${button('add-file','clip','添加文件')}${button('add-image','photo','添加图片')}<i></i>${button('offer-view','share','分享屏幕',true)}${button('ask-control','control','请求控制',true)}
 <button id="chat-send" class="main-action">${svg('send')}发送</button></div></div>
 <input type="file" multiple hidden id="chat-picker"></div>`;
 const input=$('#draft'),list=$('#chat-list'),feed=$('#messages'),picker=$('#chat-picker');
 let active,nearby=[],loading=false,folder='',onlyFiles=false,sharePending=null,chooser=null;
 function send(op,room,data={}){
  let events=null;
  if(op==='connect'||op==='listen'){
   events=new window.__TAURI__.core.Channel();
   events.onmessage=e=>{void event(e).catch(error)};
  }
  const request={op,...data};
  if(room?.sid)request.sid=room.sid;
  return invoke(events?'chat':'chat_action',{request,events});
 }
 const error=e=>{info.textContent=String(e)};
 const sendFailed='发送失败，未提交的内容已保留，请重试';
 function showSendStatus(room){
  if(room.sendFailed)error(sendFailed);
  else if(info.textContent===sendFailed)info.textContent='';
 }
 const cmd=(...args)=>send(...args).catch(error);
 const bytes=n=>n>=1048576?(n/1048576).toFixed(1)+' MB':n>=1024?(n/1024).toFixed(1)+' KB':n+' B';
 function showDialog(title,html){
  modal.innerHTML=`<div class="chat-head"><h2>${title}</h2>${button('modal-close','close','关闭')}</div>${html}`;
  $('#modal-close').onclick=()=>modal.close();if(!modal.open)modal.showModal();
 }
 function renderList(){
  const q=$('#chat-search').value.toLowerCase();
  list.replaceChildren();
  const all=[...rooms.values(),...nearby.filter(d=>![...rooms.values()].some(r=>r.ip===d.ip&&!r.closed))];
  for(const r of all){
   if(!(r.name+' '+r.ip).toLowerCase().includes(q))continue;
   const b=document.createElement('button'),last=r.items?.at(-1);
   b.className='chat-peer'+(active===r?' current':'');
   const hint=r.closed?'会话已结束':r.busy?'发送中…':r.ready?(last?.text||(last?.image?'[图片]':last?.name)||'已连接'):r.ip;
   b.innerHTML=`<i class="${r.offline||r.closed?'offline':''}">${svg('pc')}</i><span><b>${safe(r.name||r.ip)}</b><small>${safe(hint)}</small></span>${r.unread?'<em>●</em>':''}`;
   b.onclick=()=>select(r);list.append(b);
  }
  if(!list.children.length)list.textContent=loading?'正在查找…':q?'没有匹配的设备':'未发现设备，可点 ＋ 输入 IP';
  $('#chats').classList.toggle('active',[...rooms.values()].some(r=>r.unread));
 }
 function prepare(r){
  r.items??=[];r.files??=[];return r;
 }
 function select(r){
  prepare(r);
  active=r;onlyFiles=false;panel.classList.add('open');
  showSendStatus(r);
  r.unread=false;input.value=r.draft||'';renderList();render();
 }
 async function show(){
  if(panel.hidden || loading)return;
  try { if(!await appWindow.isVisible()||panel.hidden)return; }
  catch {error('无法读取窗口状态，请重新刷新');return}
  if(active)active.unread=false;
  if(loading)return;
  loading=true;$('#chat-refresh').disabled=true;renderList();
  try{
   const found=await invoke('list_devices');
   nearby=found.map(d=>{
    const old=nearby.find(r=>r.ip===d.ip&&r.name===d.name&&r.id===d.id&&r.offline===d.offline&&!r.sid);
    if(!old)return prepare({...d});
    for(const k of ['index','password','trusted','saved','idle','enroll_v2','temporary_only'])old[k]=d[k];
    return Object.assign(old,d);
   });
   if(info.textContent==='查找失败，请检查网络后刷新')info.textContent='';
   if(!active&&nearby.length)active=nearby[0];
  }catch{if(!panel.hidden)error('查找失败，请检查网络后刷新')}
  finally{loading=false;$('#chat-refresh').disabled=false;renderList();render()}
 }
 function whenConnected(r,run){
  if(!r||r.closed||r.offline||r.busy)return;
  if(r.ready)return run(r);
  if(pending.has(r.ip))return error('正在连接这台设备');
  if(info.textContent.startsWith('连接失败'))info.textContent='';
  r.busy=true;
  pending.set(r.ip,{r,run});
  renderList();if(active===r)render();
  send('connect',null,{ip:r.ip}).catch(e=>failed(r.ip,String(e)));
 }
 function failed(ip,why){
  const p=pending.get(ip);
  if(!p)return;
  pending.delete(ip);p.r.busy=false;
  renderList();if(active===p.r)render();
  error(why||'连接失败，请确认对方也已打开新版 mini-remote');
 }
 function action(parent,label,cb,style=''){
  const b=document.createElement('button');b.textContent=label;b.className=style;b.onclick=cb;parent.append(b);return b;
 }
 function append(r,item){
  r.items.push(item);
  if(r.items.length>500){
   const i=r.items.findIndex(m=>!m.id||m.done);
   if(i>=0){const [old]=r.items.splice(i,1);if(old.picture)URL.revokeObjectURL(old.picture)}
  }
  if(active!==r||panel.hidden)r.unread=true;
  renderList();if(active===r)render();
 }
 function update(){
  const r=active,ready=!!r&&!r.offline&&!r.closed&&!r.busy&&!r.sending;
  for(const b of document.querySelectorAll('#compose button:not(#ask-control),#draft'))b.disabled=!ready;
  $('#ask-control').disabled=!r||!!r.offline||!!r.closed;
  $('#chat-send').disabled=!ready||(!input.value.trim()&&!r.files.length);
  $('#chat-close').hidden=!r?.sid||r.closed;
  $('#chat-files').disabled=!r?.items?.length;
  $('#chat-files').classList.toggle('selected',onlyFiles);
  $('#staged').replaceChildren();
  r?.files?.forEach((f,i)=>action($('#staged'),f.name+' ×',()=>{r.files.splice(i,1);update()}));
 }
 function render(){
  const r=active;
  update();
  $('#chat-title').innerHTML=r?`<b>${safe(r.name||r.ip)}</b><small>${safe(r.ip)} · ${r.closed?'已结束':r.busy?'连接中':r.ready?'已连接':r.offline?'离线':'在线'}</small>`:'选择一台设备';
  feed.replaceChildren();
  if(!r||!r.items.length){
   const card=document.createElement('div');card.className='chat-empty';
   feed.append(card);
   const title=!r?'选择一台设备':r.offline?'设备离线':r.closed?'会话已结束':r.busy?'正在连接…':'发送消息、图片或文件';
   card.innerHTML=svg('pc')+'<b>'+title+'</b>';
   if(!r)action(card,'输入设备 IP',addDevice,'main-action');
   return;
  }
  for(const m of r.items){
   if(onlyFiles&&!m.name)continue;
   const el=document.createElement('div');el.className='chat-message'+(m.out?' sent':'');
   if(m.text){
    const text=document.createElement('span');text.textContent=m.text;el.append(text);
    const copy=action(el,'',()=>copyText(m.text,'内容'));copy.innerHTML=svg('copy');copy.title='复制内容';
   }else if(m.picture){
    const card=document.createElement('div');
    const photo=action(card,'',()=>cmd('preview',r,{id:m.id}),'chat-picture');
    const img=new Image();img.alt=m.name;img.src=m.picture;photo.append(img);photo.disabled=!!r.closed;
    const tools=document.createElement('div');tools.className='chat-image-tools';
    if(!m.out&&!r.closed)action(tools,'保存原图',()=>accept(r,m));
    if(onlyFiles)action(tools,'定位',()=>{onlyFiles=false;render();m.element.scrollIntoView({block:'center'})});
    card.append(tools);el.append(card);
   }else if(m.name){
    const card=document.createElement('div');card.className='file-card';
    const pct=m.size?Math.floor((m.bytes||0)*100/m.size):0;
    card.innerHTML=`<b>${svg('folder')}${safe(m.name)}</b><small>${bytes(m.size)} · ${safe(m.state)}${m.started&&!m.done?' '+pct+'%':''}</small>`;
    if(m.path)card.title=m.path;
    el.append(card);
    if(m.started&&!m.done)card.insertAdjacentHTML('beforeend','<progress max="100" value="'+pct+'"></progress>');
    const controls=document.createElement('div');card.append(controls);
    if(!m.done&&!r.closed){
     if(!m.started&&!m.out&&!m.image)action(controls,'接收',()=>accept(r,m));
     if(m.started)action(controls,m.paused?'继续':'暂停',()=>cmd(m.paused?'resume':'pause',r,{id:m.id}));
     action(controls,m.started||m.out?'取消':'拒绝',()=>cmd('cancel',r,{id:m.id}));
    }
    if(onlyFiles)action(controls,'定位',()=>{onlyFiles=false;render();m.element.scrollIntoView({block:'center'})});
   }else{
    const card=document.createElement('div');card.className='file-card';
    card.innerHTML='<b>'+svg('share')+'仅观看 · 显示器 '+m.screen+'</b><small>'+safe(m.state)+'</small><div></div>';el.append(card);
    if(!r.closed&&!m.done){
     if(!m.out){
      action(card.lastChild,'观看',()=>answer(r,m,true));
      action(card.lastChild,'拒绝',()=>answer(r,m,false));
     }else action(card.lastChild,'取消邀请',()=>{m.done=true;m.state='已取消';render()});
    }
   }
   m.element=el;feed.append(el);
  }
  if(onlyFiles&&!feed.children.length)feed.textContent='暂无会话文件';
  if(r.closed)feed.insertAdjacentHTML('beforeend','<div class="chat-ended">会话已结束</div>');
  feed.scrollTop=feed.scrollHeight;
 }
 function accept(r,m){
  showDialog(m.picture?'保存原图':'接收文件',`<p>来自 ${safe(r.ip)} · ${safe(m.name)} · ${bytes(m.size)}</p>
   <label>保存到现有目录<input id="save-dir" value="${safe(folder)}"></label>
   <small>同名文件不会被覆盖。接收后请核对来源再打开。</small>
   <button id="receive" class="main-action">${m.picture?'保存':'确认接收'}</button>`);
  $('#receive').onclick=()=>{folder=$('#save-dir').value;modal.close();cmd(m.picture?'save_image':'accept',r,{dir:folder,id:m.id})};
 }
 function addDevice(){
  showDialog('添加设备','<input id="chat-ip" placeholder="输入局域网 IPv4 地址"><div class="chat-actions"><button id="manual-control">使用配对码或密码</button><button id="dial" class="main-action">选择设备</button></div>');
  $('#dial').onclick=()=>{const a=$('#chat-ip').value.trim();if(!/^(?:\d{1,3}\.){3}\d{1,3}$/.test(a)||a.split('.').some(x=>+x>255))return $('#chat-ip').focus();
   modal.close();
   let r=[...rooms.values(),...nearby].find(d=>d.ip===a&&!d.closed&&!d.offline);
   if(!r){r={ip:a,name:a,manual:true};nearby.push(r)}
   select(r);input.focus()};
  $('#manual-control').onclick=()=>{modal.close();activate($('#out'));code.focus()};
 }
 async function control(r){
  if(standbyIdle)await stopIdle();
  if(sharing)return error('请先停止本机屏幕会话');
  activate($('#out'));
  selected=nearby.find(d=>d.ip===r.ip&&!d.offline&&!d.idle);
  ip.value=r.ip;code.value=password.value='';remember.checked=false;
  choose(selected?.saved&&selected?.trusted?'trusted':selected?.password?'password':'code');
  info.textContent='请核对目标 IP 和身份，验证后才能控制';
 }
 function stage(r,files){
  if(!r||r.offline||r.closed||r.busy)return error('请先选择在线设备');
  for(const f of files){
   if(r.files.length>=16){error('一次最多选择 16 个文件');break}
   r.files.push(f);
  }
  if(active===r)update();
 }
 function submit(){
  const r=active;if(!r||$('#chat-send').disabled)return;
  if(new TextEncoder().encode(input.value).length>8192)return error('每条消息最多 8 KiB，请分段发送');
  const text=input.value,files=r.files.slice();
  whenConnected(r,async room=>{
   room.sending=true;
   if(room===active)update();
   try{
    if(text.trim())await send('text',room,{text});
    room.draft='';
    if(room===active){input.value='';onlyFiles=false}
    for(const file of files){
     const blob=crypto.randomUUID();blobs.set(blob,{file,r:room});
     try{
      const head=btoa(String.fromCharCode(...new Uint8Array(await file.slice(0,16).arrayBuffer())));
      await send('file',room,{blob,name:file.name,size:file.size,head});
      const index=room.files.indexOf(file);
      if(index>=0)room.files.splice(index,1);
     }catch(e){blobs.delete(blob);throw e}
    }
    room.sendFailed=false;
   }catch{room.sendFailed=true}
   finally{
    room.sending=false;
    if(room===active){showSendStatus(room);update();input.focus()}
   }
  });
 }
 async function offer(){
  const r=active;if(!r||r.closed||r.offline)return;
  if(sharePending||connecting||sharing&&!standbyIdle)return error('请先结束当前屏幕会话');
  const [,displays]=await invoke('audio_settings');
  showDialog('分享我的屏幕',`<p>仅允许 ${safe(r.ip)} 观看所选屏幕，不共享键鼠、剪贴板和声音。</p><select id="shared-display"></select><button class="main-action" id="watch-invite">邀请观看</button>`);
  $('#shared-display').replaceChildren(...displays.map(d=>new Option('显示器 '+d.id+' · '+d.w+' × '+d.h,d.id)));
  $('#watch-invite').onclick=()=>{
   const display=displays[$('#shared-display').selectedIndex];if(!display)return;
   modal.close();whenConnected(r,room=>{room.offer=display;cmd('screen',room,{screen:display.id})});
  };
 }
 function answer(r,m,yes){
  if(yes&&sharing&&!standbyIdle)return error('请先结束本机共享');
  m.done=true;m.state=yes?'等待对方开启画面':'已拒绝';m.accepted=yes;
  cmd('answer',r,{id:m.id,yes});render();
 }
 async function screenEvent(r,m,e){
  if(!m||r.closed)return;
  if(e.t==='answer'&&m.out&&!m.done){
   m.done=true;m.state=e.yes?'对方已接受':'对方已拒绝';
   if(e.yes){
    if(sharePending||connecting||sharing&&!standbyIdle||Date.now()>m.until||hostPaused){
     m.state='邀请已过期或本机忙';return;
    }
    sharePending=r;
    try{
     if(standbyIdle)await stopIdle();
     await localInfo();
     addresses.value=r.local;
     if(!addresses.value||!r.ready||sharing||connecting||hostPaused)throw Error('设备或网卡状态已变化');
     m.state='正在分享';if(r===active)render();
     await beginHost(false,{remote:r.ip,screen:m.display,ready:key=>cmd('ticket',r,{id:e.id,key})});
     m.state='分享已结束';
    }finally{sharePending=null}
   }
  }else if(e.t==='ticket'&&m.accepted&&!m.out&&Date.now()<=m.until){
   m.accepted=false;
   if(standbyIdle)await stopIdle();
   if(sharing||!r.ready)return error('本机正在共享或会话已结束');
   m.state='仅观看';
   const sid=startClient({ip:r.ip,mode:'watch',code:e.key,name:'仅观看 · '+r.ip});
   clients.get(sid)?.task.finally(()=>{m.state='观看已结束';if(r===active)render()});
  }
 }
 async function event(e){
  let r=rooms.get(e.sid);
  if(e.t==='ready'){
   const p=e.out?pending.get(e.ip):null;
   if(e.out&&!p)return cmd('close',e);
   if(p)pending.delete(e.ip);
   const d=nearby.find(item=>item.ip===e.ip&&!item.offline);
   const reuse=!p&&d&&!d.sid&&!d.busy&&!d.draft&&!d.files.length;
   r=prepare(p?.r||(reuse?d:{ip:e.ip,name:d?.name||e.ip}));
   Object.assign(r,{sid:e.sid,local:e.local,ready:true,busy:false});
   rooms.set(e.sid,r);
   const idx=nearby.indexOf(r);
   if(idx>=0)nearby[idx]=prepare({ip:r.ip,name:r.name,id:r.id,password:r.password,trusted:r.trusted,saved:r.saved,index:r.index,enroll_v2:r.enroll_v2,temporary_only:r.temporary_only,idle:r.idle});
   if(!active)active=r;
   renderList();if(r===active)render();
   if(p)await p.run(r);
   return;
  }
  if(e.t==='closed'){
   if(r){
    if(!r.items.length){rooms.delete(e.sid);if(active===r)active=nearby.find(d=>d.ip===r.ip)}
    r.closed=true;r.ready=false;r.files=[];r.draft='';
    for(const [k,b] of blobs)if(b.r===r)blobs.delete(k);
    for(const m of r.items)if(m.id&&!m.done){m.state='已中止';m.done=true}
    if(sharePending===r&&hostSession?.watch)await endShare.onclick();
    renderList();if(active===r||!r.items.length){input.value=active?.draft||'';render()}
   }else if(e.out)failed(e.ip);
   return;
  }
  if(e.t==='error'){if(e.blob)blobs.delete(e.blob);error(e.message);return}
  if(!r)return;
  if(e.t==='preview'){
   if(active!==r||panel.hidden||modal.open)return;
   const bytes=Uint8Array.from(atob(e.data),c=>c.charCodeAt(0));
   const url=URL.createObjectURL(new Blob([bytes],{type:bytes[0]===137?'image/png':'image/jpeg'}));
   showDialog('已接收的图片','<img id="picture" alt="图片预览">');
   $('#picture').src=url;
   modal.addEventListener('close',()=>URL.revokeObjectURL(url),{once:true});return;
  }
  if(e.t==='text')return append(r,e);
  if(e.t==='file')return append(r,{...e,state:e.image?'传输图片…':e.out?'等待接收':'待接收'});
  if(e.t==='screen'){
   for(const old of r.items)if(old.screen&&old.out===e.out&&!old.done){old.done=true;old.state='已替换'}
   const m={...e,state:'等待确认',until:Date.now()+60000,display:e.out&&r.offer?.id===e.screen?r.offer:null};
   if(e.out&&!m.display){m.done=true;m.state='已取消'}
   append(r,m);
   setTimeout(()=>{if(!m.done||m.accepted){m.done=true;m.accepted=false;m.state='邀请已过期';if(active===r)render()}},60000);
   return;
  }
  if(e.t==='read'){
   const b=blobs.get(e.blob);
   if(b?.r!==r)return;
   try{
    const chunk=await b.file.slice(e.offset,e.offset+e.length).arrayBuffer();
    await send('data',r,{id:e.id,data:btoa(String.fromCharCode(...new Uint8Array(chunk)))});
   }catch{cmd('cancel',r,{id:e.id})}
   return;
  }
  const m=r.items.find(m=>m.id===e.id);
  if(!m)return;
  if(e.t==='saved'){info.textContent='已保存原图';return}
  if(e.t==='expired'){if(m.picture)URL.revokeObjectURL(m.picture);m.picture=null;m.state='图片已过期'}
  else if(m.screen){await screenEvent(r,m,e)}
  else if(e.t==='started'){m.started=true;m.state='传输中'}
  else if(e.t==='paused'){m.paused=e.paused;m.state=m.paused?'已暂停':'传输中'}
  else if(e.t==='progress'){m.bytes=e.bytes}
  else if(e.t==='cancel'||e.t==='done'){
   if(e.picture)m.picture=URL.createObjectURL(new Blob([Uint8Array.from(atob(e.picture),c=>c.charCodeAt(0))],{type:'image/png'}));
   m.done=true;m.path=e.path;m.state=e.t==='done'?(m.out?'已发送':'已接收'):e.error?'失败，请检查文件或保存目录':'已取消或拒绝';
   if(m.blob)blobs.delete(m.blob);
  }
  if(r===active)render();
 }
 // Start once per WebView, including tray launches. Changing tabs only refreshes discovery.
 let receiver='starting';
 async function startReceiver(){
  const message='暂时无法接收会话，请检查端口 47322，稍后自动重试';
  try{
   await send('listen',null,{on:true});
   receiver='ready';
   if(info.textContent===message)info.textContent='';
  }catch{
   receiver='retrying';
   if(!info.textContent)error(message);
   setTimeout(startReceiver,15000);
  }
 }
 $('#chat-back').onclick=()=>panel.classList.remove('open');
 $('#chat-add').onclick=addDevice;
 $('#chat-files').onclick=()=>{onlyFiles=!onlyFiles;render()};
 $('#chat-close').onclick=()=>cmd('close',active);
 $('#chat-search').oninput=renderList;
 $('#chat-refresh').onclick=show;
 $('#chat-local').onclick=()=>activate($('#in'));
 $('#chat-send').onclick=submit;
 $('#offer-view').onclick=()=>offer().catch(error);
 $('#ask-control').onclick=()=>control(active).catch(error);
 for(const id of ['add-file','add-image'])$('#'+id).onclick=()=>{
  chooser=active;picker.accept=id==='add-image'?'image/*':'';picker.click()
 };
 picker.onchange=()=>{stage(chooser,picker.files);picker.value=''};
 input.oninput=()=>{if(active){active.draft=input.value;update()}};
 input.onkeydown=e=>{if(e.key==='Enter'&&!e.shiftKey&&!e.isComposing){e.preventDefault();submit()}};
 document.addEventListener('paste',e=>{
  if(!panel.hidden&&active&&!document.querySelector('dialog[open]')&&e.clipboardData.files.length){
   e.preventDefault();stage(active,e.clipboardData.files);
  }
 });
 window.addEventListener('dragover',e=>{if(e.dataTransfer.types.includes('Files'))e.preventDefault()});
 window.addEventListener('drop',e=>{
  e.preventDefault();
  if(!panel.hidden&&e.target.closest('.chat-body'))stage(active,e.dataTransfer.files);
 });
 invoke('receive_folder').then(f=>folder=f||'').catch(()=>{});
 activate($('#chats'));
 void startReceiver();
 return {show,get receiver(){return receiver}};
})();
window.devicesPage.show();
window.addEventListener('focus',()=>window.devicesPage.show());
