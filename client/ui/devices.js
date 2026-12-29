'use strict';
window.devicesPage=(()=>{
 const panel=$('#conversations'),modal=$('#conversation-box'),rooms=new Map(),blobs=new Map(),pending=new Map();
 const icons={
  pc:'M4 3h16q2 0 2 2v10q0 2-2 2H4q-2 0-2-2V5q0-2 2-2ZM8 21h8m-4-4v4',
  plus:'M12 4v16M4 12h16',
  back:'M15 6l-6 6 6 6',close:'M6 6l12 12M6 18 18 6',
  refresh:'M20 11a8 8 0 1 0-2 6M20 5v6h-6'
 };
 const svg=k=>icons[k]?`<svg aria-hidden="true" viewBox="0 0 24 24"><path d="${icons[k]}"/></svg>`:window.chatTransfers.svg(k);
 const safe=s=>String(s).replaceAll('&','&amp;').replaceAll('<','&lt;').replaceAll('>','&gt;').replaceAll('"','&quot;');
 const button=(id,k,label,show=false)=>`<button id="${id}" title="${label}" aria-label="${label}">${svg(k)}${show?label:''}</button>`;
 const transfer=window.chatTransfers;
 const tool=(id,icon,label)=>`<button class="transfer-tool" id="${id}" data-hint="${label}" aria-label="${label}">${transfer.svg(icon)}</button>`;
 panel.innerHTML=`<aside><div class="chat-head"><h2>设备会话</h2><button id="open-records" title="历史记录" aria-label="历史记录"><svg viewBox="0 0 24 24"><path d="M3 11a9 9 0 1 1 2 7M3 5v6h6m3-5v6l4 2"/></svg></button>${button('chat-refresh','refresh','刷新')}${button('chat-add','plus','添加设备')}</div>
 <input type="search" id="chat-search" placeholder="搜索设备名或 IP" aria-label="搜索设备"><div id="chat-list"></div>
 <button id="chat-storage" class="transfer-tool" aria-label="打开接收目录" data-hint="打开接收目录">${transfer.svg('folder')}<span>默认接收位置<small>文档/mini-remote/received</small></span></button>
 <button id="chat-local">${svg('pc')}本机访问</button></aside>
 <div class="chat-body"><div class="chat-head">${button('chat-back','back','设备列表')}<div id="chat-title"></div><button id="verify-peer" title="设备身份">身份</button>${button('chat-files','files','会话文件',true)}${tool('chat-inbox','folder','打开接收目录')}${button('chat-close','close','结束会话')}</div>
 <div id="messages" role="log" aria-label="会话记录"></div>
 <div id="compose"><div id="staged"></div>
 <textarea id="draft" maxlength="8192" aria-label="消息" placeholder="输入消息或拖入文件 · Shift + Enter 换行"></textarea>
 <div class="chat-actions">${tool('add-file','clip','添加文件')}${tool('add-image','photo','添加图片')}<i></i>${tool('offer-view','cast','分享屏幕')}${tool('ask-control','pointer','请求控制')}
 ${tool('chat-send','send','发送')}</div></div></div>`;
 const input=$('#draft'),list=$('#chat-list'),feed=$('#messages');
 let profiles=new Map();
 let active,nearby=[],loading=false,folder='',onlyFiles=false,sharePending=null,copying=null;
 const history = deviceHistory();
 let nextScan, lastScan;
 function availability(r){
  return r.offline?'离线':r.checking?'正在确认':r.chat_reachable===false?'会话未响应':'';
 }
 function send(op,room,data={}){
  let events=null;
  if(op==='connect'||op==='listen'||op==='save_copy'||op==='direct_add'){
   events=new window.__TAURI__.core.Channel();
   events.onmessage=e=>{void event(e).catch(error)};
  }
  const request={op,...data};
  if(room?.sid)request.sid=room.sid;
  return invoke(events?'chat':'chat_action',{request,events});
 }
 const error=e=>{info.textContent=String(e)};
 const sendFailed='发送失败，未提交的内容已保留，请重试';
 const upgrade='会话版本不兼容，请将两台设备的 mini-remote 都更新到最新版后重试。';
 function showSendStatus(room){
  if(room.sendFailed)error(sendFailed);
  else if(info.textContent===sendFailed)info.textContent='';
 }
 const cmd=(...args)=>send(...args).catch(error);
 function showDialog(title,html){
  delete modal.dataset.verify;
  modal.oncancel=null;
  modal.innerHTML=`<div class="chat-head"><h2>${title}</h2>${button('modal-close','close','关闭')}</div>${html}`;
  $('#modal-close').onclick=()=>modal.close();if(!modal.open)modal.showModal();
 }
 function renderList(){
  const q=$('#chat-search').value.toLowerCase();
  list.replaceChildren();
  const all=[...rooms.values(),...nearby.filter(d=>![...rooms.values()].some(r=>r.ip===d.ip&&!r.closed))];
  for(const group of deviceGroups(all)){
   const preferred=group.includes(active)?active:group[0];
   const r=preferred.ip.includes(q)?preferred:group.find(item=>item.ip.includes(q))||preferred;
   const d=profiles.get(r.peer||r.expected||r.id);
   const label=(d?.favorite?'★ ':'')+(d?.alias||r.name||r.ip);
   if(!(label+' '+(d?.group||'')+' '+r.name+' '+r.ip).toLowerCase().includes(q))continue;
   const b=document.createElement('button'),last=r.items?.at(-1);
   b.className='chat-peer'+(active===r?' current':'');
   const warning=!r.sid&&availability(r);
   const hint=r.closed?'会话已结束':r.busy?'发送中…':r.ready?(last?.text||(last?.image?'[图片]':last?.name)||'已连接'):warning||(group.length>1?'':r.ip);
   b.innerHTML=`<i class="${warning||r.closed?'offline':''}">${svg('pc')}</i><span><b>${safe(label)}</b><small>${safe(hint)}</small></span>${r.unread?'<em>●</em>':''}`;
   b.onclick=()=>select(r);
   if(group.length===1)list.append(b);
   else {
    const card=document.createElement('div');
    card.className='chat-multi'+(active===r?' current':'');
    card.append(b,addressButtons(group,r,select));
    list.append(card);
   }
  }
  if(!list.children.length)list.textContent=loading?'正在查找…':q?'没有匹配的设备':'未发现设备。点 ＋ 输入 IP 或粘贴邀请。';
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
  if(panel.hidden || document.hidden || loading)return;
  try { if(!await appWindow.isVisible()||panel.hidden)return; }
  catch {error('无法读取窗口状态，请重新刷新');return}
  if(loading)return;
  let redraw=lastScan===undefined||!!active?.unread;
  if(active)active.unread=false;
  clearTimeout(nextScan);
  loading=true;$('#chat-refresh').disabled=true;
  if(redraw&&!nearby.length&&!rooms.size)renderList();
  try{
   try{profiles=new Map((await userStore.call('devices')).map(d=>[d.id,d]))}catch{}
   let rows;
   try{
    rows=await invoke('list_devices');
    if(info.textContent==='查找失败，请检查网络后刷新')info.textContent='';
   }catch{if(!panel.hidden)error('查找失败，请检查网络后刷新')}
   const found=history(rows||[],!rows);
   const snapshot=JSON.stringify([found,...profiles]);
   if(snapshot===lastScan)return;
   lastScan=snapshot;
   redraw=true;
   found.sort((a,b)=>Number(!!profiles.get(b.id)?.favorite)-Number(!!profiles.get(a.id)?.favorite));
   const before=nearby;
   nearby=found.map(d=>{
    d.identity=!!d.identity;
    const old=before.find(r=>r.ip===d.ip&&r.name===d.name&&r.id===d.id&&!r.sid&&!r.manual);
    if(!old)return prepare({...d});
    for(const k of ['identity','password','trusted','trust_status','trust_paused','saved','idle','enroll_v2','utf8_name','checking','chat_reachable','control_reachable','offline'])old[k]=d[k];
    return Object.assign(old,d);
   });
   if(!active&&nearby.length)active=nearby[0];
   // Keep drafts with their original device. Never move one to a new IP,
   // changed name or different binding during a background refresh.
   for(const r of before){
    if(r.sid||nearby.includes(r))continue;
    if((r.manual&&!nearby.some(d=>d.ip===r.ip))||r.busy||r.draft||r.files?.length){
     if(!r.manual&&!r.busy)r.offline=true;
     nearby.push(r);
    }
   }
   if(active&&!active.sid&&!nearby.includes(active)){
    const replacement=nearby.find(d=>d.ip===active.ip&&(active.manual||d.id===active.id));
    if(replacement)active=replacement;
    else {active.offline=true;active.checking=false;nearby.push(active)}
   }
  }catch{if(!panel.hidden)error('查找失败，请检查网络后刷新')}
  finally{
   loading=false;$('#chat-refresh').disabled=false;
   if(redraw){renderList();if(!active?.sid)render()}
   if(!panel.hidden&&!document.hidden)nextScan=setTimeout(show,5000);
  }
 }
 function whenConnected(r,run){
  if(!r||r.closed||r.offline||r.busy)return;
  if(r.ready)return run(r);
  if(pending.has(r.ip))return error('正在连接这台设备');
  if(info.textContent.startsWith('连接失败')||info.textContent===upgrade)info.textContent='';
  r.busy=true;
  pending.set(r.ip,{r,run});
  renderList();if(active===r)render();
  send('connect',null,{ip:r.ip,identity:r.identity,expected:r.expected||''}).catch(e=>failed(r.ip,String(e)));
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
  $('#verify-peer').disabled=!r||r.busy||r.offline||r.closed;
  $('#verify-peer').textContent=r?.verifyToken?'输入验证码':r?.peer?(r.verified?'已验证':'未核验'):r?.ready?'旧版':'身份';
  $('#chat-files').disabled=!r?.items?.length;
  $('#chat-files').classList.toggle('selected',onlyFiles);
  $('#staged').replaceChildren();
  r?.files?.forEach((f,i)=>{
   const chip=document.createElement('span'),name=document.createElement('span');
   name.textContent=f.name;name.title=f.name;
   chip.append(name,transfer.tool('x','移除附件',()=>{r.files.splice(i,1);update()},f.name));
   $('#staged').append(chip);
  });
 }
 function render(){
  const r=active;
  update();
  $('#chat-title').innerHTML=r?`<b>${safe(r.name||r.ip)}</b><small>${safe(r.ip)} · ${r.closed?'已结束':r.busy?'连接中':r.ready?'已连接':availability(r)||(r.manual?'手动添加':'在线')}</small>`:'选择一台设备';
  transfer.clearHint();feed.replaceChildren();
  if(!r||!r.items.length){
   const card=document.createElement('div');card.className='chat-empty';
   feed.append(card);
   const title=!r?'选择一台设备':r.offline?'设备离线':r.closed?'会话已结束':r.busy?'正在连接…':'发送消息、图片或文件';
   card.innerHTML=svg('pc')+'<b>'+title+'</b>';
   if(!r)action(card,'添加设备',addDevice,'main-action');
   else if(r.offline||r.chat_reachable===false)action(card,'检查直连设置',()=>openDirect('chat',r.ip));
   return;
  }
  for(const m of r.items){
   if(onlyFiles&&!m.name)continue;
   const el=document.createElement('div');el.className='chat-message'+(m.out?' sent':'');
   if(m.text){
    const text=document.createElement('span');text.textContent=m.text;el.append(text);
    el.append(transfer.tool('copy','复制内容',()=>copyText(m.text,'内容')));
   }else if(m.name){
    el.append(transfer.card(m,attachmentOptions(r,m)));
   }else{
    const card=document.createElement('div');card.className='file-card';
    card.innerHTML='<b>'+svg('cast')+'仅观看 · 显示器 '+m.screen+'</b><small>'+safe(m.state)+'</small><div></div>';el.append(card);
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
 function reveal(path=null){
  return invoke('reveal_chat_file',{path}).catch(error);
 }
 function attachmentOptions(r,m){
  return {
   closed:r.closed,folder,reveal,
   save:as=>save(r,m,as),
   run:op=>op==='copy_image'?copyImage(r,m):cmd(op,r,{id:m.id}),
   retry:async()=>{
    const file=m.retrySource;if(!file||r.closed)return;
    m.retrySource=null;refreshAttachment(r,m);
    try{await offerFile(r,file)}catch(e){m.retrySource=file;refreshAttachment(r,m);error(e)}
   },
   stop:()=>{
    const cancel=()=>{if(!m.done&&!r.closed)cmd('cancel',r,{id:m.id})};
    if(!m.started)return cancel();
    showDialog('取消传输？',`<p>${safe(m.name)}</p><small>将清除本次传输进度，已保存的文件不受影响。</small><button id="stop-transfer" class="main-action">取消传输</button>`);
    $('#stop-transfer').onclick=()=>{modal.close();cancel()};
   },
   locate:onlyFiles?()=>{onlyFiles=false;render();m.element.scrollIntoView({block:'center'})}:null
  };
 }
 function refreshAttachment(r,m){
  if(r!==active||!m.element?.isConnected)return;
  const row=m.element,focus=row.contains(document.activeElement)?document.activeElement.dataset.icon:null;
  const atEnd=feed.scrollHeight-feed.scrollTop-feed.clientHeight<8;
  row.replaceChildren(transfer.card(m,attachmentOptions(r,m)));
  if(focus)(row.querySelector('[data-icon="'+focus+'"]')||row.querySelector('button:enabled'))?.focus({preventScroll:true});
  if(atEnd){
   feed.scrollTop=feed.scrollHeight;
   const before=feed.scrollTop;
   row.querySelector('img')?.addEventListener('load',()=>{
    if(row.isConnected&&feed.scrollTop>=before-2)feed.scrollTop=feed.scrollHeight;
   },{once:true});
  }
 }
 async function save(r,m,as){
  if(m.saving)return;
  m.saving=true;refreshAttachment(r,m);
  let queued=false;
  try{
   const target=as?await invoke('chat_save_as',{name:m.name}):[await invoke('receive_folder',{create:true})];
   if(!target)return;
   const [dir,name]=target;
   if(!m.path&&(r.closed||m.done&&!m.picture))throw Error('附件已失效，请对方重新发送');
   if(m.saveError===info.textContent)info.textContent='';
   const op=m.picture&&!r.closed?'save_image':m.path?'save_copy':'accept';
   const data={id:m.id,dir};
   if(as)data.name=name;
   if(op==='save_copy')Object.assign(data,{source:m.path,size:m.size});
   await send(op,r,data);
   queued=true;
  }catch(e){m.saveError=String(e);error(e)}
  finally{if(!queued){m.saving=false;refreshAttachment(r,m)}}
 }
 async function copyImage(r,m){
  if(copying)return;
  // Start the clipboard operation during the user's click, then supply the
  // validated, full-size PNG for exactly this room and message.
  let task;
  try{
   const png=new Promise((resolve,reject)=>{task={r,m,resolve,reject}});
   const item=new ClipboardItem({'image/png':png});
   const write=navigator.clipboard.write([item]);
   copying=task;
   task.timeout=setTimeout(()=>task.reject(Error('复制超时')),30000);
   send('copy_image',r,{id:m.id}).catch(task.reject);
   await write;
   showToast('图片已复制');
  }catch{error('无法复制图片，请检查会话或剪贴板权限')}
  finally{clearTimeout(task?.timeout);if(copying===task)copying=null}
 }
 function addDevice(){
  openDirect('chat');
 }
 function openPeer(d){
  let r=[...rooms.values(),...nearby].find(item=>item.ip===d.ip&&!item.closed&&!item.offline&&
    (!d.expected||item.peer===d.expected||item.expected===d.expected));
  if(!r){r=prepare({...d});nearby.push(r)}
  $('#chat-search').value='';
  select(r);input.focus();
 }
 async function control(r){
  if(controlBlocked())return error('请先处理当前请求或结束屏幕分享');
  if(controlsHere(r))return error(mutualControlMessage);
  activate($('#out'));
  if(showControl(findControl({ip:r.ip,id:r.id,expected:r.peer||r.expected})))return;
  selected=nearby.find(d=>d.ip===r.ip&&!d.offline);
  lastSnapshot=undefined;
  controlTarget=r.peer||r.expected||'';
  controlAddress=r.ip;
  ip.value=r.ip;password.value='';remember.checked=false;
  choose(canTryTrusted(selected)?'trusted':'password');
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
 async function offerFile(room,file){
  if(file.path)return send('file',room,{path:file.path});
  const blob=crypto.randomUUID();
  const head=btoa(String.fromCharCode(...new Uint8Array(await file.slice(0,16).arrayBuffer())));
  blobs.set(blob,{file,r:room});
  try{await send('file',room,{blob,name:file.name,size:file.size,head})}
  catch(e){blobs.delete(blob);throw e}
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
     await offerFile(room,file);
     const index=room.files.indexOf(file);
     if(index>=0)room.files.splice(index,1);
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
 function watchSource(r,m){
  return r.peer?{expected:r.peer,binding:r.binding,invite:m.id,display:m.screen}:undefined;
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
     await beginHost(false,{remote:r.ip,screen:m.display,source:watchSource(r,m),ready:key=>cmd('ticket',r,{id:e.id,key})});
     m.state='分享已结束';
    }finally{sharePending=null}
   }
  }else if(e.t==='ticket'&&m.accepted&&!m.out&&Date.now()<=m.until){
   m.accepted=false;
   if(standbyIdle)await stopIdle();
   if(sharing||!r.ready)return error('本机正在共享或会话已结束');
   m.state='仅观看';
   const sid=startClient({ip:r.ip,mode:'watch',source:watchSource(r,m),secret:e.key,name:'仅观看 · '+r.ip});
   clients.get(sid)?.task.finally(()=>{m.state='观看已结束';if(r===active)render()});
  }
 }
 // IP requests have a separate, single-use channel. Never treat them as
 // conversation messages or let a remote controller approve another peer.
 const prompt=$('#control-request');
 let incoming=null;
 function available(request){
  const busy=request ? watching() || findControl({ip:request.ip,expected:request.peer}) : connecting;
  return !busy && !hostPaused && !accessBusy && !sharePending && !checking &&
   !hostSession?.stopPending && !hostSession?.peers.size && !hostSession?.pending &&
   (!sharing || standbyIdle);
 }
 function decline(e){
  if(incoming!==e)return;
  incoming=null;
  clearTimeout(e.timer);
  prompt.close();
  publishState();
  cmd('close',e);
 }
 async function accept(e){
  if(incoming!==e || !prompt.open)return;
  prompt.close();
  publishState();
  try{
   if(!available(e) || performance.now()>=e.until)return;
   if(standbyIdle)await stopIdle();
   else if(sharing){
    const task=sessionTask;
    await stopHost();
    await task.catch(()=>{});
   }
   await localInfo();
   if(incoming!==e || sharing || !available(e) || performance.now()>=e.until)return;
   addresses.value=e.local;
   if(!addresses.value)throw Error('本机网卡已变化，请重新请求');
   activate($('#in'));
   await beginHost(false,null,{...e,ready:key=>{
    if(incoming!==e || performance.now()>=e.until){void stopHost().catch(error);return}
    clearTimeout(e.timer);
    incoming=null;
    send('permit_control',e,{key}).catch(error);
   }});
  }finally{decline(e)}
 }
 async function controlRequest(e){
  if(incoming || !available(e) || document.querySelector('dialog[open]'))return cmd('close',e);
  incoming=e;
  e.until=performance.now()+45000;
  e.timer=setTimeout(()=>decline(e),45000);
  try{await invoke('show_control_request')}catch{return decline(e)}
  if(incoming!==e || !available(e) || document.querySelector('dialog[open]'))return decline(e);
  $('#control-source').textContent=e.ip+' · '+(e.verified?'身份已核验':'身份未核验')+' · '+e.peer.slice(0,16);
  $('#control-deny').onclick=()=>decline(e);
  $('#control-allow').onclick=()=>accept(e).catch(error);
  prompt.oncancel=()=>decline(e);
  prompt.showModal();
  $('#control-deny').focus();
  publishState();
 }
 document.addEventListener('visibilitychange',()=>{
  if(document.hidden && incoming)decline(incoming);
  if(!document.hidden)void show();
 });
 async function event(e){
  if(e.t.startsWith('direct_'))return openDirect.event(e,()=>!incoming&&available());
  if(e.t==='control_request')return controlRequest(e);
  if(e.t==='closed' && incoming && incoming.sid===e.sid){
   clearTimeout(incoming.timer);
   incoming=null;
   prompt.close();
   publishState();
   return;
  }
  let r=rooms.get(e.sid);
  if(e.t==='ready'){
   const p=e.out?pending.get(e.ip):null;
   if(e.out&&!p)return cmd('close',e);
   if(p)pending.delete(e.ip);
   const d=nearby.find(item=>item.ip===e.ip&&!item.offline);
   const reuse=!p&&d&&(!d.expected||d.expected===e.peer)&&!d.sid&&!d.busy&&!d.draft&&!d.files.length;
   r=prepare(p?.r||(reuse?d:{ip:e.ip,name:d?.name||e.ip}));
   Object.assign(r,{sid:e.sid,local:e.local,ready:true,busy:false,peer:e.peer,verified:e.verified,binding:e.binding});
   if(e.peer)r.expected=e.peer;
   rooms.set(e.sid,r);
   const idx=nearby.indexOf(r);
   if(idx>=0)nearby[idx]=prepare({ip:r.ip,name:r.name,id:r.id,identity:r.identity,expected:r.expected,password:r.password,trusted:r.trusted,trust_status:r.trust_status,trust_paused:r.trust_paused,saved:r.saved,enroll_v2:r.enroll_v2,utf8_name:r.utf8_name,idle:r.idle});
   if(!active)active=r;
   renderList();if(r===active)render();
   if(p)await p.run(r);
   return;
  }
  if(e.t==='closed'){
   if(r){
    if(modal.dataset.verify===r.sid)modal.close();
    if(!r.items.length){rooms.delete(e.sid);if(active===r)active=nearby.find(d=>d.ip===r.ip)}
    r.closed=true;r.ready=false;r.files=[];r.draft='';
    for(const [k,b] of blobs)if(b.r===r)blobs.delete(k);
    if(copying?.r===r)copying.reject();
    for(const m of r.items){
     if(m.id&&!m.done){m.state='已中止';m.done=true}
     m.saving=false;m.retrySource=null;
    }
    if(sharePending===r&&hostSession?.watch)await endShare.onclick();
    renderList();if(active===r||!r.items.length){input.value=active?.draft||'';render()}
   }else if(e.out){
    failed(e.ip,e.upgrade?upgrade:e.identity_error?'设备身份无法确认，未发送内容。请核对对方设备 ID 和版本。':'');
    if(e.conflict)showDialog('设备身份已变化','<p>已保留待发送的内容，请在对方设备上核对身份。</p><p>原设备 ID<br>'+safe(e.conflict.expected)+'</p><p>当前设备 ID<br>'+safe(e.conflict.actual)+'</p>');
   }else if(e.upgrade)error(upgrade);
   return;
  }
  if(e.t==='error'){
   if(e.blob)blobs.delete(e.blob);
   const m=e.id&&r?.items.find(m=>m.id===e.id);
   if(m){
    m.saving=false;m.saveError=e.message;
    if(e.retry){m.retry=true;m.state='接收失败'}
    if(copying?.m===m)copying.reject();
    refreshAttachment(r,m);
   }
   error(e.message);return;
  }
  if(!r)return;
  if(e.t==='verified'||e.t.startsWith('verify_')){
   if(e.t==='verify_request'){
    r.verifyToken=e.token;
    if(active!==r)r.unread=true;
    info.textContent='对方请求核验，请点会话顶部的「输入验证码」';
   }else if(e.t==='verify_code'){
    showDialog('核验设备','<p>请让对方在其设备上输入以下验证码。有效期 120 秒，请勿在本次聊天发送。</p><h2>'+safe(e.code)+'</h2><p>'+safe(r.peer)+'</p>');
    modal.dataset.verify=r.sid;
    modal.oncancel=()=>cmd('verify_cancel',r,{token:e.token});
    $('#modal-close').onclick=()=>{modal.oncancel();modal.close()};
    modal.dataset.verificationToken=e.token;
    setTimeout(()=>{if(modal.dataset.verificationToken===e.token&&modal.dataset.verify===r.sid&&modal.querySelector('h2')?.textContent==='核验设备')modal.close()},120000);
   }else if(e.t==='verify_confirm'){
    showDialog('确认设备身份','<p>对方已正确输入验证码。确认核验这台设备？不会授予远控权限。</p><p>'+safe(r.peer)+'</p><button class="main-action" id="confirm-peer">确认核验</button>');
    modal.dataset.verify=r.sid;
    modal.oncancel=()=>cmd('verify_cancel',r,{token:e.token});
    $('#modal-close').onclick=()=>{modal.oncancel();modal.close()};
    $('#confirm-peer').onclick=()=>{modal.close();cmd('verify_approve',r,{token:e.token})};
   }else{
    if(modal.dataset.verify===r.sid)modal.close();
    r.verifyToken=null;
    if(e.t==='verified'){r.verified=true;info.textContent='设备身份已验证'}
    else error(e.message);
   }
   renderList();if(active===r)render();return;
  }
  if(e.t==='copy_image'){
   if(copying?.r===r&&copying.m.id===e.id)copying.resolve(transfer.png(e.data));
   return;
  }
  if(e.t==='preview'){
   if(active!==r||panel.hidden||modal.open)return;
   const m=r.items.find(m=>m.id===e.id);
   if(!m?.picture)return;
   const url=URL.createObjectURL(transfer.png(e.data));
   showDialog(safe(m.name),'<img id="picture" alt="图片预览">');
   $('#picture').src=url;
   const tools=transfer.actions(m,attachmentOptions(r,m),true);
   tools.addEventListener('click',()=>modal.close(),{capture:true});
   modal.append(tools);
   modal.addEventListener('close',()=>URL.revokeObjectURL(url),{once:true});return;
  }
  if(e.t==='text')return append(r,e);
  if(e.t==='file')return append(r,{...e,started:e.image&&!e.out,state:e.image?'传输图片…':e.out?'等待接收':'待接收'});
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
    if(blobs.get(e.blob)!==b)return;
    await invoke('chat_file_bytes',new Uint8Array(chunk),{headers:{
     'x-chat-sid':r.sid,'x-chat-id':e.id,'x-chat-offset':String(e.offset)
    }});
   }catch{cmd('cancel',r,{id:e.id})}
   return;
  }
  const m=r.items.find(m=>m.id===e.id);
  if(!m)return;
  if(m.screen){await screenEvent(r,m,e);if(r===active)render();return}
  if(e.t==='progress'){
   Object.assign(m,{bytes:e.bytes,speed:e.bytes_per_second,eta:e.eta_seconds});
   if(active===r)transfer.updateProgress(m);
   return;
  }
  m.saving=false;
  if(e.t==='saved'){
   m.path=e.path;m.name=e.name||m.name;m.state='已保存';
   showToast('已保存 '+m.name);
  }else if(e.t==='expired'){
   if(m.picture)URL.revokeObjectURL(m.picture);
   m.picture=null;m.state=m.path?'已保存':m.out?'已发送':'图片已过期';
  }else if(e.t==='started'){
   m.started=true;m.retry=false;m.state=m.out?'发送中':'接收中';
  }else if(e.t==='paused'){
   m.bytes=e.bytes??m.bytes;m.speed=m.eta=null;
   m.paused=e.paused;m.state=m.paused?'已暂停':m.out?'发送中':'接收中';
  }else if(e.t==='cancel'||e.t==='done'){
   if(e.picture)m.picture=URL.createObjectURL(transfer.png(e.picture));
   if(e.error&&m.out)m.retrySource=m.source?{path:m.source,name:m.name}:blobs.get(m.blob)?.file;
   m.done=true;m.path=e.path;m.name=e.name||m.name;
   m.state=e.t==='done'?(m.out?'已发送':'已接收'):e.error?(m.out?'发送失败':'接收失败，请对方重发'):'已取消或拒绝';
   if(m.blob)blobs.delete(m.blob);
   if(m.path)showToast('已接收 '+m.name);
  }
  refreshAttachment(r,m);
 }
 // Start once per WebView, including tray launches. Changing tabs only refreshes discovery.
 let receiver='starting', retryReceiver;
 const availableDesktop=()=>['OPEN','UNMANAGED'].includes(desktopState);
 function desktopChanged(next){
  const wasAvailable=availableDesktop();
  desktopState=next.state;
  if(!availableDesktop()){
   clearTimeout(retryReceiver);
   receiver='starting';
   window.hostAccess.leave();
   if(incoming)decline(incoming);
   for(const d of document.querySelectorAll('dialog[open]'))d.close();
   for(const r of rooms.values())if(!r.closed)void event({t:'closed',sid:r.sid});
  }else if(!wasAvailable){
   void startReceiver();void window.hostAccess.reload();
  }
 }

 async function startReceiver(){
  clearTimeout(retryReceiver);
  if(!availableDesktop())return;
  const message='暂时无法接收会话，请检查端口 47322，稍后自动重试';
  try{
   await send('listen',null,{on:true});
   receiver='ready';
   if(info.textContent===message)info.textContent='';
  }catch{
   receiver='retrying';
   if(!info.textContent)error(message);
   retryReceiver=setTimeout(startReceiver,15000);
  }
 }
 $('#chat-back').onclick=()=>panel.classList.remove('open');
 $('#chat-add').onclick=addDevice;
 $('#verify-peer').onclick=()=>whenConnected(active,r=>{
  if(!r.peer)return error('旧版会话未核验，请双方升级后重新连接');
  const token=r.verifyToken;
  const form=token?'<input id="peer-code" maxlength="8" inputmode="numeric" placeholder="对方显示的 8 位验证码">':'';
  showDialog(r.verified?'已验证设备':'设备身份','<p>对端设备 ID</p><p class="peer-key">'+safe(r.peer)+'</p><p>核验仅确认设备身份，不授予控制权限。</p>'+form+
    '<div class="store-actions"><button id="peer-history">该设备历史</button><button class="main-action" id="peer-check">'+(token?'提交核验':'显示验证码')+'</button></div>');
  modal.dataset.verify=r.sid;
  $('#peer-history').onclick=()=>{modal.close();window.openPeerHistory(r.peer)};
  $('#peer-check').onclick=()=>{
   if(token){
    const code=$('#peer-code').value.trim();
    if(!/^[0-9]{8}$/.test(code))return $('#peer-code').focus();
    cmd('verify_input',r,{token,code});r.verifyToken=null;
   }else cmd('verify_show',r);
   modal.close();
  };
 });
 $('#chat-files').onclick=()=>{onlyFiles=!onlyFiles;render()};
 $('#chat-close').onclick=()=>cmd('close',active);
 $('#chat-search').oninput=renderList;
 $('#chat-refresh').onclick=show;
 $('#chat-local').onclick=()=>activate($('#in'));
 $('#chat-send').onclick=submit;
 $('#offer-view').onclick=()=>offer().catch(error);
 $('#ask-control').onclick=()=>control(active).catch(error);
 function stagePaths(room,paths){
  stage(room,paths.map(path=>({path,name:path.split(/[\\/]/).at(-1)})));
 }
 for(const id of ['add-file','add-image'])$('#'+id).onclick=async()=>{
  const room=active;
  try{
   const paths=await invoke('choose_chat_files',{images:id==='add-image'});
   if(paths.length)stagePaths(room,paths);
  }catch(e){error(e)}
 };
 input.oninput=()=>{if(active){active.draft=input.value;update()}};
 input.onkeydown=e=>{if(e.key==='Enter'&&!e.shiftKey&&!e.isComposing){e.preventDefault();submit()}};
 document.addEventListener('paste',async e=>{
  if(panel.hidden||!active||document.querySelector('dialog[open]')||!e.clipboardData)return;
  const room=active,files=Array.from(e.clipboardData.files);
  if(!files.length&&e.clipboardData.types.includes('text/plain'))return;
  if(files.length)e.preventDefault();
  // Only an actual user paste may read file paths from the system clipboard.
  const paths=e.isTrusted?await invoke('chat_paste_files').catch(()=>[]):[];
  if(paths?.length)stagePaths(room,paths);
  else if(files.length)stage(room,files);
 });
 appWindow.onDragDropEvent?.(({payload})=>{
  if(payload.type!=='drop'||panel.hidden||!active||document.querySelector('dialog[open]'))return;
  const {x,y}=payload.position;
  if(document.elementFromPoint(x/devicePixelRatio,y/devicePixelRatio)?.closest('.chat-body'))
   stagePaths(active,payload.paths);
 }).catch(()=>error('无法启用拖放，请使用“添加文件”'));
 window.addEventListener('dragover',e=>{if(e.dataTransfer.types.includes('Files'))e.preventDefault()});
 window.addEventListener('drop',e=>{
  e.preventDefault();
  if(!panel.hidden&&!document.querySelector('dialog[open]')&&e.target.closest('.chat-body'))stage(active,e.dataTransfer.files);
 });
 const inbox=[$('#chat-storage'),$('#chat-inbox')];
 for(const b of inbox)b.onclick=()=>reveal();
 function refreshFolder(){invoke('receive_folder',{create:false}).then(dir=>{
  folder=dir||'';
  $('#chat-storage small').textContent=folder||'文档/mini-remote/received';
  for(const b of inbox)transfer.describe(b,'打开接收目录',folder);
 }).catch(()=>{});
 }
 refreshFolder();
 window.addEventListener('folder-changed',refreshFolder);
 window.addEventListener('devices-changed',show);
 window.addEventListener('peer-unverified',e=>{
  for(const r of rooms.values())if(r.peer===e.detail)r.verified=false;
  render();
 });
 if(linuxDesktop){
  window.__TAURI__.event.listen('desktop-state',e=>desktopChanged(e.payload))
   .then(()=>invoke('desktop_state')).then(desktopChanged).catch(error);
 }else void startReceiver();
 return {show,openPeer,sendDirect:(sid,value)=>send('direct_add',{sid},{value}),
  get receiver(){return receiver},get names(){return nearby.map(d=>d.name)},
  get pendingControl(){return prompt.open && incoming ? {id:'r-'+incoming.sid,ip:incoming.ip} : null},
  dismissControl(){if(incoming)decline(incoming)}};
})();
restoreTab();
window.addEventListener('preferences-ready',()=>{
 collapsed=localStorage.getItem('collapseOffline')==='true';
 if(!info.textContent&&localStorage.getItem('mainTab')&&!document.querySelector('dialog[open]'))restoreTab();
});
window.addEventListener('focus',()=>window.devicesPage.show());
