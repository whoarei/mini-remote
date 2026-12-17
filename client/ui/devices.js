'use strict';
window.devicesPage=(()=>{
 const panel=$('#conversations'),modal=$('#conversation-box'),rooms=new Map(),blobs=new Map();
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
 panel.innerHTML=`<aside><div class="chat-head"><h2>设备会话</h2>${button('chat-refresh','refresh','刷新')}${button('chat-add','plus','输入 IP 或配对码')}</div>
 <input type="search" id="chat-search" placeholder="搜索设备名或 IP" aria-label="搜索设备"><div id="chat-list"></div>
 <label class="chat-option"><input type="checkbox" id="chat-listen">允许接收会话</label>
 <button id="chat-local">${svg('pc')}本机访问与配对码</button></aside>
 <div class="chat-body"><div class="chat-head">${button('chat-back','back','设备列表')}<div id="chat-title"></div>${button('chat-files','folder','会话文件',true)}${button('chat-close','close','结束会话')}</div>
 <div id="messages" role="log" aria-label="会话记录"></div>
 <div id="compose"><div id="staged"></div>
 <textarea id="draft" maxlength="8192" aria-label="消息" placeholder="输入消息或拖入文件 · Shift + Enter 换行"></textarea>
 <div class="chat-actions">${button('add-file','clip','添加文件')}${button('add-image','photo','添加图片')}<i></i>${button('offer-view','share','分享屏幕',true)}${button('ask-control','control','请求控制',true)}
 <button id="chat-send" class="main-action">${svg('send')}发送</button></div></div>
 <input type="file" multiple hidden id="chat-picker"></div>`;
 const input=$('#draft'),list=$('#chat-list'),feed=$('#messages'),listen=$('#chat-listen'),picker=$('#chat-picker');
 let active,nearby=[],loading=false,folder='',onlyFiles=false,sharePending=null,chooser=null;
 function send(op,room,data={}){
  let events=null;
  if(op==='connect'||op==='listen'){
   events=new window.__TAURI__.core.Channel();
   events.onmessage=e=>{void event(e).catch(error)};
  }
  return invoke(events?'chat':'chat_action',{request:{op,sid:room?.sid,...data},events});
 }
 const error=e=>{info.textContent=String(e)};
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
   const hint=r.closed?'会话已结束':r.verify?'核对连接码':r.ready?(last?.text||last?.name||'已连接'):r.ip;
   b.innerHTML=`<i class="${r.offline||r.closed?'offline':''}">${svg('pc')}</i><span><b>${safe(r.name||r.ip)}${r.saved?' ✓':''}</b><small>${safe(hint)}</small></span>${r.unread?'<em>●</em>':''}`;
   b.onclick=()=>select(r);list.append(b);
  }
  if(!list.children.length)list.textContent=loading?'正在查找…':'未发现设备，可点 ＋ 输入 IP';
  $('#chats').classList.toggle('active',[...rooms.values()].some(r=>r.unread));
 }
 function select(r){
  active=r;onlyFiles=false;panel.classList.add('open');
  r.unread=false;input.value=r.draft||'';renderList();render();
 }
 async function show(){
  if(panel.hidden || !await appWindow.isVisible())return;
  if(active)active.unread=false;
  if(loading)return;
  loading=true;renderList();
  try{
   const found=await invoke('list_devices');
   nearby=found;
   if(!active&&nearby.length)active=nearby[0];
  }catch(e){error(e)}finally{loading=false;renderList();render()}
 }
 function connectRoom(ip){
  if(!ip)return;
  info.textContent='等待 '+ip+' 核对会话…';
  cmd('connect',null,{ip});
 }
 function action(parent,label,cb,style=''){
  const b=document.createElement('button');b.textContent=label;b.className=style;b.onclick=cb;parent.append(b);return b;
 }
 function append(r,item){
  r.items.push(item);
  if(r.items.length>500){
   const i=r.items.findIndex(m=>!m.id||m.done);
   if(i>=0)r.items.splice(i,1);
  }
  if(active!==r||panel.hidden)r.unread=true;
  renderList();if(active===r)render();
 }
 function update(){
  const r=active,ready=!!r?.ready;
  for(const b of document.querySelectorAll('#compose button:not(#ask-control),#draft'))b.disabled=!ready;
  $('#ask-control').disabled=!r||!!r.offline||!!r.closed;
  $('#chat-send').disabled=!ready||(!input.value.trim()&&!r.files.length);
  $('#chat-close').hidden=!r?.sid||r.closed;
  $('#chat-files').disabled=!r?.items;
  $('#chat-files').classList.toggle('selected',onlyFiles);
  $('#staged').replaceChildren();
  r?.files?.forEach((f,i)=>action($('#staged'),f.name+' ×',()=>{r.files.splice(i,1);update()}));
 }
 function render(){
  const r=active;
  update();
  $('#chat-title').innerHTML=r?`<b>${safe(r.name||r.ip)}</b><small>${safe(r.ip)} · ${r.closed?'已结束':r.ready?'已核对':r.offline?'离线':'未连接'}</small>`:'选择一台设备';
  feed.replaceChildren();
  if(!r||(!r.sid)||r.verify){
   const card=document.createElement('div');card.className='chat-empty';
   feed.append(card);
   if(r?.verify){
    card.innerHTML=`核对双方屏幕上的连接码<strong>${safe(r.verify)}</strong>请通过当面或可信渠道核对。仅在两端相同且来源可信时确认。<div></div>`;
    action(card.lastChild,'拒绝',()=>cmd('close',r));
    action(card.lastChild,'相同，允许会话',()=>{r.verify=null;cmd('approve',r);render()},'main-action');
   }else{
    card.innerHTML=svg('pc')+'<b>'+(r?.offline?'设备离线':'与局域网设备分享内容')+'</b>对方打开「允许接收会话」后即可连接。<br>聊天和传文件无需开启远控。';
    if(r&&!r.offline)action(card,'发起会话',()=>connectRoom(r.ip),'main-action');
    else if(!r)action(card,'输入设备 IP',addDevice,'main-action');
   }
   return;
  }
  if(!r.ready&&!r.closed){feed.textContent='等待对方确认，60 秒内有效';return}
  if(r.ready&&!r.items.length)feed.innerHTML='<div class="chat-empty">会话已核对，可以发送消息和文件</div>';
  for(const m of r.items){
   if(onlyFiles&&!m.name)continue;
   const el=document.createElement('div');el.className='chat-message'+(m.out?' sent':'');
   if(m.text){
    const text=document.createElement('span');text.textContent=m.text;el.append(text);
    const copy=action(el,'',()=>copyText(m.text,'内容'));copy.innerHTML=svg('copy');copy.title='复制内容';
   }else if(m.name){
    const card=document.createElement('div');card.className='file-card';
    const pct=m.size?Math.floor((m.bytes||0)*100/m.size):0;
    card.innerHTML=`<b>${svg('folder')}${safe(m.name)}</b><small>${bytes(m.size)} · ${safe(m.state)}${m.started&&!m.done?' '+pct+'%':''}</small>`;
    if(m.path)card.title=m.path;
    el.append(card);
    if(m.started&&!m.done)card.insertAdjacentHTML('beforeend','<progress max="100" value="'+pct+'"></progress>');
    const controls=document.createElement('div');card.append(controls);
    if(m.path&&!r.closed&&m.size<=4194304&&/\.(png|jpe?g)$/i.test(m.name))
      action(controls,'预览图片',()=>cmd('preview',r,{id:m.id}));
    if(!m.done&&!r.closed){
     if(!m.started&&!m.out)action(controls,'接收',()=>accept(r,m));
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
  showDialog('接收文件',`<p>来自 ${safe(r.ip)} · ${safe(m.name)} · ${bytes(m.size)}</p>
   <label>保存到现有目录<input id="save-dir" value="${safe(folder)}"></label>
   <small>同名文件不会被覆盖。接收后请核对来源再打开。</small>
   <button id="receive" class="main-action">确认接收</button>`);
  $('#receive').onclick=()=>{folder=$('#save-dir').value;modal.close();cmd('accept',r,{dir:folder,id:m.id})};
 }
 function addDevice(){
  showDialog('添加设备','<input id="chat-ip" placeholder="输入局域网 IPv4 地址"><div class="chat-actions"><button id="manual-control">使用配对码或密码</button><button id="dial" class="main-action">发起会话</button></div>');
  $('#dial').onclick=()=>{const a=$('#chat-ip').value.trim();modal.close();connectRoom(a)};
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
  if(!r?.ready)return error('请先核对并建立会话');
  for(const f of files){
   if(r.files.length>=16){error('一次最多选择 16 个文件');break}
   r.files.push(f);
  }
  if(active===r)update();
 }
 async function submit(){
  const r=active;if(!r?.ready||$('#chat-send').disabled)return;
  if(new TextEncoder().encode(input.value).length>8192)return error('每条消息最多 8 KiB，请分段发送');
  const text=input.value,files=r.files.splice(0);
  r.draft=input.value='';onlyFiles=false;update();
  if(text.trim())await cmd('text',r,{text});
  for(const file of files){
   const blob=crypto.randomUUID();blobs.set(blob,{file,r});
   try{await send('file',r,{blob,name:file.name,size:file.size})}catch(e){blobs.delete(blob);error(e)}
  }
 }
 async function offer(){
  const r=active;if(!r?.ready)return;
  if(sharePending||connecting||sharing&&!standbyIdle)return error('请先结束当前屏幕会话');
  const [,displays]=await invoke('audio_settings');
  showDialog('分享我的屏幕',`<p>仅允许 ${safe(r.ip)} 观看所选屏幕，不共享键鼠、剪贴板和声音。</p><select id="shared-display"></select><button class="main-action" id="watch-invite">邀请观看</button>`);
  $('#shared-display').replaceChildren(...displays.map(d=>new Option('显示器 '+d.id+' · '+d.w+' × '+d.h,d.id)));
  $('#watch-invite').onclick=()=>{
   const display=displays[$('#shared-display').selectedIndex];if(!display)return;
   r.offer=display;modal.close();cmd('screen',r,{screen:display.id});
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
  if(e.t==='verify'){
   const device=nearby.find(d=>d.ip===e.ip);
   r={sid:e.sid,ip:e.ip,local:e.local,name:device?.name||e.ip,verify:e.code,items:[],files:[],unread:true};
   rooms.set(e.sid,r);
   if(e.out||(!active?.ready&&!panel.hidden&&!active?.verify))select(r);
   else {renderList();info.textContent=e.ip+' 请求会话，请在设备页核对'}
   return;
  }
  if(e.t==='closed'){
   if(r){
    r.closed=true;r.ready=false;r.verify=null;r.files=[];r.draft='';
    for(const [k,b] of blobs)if(b.r===r)blobs.delete(k);
    for(const m of r.items)if(m.id&&!m.done){m.state='已中止';m.done=true}
    if(sharePending===r&&hostSession?.watch)await endShare.onclick();
    renderList();if(active===r){input.value='';render()}
   }else if(e.out)error('连接失败，请确认对方已开启接收会话');
   return;
  }
  if(e.t==='error'){if(e.blob)blobs.delete(e.blob);error(e.message);return}
  if(!r)return;
  if(e.t==='preview'&&active===r&&!panel.hidden&&!modal.open){
   const bytes=Uint8Array.from(atob(e.data),c=>c.charCodeAt(0));
   const url=URL.createObjectURL(new Blob([bytes],{type:bytes[0]===137?'image/png':'image/jpeg'}));
   showDialog('已接收的图片','<img id="picture" alt="图片预览">');
   $('#picture').src=url;
   modal.addEventListener('close',()=>URL.revokeObjectURL(url),{once:true});return;
  }
  if(e.t==='ready'){r.verify=null;r.ready=true;info.textContent='';renderList();if(active===r)render();return}
  if(e.t==='text')return append(r,e);
  if(e.t==='file')return append(r,{...e,state:e.out?'等待接收':'待接收'});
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
  if(m.screen){await screenEvent(r,m,e)}
  else if(e.t==='started'){m.started=true;m.state='传输中'}
  else if(e.t==='paused'){m.paused=e.paused;m.state=m.paused?'已暂停':'传输中'}
  else if(e.t==='progress'){m.bytes=e.bytes}
  else if(e.t==='cancel'||e.t==='done'){
   m.done=true;m.path=e.path;m.state=e.t==='done'?(m.out?'已发送':'已接收'):e.error?'失败，请检查文件或保存目录':'已取消或拒绝';
   if(m.blob)blobs.delete(m.blob);
  }
  if(r===active)render();
 }
 listen.onchange=async()=>{
  try{await send('listen',null,{on:listen.checked})}
  catch{listen.checked=false;error('无法开启接收，请检查端口 47322')}
 };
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
  if(!panel.hidden&&active?.ready&&!document.querySelector('dialog[open]')&&e.clipboardData.files.length){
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
 return {show};
})();
window.devicesPage.show();
window.addEventListener('focus',()=>window.devicesPage.show());
