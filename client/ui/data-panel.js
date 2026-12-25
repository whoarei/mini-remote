'use strict';
(()=>{
 const panel=$('#storage-panel'), status=$('#store-result'), devices=$('#store-device');
 const call=userStore.call;
 let state;
 function page(id){
  for(const b of panel.querySelectorAll('[data-page]')){
   const selected=b.dataset.page===id;
   b.classList.toggle('selected',selected);
   $('#store-'+b.dataset.page).hidden=!selected;
  }
  status.textContent='';
  if(id==='history')loadHistory().catch(err=>status.textContent=String(err));
 }
 function device(){
  const d=state.devices[devices.selectedIndex];
  $('#identity-local').value=state.identity?.id||'身份不可用，请检查用户配置';
  const source=state.identity?.verified?.[d?.id];
  $('#unverify').hidden=!source;
  $('#rotate-owner').hidden=!state.identity;
  $('#rotate-owner').textContent=state.identity?.rotate?'取消下次启动时重建':'重建设备身份…';
  $('#identity-peer').textContent=d?d.id.startsWith('mr1-')?(source==='binding'?'原绑定已验证':source?'验证码已核验':'未核验')+' · '+d.id:'原有远控绑定编号 · '+d.id:'';
  $('#store-alias').value=d?.alias||'';
  $('#store-group').value=d?.group||'';
  $('#store-star').checked=!!d?.favorite;
  $('#store-edit').disabled=!d;
 }
 async function load(){
  state=await call('status');
  const names={database:'数据库',media:'会话图片',logs:'日志',cache:'可清缓存',backups:'备份'};
  $('#usage').replaceChildren();
  for(const [key,name] of Object.entries(names)){
   const div=document.createElement('div'), amount=document.createElement('b');
   div.textContent=name;amount.textContent=state[key]<1048576?Math.ceil(state[key]/1024)+' KB':(state[key]/1048576).toFixed(1)+' MB';
   div.append(amount);$('#usage').append(div);
  }
  $('#store-folder').value=state.folder||'';
  const snapshots=state.snapshots||[];
  $('#store-snapshots').replaceChildren(...snapshots.map(s=>new Option(new Date(Number(s.split('-')[1])).toLocaleString(),s)));
  $('#load-snapshot').disabled=!snapshots.length;
  const old=devices.value;
  devices.replaceChildren(...state.devices.map(d=>new Option((d.favorite?'★ ':'')+(d.group?d.group+' / ':'')+(d.alias||'未备注')+' · '+d.id.slice(0,16),d.id)));
  if(state.devices.some(d=>d.id===old))devices.value=old;
  if(!state.devices.length)devices.add(new Option('尚无已记录的设备',''));
  device();
  if(state.issues)status.textContent=state.issues+' 项旧配置异常或冲突，已保留原始快照。';
  panel.dispatchEvent(new CustomEvent('store-loaded',{detail:state}));
 }
 for(const b of panel.querySelectorAll('[data-page]'))b.onclick=()=>page(b.dataset.page);
 function bind(id,run){
  $('#'+id).onclick=async e=>{
   const b=e.currentTarget;
   b.disabled=true;status.textContent='';
   try{const msg=await run();if(msg)status.textContent=msg}
   catch(err){status.textContent=String(err)}
   finally{b.disabled=false}
  };
 }
 bind('open-storage',async()=>{page('summary');panel.showModal();await load()});
 $('#close-store').onclick=()=>panel.close();
 panel.onclose=()=>{$('#store-pass').value='';$('#records').replaceChildren();$('#history-search').value='';generation++};
 devices.onchange=device;
 bind('open-root',()=>invoke('open_data_directory'));
 async function showCode(ip){
  const data=ip?await call('connect_qr',{ip}):await call('identity_qr');
  const popup=document.createElement('dialog'),img=document.createElement('img'),close=document.createElement('button');
  popup.className='box';img.alt=ip?'手机连接码':'本机身份公钥二维码';
  const url=URL.createObjectURL(window.chatTransfers.png(data));
  img.src=url;img.style.cssText='display:block;max-width:100%;margin:auto';
  close.textContent='关闭';close.onclick=()=>popup.close();
  popup.onclose=()=>{URL.revokeObjectURL(url);popup.remove()};
  popup.append(img,ip?'用手机连接页扫码。包含本机地址 '+ip+' 和设备 ID，连接仍需授权。':'仅包含本机身份公钥，不授予访问权限。',close);
  document.body.append(popup);popup.showModal();
 }
 bind('identity-qr',()=>showCode(''));
 bind('connect-qr',()=>{
  const ip=$('#addresses').value;
  if(!ip)throw Error('请在本机页选择一个可用地址');
  return showCode(ip);
 });
 bind('rotate-owner',async()=>{
  const rotate=!state.identity.rotate;
  if(rotate&&(!confirm('下次启动将更换本机身份，原有已验证关系将失效。历史保留，关联的远控需重新核验或绑定。')||!confirm('旧身份私钥将被替换。确认重建设备身份？')))return;
  await call('identity_rotate',{owner:state.identity.id,rotate});await load();
  return rotate?'将在下次启动时重建，可在退出前取消':'已取消重建';
 });
 bind('unverify',async()=>{
  const peer=devices.value;
  if(!confirm('取消此设备的身份核验？已关联的可信远控将要求重新核验。当前连接不会断开，访问授权需另行撤销。'))return;
  await call('unverify',{peer});await load();window.dispatchEvent(new CustomEvent('peer-unverified',{detail:peer}));return '已取消核验';
 });
 bind('store-edit',async()=>{
  const d={id:devices.value,alias:$('#store-alias').value.trim(),group:$('#store-group').value.trim(),favorite:$('#store-star').checked};
  await call('organize',{device:d});
  if(!d.id.startsWith('mr1-'))userStore.save('alias:'+d.id,d.alias||null);
  await load();window.dispatchEvent(new Event('devices-changed'));
  return '已保存设备资料';
 });
 for(const kind of ['cache','logs'])bind('clean-'+kind,async()=>{
  if(!confirm(kind==='logs'?'清空运行日志？':'清理可重新生成的图标和缩略图？'))return;
  await call('clean',{kind});await load();return '已清理';
 });
 for(const id of ['save-folder','default-folder'])bind(id,async()=>{
  const path=id==='save-folder'?$('#store-folder').value.trim()||null:null;
  await call('folder',{path});await load();window.dispatchEvent(new Event('folder-changed'));return '已更新接收目录';
 });
 bind('load-snapshot',async()=>{
  if(!confirm('将恢复这份快照中的普通设置和设备资料。不会恢复已撤销的授权和已清除的历史。继续？'))return;
  await call('restore_snapshot',{name:$('#store-snapshots').value});await load();
  return '恢复完成，请退出托盘后重新启动';
 });
 bind('purge-history',async()=>{
  if(!confirm('永久清除当前用户的会话历史、加密图片、本机数据库快照、运行日志和图标缓存？接收文件、设置、导出的备份及授权将保留。'))return;
  await call('purge_history');await load();return '清理完成';
 });
 bind('snapshot',async()=>{const r=await call('backup');await load();return '已备份到 '+r.path});
 for(const op of ['export','import'])bind(op+'-store',async()=>{
  const password=$('#store-pass').value,path=$('#store-path').value.trim();
  if(!path.endsWith('.mrbak')||[...password].length<8)return '请输入 .mrbak 文件路径和至少八个字符的密码';
  if(op==='import'&&!confirm('将先备份当前数据，再合并备份中的设置和设备资料。只有勾选包含历史时才恢复聊天和图片。继续恢复？'))return;
  status.textContent='正在处理，请稍候…';
  await call(op==='export'?op:'restore',{password,path,full:$('#store-full').checked});
  $('#store-pass').value='';await load();
  return op==='export'?'加密导出成功':'恢复完成，请退出托盘并重新启动';
 });
 let offset=0,generation=0,retention=0;
 window.openPeerHistory=async id=>{
  $('#history-search').value=id;
  $('#history-kind').value='chat';
  $('#open-records').click();
 };
 const kinds=['chat','transfer','connection'];
 async function loadHistory(){
  const policy=await call('history_policy');
  for(const k of kinds)$('#save-'+k).checked=policy[k];
  retention=policy.days;
  $('#keep-days').value=String(retention);
  await records(0);
 }
 bind('open-records',async()=>{panel.showModal();page('history');await load()});
 async function records(start){
  const token=++generation,container=$('#records');
  const search=$('#history-search').value.trim();
  const filter=/^mr1-[0-9a-f]{64}$/.test(search)?{peer:search}:{search};
  const rows=await call('history_list',{kind:$('#history-kind').value,offset:start,...filter});
  if(token!==generation||!panel.open)return;
  offset=start;
  container.replaceChildren();
  for(const {data:d,id,kind,stamp,media} of rows){
   const item=document.createElement('article'),meta=document.createElement('small'),body=document.createElement('div');
   const session=d.peer?' · '+d.peer.slice(0,16)+(d.imported?' · 导入记录':d.verified?' · 当时已验证':' · 当时未核验'):d.session?' · 会话 '+d.session.slice(0,8):'';
   meta.textContent=new Date(stamp).toLocaleString()+' · '+(d.out?'发出':'收到')+' · '+d.ip+session;
   body.textContent=kind==='connection'?(d.out?'远控对方':'接受控制')+' · '+Math.round((d.end-d.start)/1000)+' 秒':
    d.text||((media?'图片':d.t==='done'?'传输完成':'未完成')+' · '+d.name+(d.path?' · '+d.path:''));
   item.append(meta,body);
   if(media){
    const image=document.createElement('button');
    image.textContent='查看图片';
    image.onclick=async()=>{
     try{
      const data=await call('history_image',{id});
      const img=document.createElement('img');img.alt=d.name;const url=URL.createObjectURL(window.chatTransfers.png(data));
      img.onload=img.onerror=()=>URL.revokeObjectURL(url);img.src=url;
      image.replaceWith(img);
     }catch{status.textContent='图片不存在或无法解密'}
    };
    const save=document.createElement('button');
    save.textContent='保存原图';
    save.onclick=async()=>{
      try{
        const dir=await invoke('receive_folder',{create:true});
        const reply=await call('history_save',{id,dir});
        status.textContent='已保存 '+reply.path;
      }catch(err){status.textContent=String(err)}
    };
    item.append(image,save);
   }
   container.append(item);
  }
  if(!rows.length)container.textContent='没有匹配的历史记录';
  container.scrollTop=0;
  $('#previous-records').disabled=!offset;
  $('#next-records').disabled=rows.length<50;
 }
 bind('history-save',async()=>{
  const days=Number($('#keep-days').value);
  if(days&&(!retention||days<retention)&&!confirm('将立即删除超过 '+days+' 天的历史记录及对应的会话图片，继续？'))return;
  const policy={days};
  for(const k of kinds)policy[k]=$('#save-'+k).checked;
  await call('history_set',{policy});await loadHistory();return '已保存。关闭记录不会删除之前的内容。';
 });
 bind('search-records',()=>records(0));
 $('#history-kind').onchange=()=>$('#search-records').click();
 $('#history-search').onkeydown=e=>{if(e.key==='Enter')$('#search-records').click()};
 $('#previous-records').onclick=()=>records(Math.max(0,offset-50)).catch(e=>status.textContent=String(e));
 $('#next-records').onclick=()=>records(offset+50).catch(e=>status.textContent=String(e));
 bind('clear-records',async()=>{
  const list=$('#history-kind');
  if(!confirm('清除「'+list.selectedOptions[0].text+'」的所有历史，包括未匹配搜索的内容？已接收的文件和备份会保留。'))return;
  await call('history_clear',{kind:list.value});await records(0);return '已清除所选历史记录';
 });
})();
