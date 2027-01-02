'use strict';

// The share command reserves the slot immediately. Only the last channel
// message means the worker has released it and another session may start.
function runHost(args, receive) {
  return new Promise((resolve, reject) => {
    const status = new window.__TAURI__.core.Channel();
    status.onmessage = line => {
      if (line === 'HOST_ENDED') resolve();
      else if (line.startsWith('HOST_ERROR ')) reject(line.slice('HOST_ERROR '.length));
      else receive(line);
    };
    invoke('share', {...args, status}).catch(reject);
  });
}

async function stopHost({pause = false, idleOnly = false, suspend = false, temporary = false, forSettings = false, editId} = {}) {
  const current = hostSession;
  if (!current || current.stopPending || current.stopping) throw Error('会话已结束或正在停止');
  current.stopPending = true;
  endShare.disabled = true;
  try {
    // Keep processing events until the backend accepts the request. A failed
    // write must not erase an approval or a new peer.
    await invoke('disconnect', {scope:'host',idleOnly, suspend, pause,...(forSettings?{forSettings,editId}:{})});
  } catch (error) {
    if (current === hostSession) {
      current.stopPending = false;
      endShare.disabled = false;
      info.textContent = String(error);
    }
    throw error;
  }
  if (current !== hostSession && hostSession) return;
  if (pause || temporary) hostPaused = true;
  if (hostPaused) window.hostAccess.recovered();
  if (current === hostSession) {
    current.stopping = true;
    current.pending = null;
    share.hidden = approval.hidden = true;
    $('#host-detail').textContent = '';
    hostStatus('正在停止', '正在结束被控会话…');
  } else if (pause || temporary) {
    void localInfo();
  }
  publishState();
}

async function stopIdle() {
  if (!standbyIdle) return;
  if (hostSession?.pending || hostSession?.peers.size) throw Error('请先结束当前会话');
  const task = sessionTask;
  await stopHost({idleOnly:true});
  await task.catch(() => {});
}

$('#copy-ip').onclick = () => copyText(addresses.value, 'IP 地址');

let localRevision=0;
const deviceName = (() => {
  const dialog = $('#device-name'), input = $('#name-input'), error = $('#name-error');
  const suggest = $('#suggest-name'), reset = $('#reset-name');
  const suggestions = [];
  let current, hostname, saving = false;
  function display(local) {
    current = local.name;
    hostname = local.hostname ?? local.name;
    for (const label of [$('#hostname'), $('#settings-device-name')]) {
      label.textContent = label.title = current || '本机';
    }
  }
  const ready = invoke('local_desktop').then(local => {
    if (current === undefined) display(local);
  }).catch(() => {});
  function preview(value) {
    input.value = value;
    input.oninput();
    input.focus();
    input.select();
  }
  input.oninput = () => {
    error.textContent = '';
    reset.disabled = !input.value.trim();
  };
  $('#edit-device-name').onclick = $('#settings-name').onclick = async () => {
    await ready;
    if (current === undefined) {
      try { display(await invoke('local_desktop')); }
      catch { showToast('无法读取设备名称，请重试'); return; }
    }
    if (!approval.hidden || dialog.open || saving) return;
    input.placeholder = hostname || '使用系统主机名';
    reset.title = '恢复为 ' + hostname;
    suggestions.length = 0;
    suggest.querySelector('span').textContent = '随机生成';
    dialog.showModal();
    preview(current === hostname ? '' : current);
  };
  reset.onclick = () => preview('');
  suggest.onclick = async () => {
    const before = input.value;
    const taken = [current, before.trim(), ...suggestions, ...JSON.parse(lastSnapshot || '[]').map(d => d.name),
      ...window.devicesPage.names].filter(Boolean);
    suggest.disabled = true;
    try {
      const name = await invoke('suggest_device_name', {taken});
      if (dialog.open && input.value === before && !saving) {
        suggestions.push(name);
        preview(name);
        suggest.querySelector('span').textContent = '换一个';
      }
    } catch (e) { error.textContent = String(e); }
    finally { suggest.disabled = false; }
  };
  $('#cancel-name').onclick = () => dialog.close();
  dialog.oncancel = event => { if (saving) event.preventDefault(); };
  dialog.querySelector('form').onsubmit = async event => {
    event.preventDefault();
    if (saving || !dialog.open) return;
    const name = input.value.trim();
    saving = true;
    for (const el of dialog.querySelector('form').elements) el.disabled = true;
    try {
      const saved = await invoke('save_device_name', {name:name === hostname ? '' : name});
      ++localRevision;
      display({name:saved, hostname});
      publishState();
      if (dialog.open) {
        dialog.close();
        showToast('设备名称已保存');
      }
    } catch (e) { error.textContent = String(e); }
    finally {
      saving = false;
      for (const el of dialog.querySelector('form').elements) el.disabled = false;
      reset.disabled = !input.value.trim();
    }
  };
  return {display, ready, get current() { return current; }};
})();

function showAddresses(ips) {
  const previous=addresses.value;
  if (Array.from(addresses.options,o=>o.value).join()!==ips.join()) {
    addresses.replaceChildren(...ips.map(ip=>new Option(ip,ip)));
    if(ips.includes(previous))addresses.value=previous;
  }
  addresses.classList.toggle('single',ips.length===1);
  $('#copy-ip').disabled=!addresses.value;
}
async function localInfo() {
  if (sharing && !hostSession?.standby) return;
  const revision=++localRevision;
  try {
    const local = await invoke('local_desktop');
    if (revision!==localRevision) return;
    if(sharing){
      if(hostSession?.standby)showAddresses(window.hostAccess.listeningIps(accessPolicy).filter(ip=>local.addresses.includes(ip)));
      return;
    }
    deviceName.display(local);
    showAddresses(local.addresses);
    share.hidden = !hostPaused;
    share.disabled = false;
    hostMessage.textContent = hostPaused ? '已暂停被控' :
      watching() ? '请先结束当前观看会话' : !addresses.value ? '未找到可用的 IPv4 地址' :
      local.addresses.length > 1 ? '可在上方查看和复制本机地址，监听范围由下方网卡设置决定' : '临时协助需你确认，长期访问按下方设置生效。';
    return true;
  } catch {
    if (sharing || revision!==localRevision) return;
    share.disabled = true;
    $('#copy-ip').disabled = true;
    hostMessage.textContent = '读取失败，请刷新';
    return false;
  }
}

$('#local-refresh').onclick = () => {void localInfo();void window.hostAccess.reload();};
function lockControls(locked) {
  for (const item of document.querySelectorAll('#controller button, #controller input')) {
    item.disabled = locked;
  }
  refresh.disabled = locked || scanning;
}
function updateDisconnectLabels() {
  const mixed = connecting && !!hostSession?.peers.size;
  disconnect.textContent = mixed ? '断开远控' : '断开';
  if (hostSession?.peers.size && !hostSession.stopping && approval.hidden) {
    endShare.textContent = mixed ? '结束被控' : hostSession.peers.size > 1 ? '断开全部' : '断开连接';
  }
}
function hostStatus(label, message) {
  localStatus.textContent = label;
  localStatus.classList.toggle('waiting', ['正在启动','待确认'].includes(label));
  hostMessage.textContent = message;
  if (!connecting) info.textContent = $('#host').hidden ? message : '';
}
endShare.onclick = () => stopHost({pause:standbyIdle, suspend:!standbyIdle}).catch(e => { info.textContent = String(e); });
async function setHostPaused(paused,local={}) {
  await invoke('set_access_paused', {paused,...local});
  hostPaused = paused;
  window.hostAccess.recovered();
  await window.hostAccess.reload();
  publishState();
  await localInfo();
}

let requestId;
async function decide(allow,trust=false) {
  const current = hostSession;
  if (approval.hidden || !current || current.stopPending || current.replying) return;
  const request = requestId;
  current.replying = true;
  try {
    await invoke('approve_share', {request,allow,trust});
    if (current !== hostSession || request !== requestId || approval.hidden || current.stopping) return;
    approval.hidden = true;
    current.pending = null;
    $('#host-detail').textContent = allow ? '正在连接' : '已拒绝';
    hostStatus(allow ? '正在连接' : '已拒绝',allow ? '正在建立连接…' : '已拒绝本次请求');
    publishState();
  } catch (e) {
    if (current === hostSession && request === requestId) info.textContent = String(e);
    throw e;
  } finally { current.replying = false; }
}
function reply(allow,trust=false) {
  // CLI callers receive the error. Buttons leave the live request available.
  return decide(allow,trust).catch(() => {});
}
$('#allow').onclick = () => reply(true);
$('#trust-once').onclick = () => reply(true,true);
$('#deny').onclick = () => reply(false);
share.onclick = () => setHostPaused(false).catch(e => { info.textContent = String(e); });

async function beginHost(standby=false, watch=null, request=null) {
  if (hostPaused || sharing || (!standby && !watch && !request)) return;
  if (!addresses.value || (watch ? connecting : watching())) return;
  sharing = true;
  standbyIdle=false;
  clearTimeout(scheduled);
  lockControls(true);
  addresses.disabled = $('#local-refresh').disabled = share.hidden = true;
  endShare.hidden = endShare.disabled = false;
  endShare.textContent = '取消连接';
  localStatus.classList.remove('offline');
  $('#in').classList.add('active');
  hostStatus('正在启动',standby?'正在启动常驻访问…':watch?'正在准备屏幕分享…':'正在准备本次控制…');
  $('#host-recovery').hidden=true;
  let done = false, summary = '被控会话已结束';
  const peers = new Map();
  hostSession = {peers,ip:addresses.value, standby,watch:!!watch,prefix:crypto.getRandomValues(new Uint32Array(1))[0].toString(16)};
  if(standby&&accessPolicy.listen_ips){
    showAddresses(window.hostAccess.listeningIps(accessPolicy));
    addresses.disabled=false;
  }
  publishState();
  lastHostError = null;
  const title = $('#host-title'), value = $('#host-detail');
  const peerList = $('#peer-list');
  function updateDurations() {
    for (const p of peers.values()) {
      if (p.start === undefined) continue;
      const seconds = Math.floor((performance.now() - p.start) / 1000);
      p.duration.textContent = [Math.floor(seconds / 3600), Math.floor(seconds / 60) % 60, seconds % 60]
        .map(n => String(n).padStart(2,'0')).join(':');
    }
  }
  const clock = setInterval(updateDurations, 1000);
  function addPeer(id, address,auth) {
    const relay = address.startsWith('中继·');
    if (relay) address = address.slice(3);
    const row = document.createElement('div'), name = document.createElement('span');
    const duration = document.createElement('time'), stop = document.createElement('button');
    name.textContent = relay ? '中继 · #'+id+' · '+address : address;
    name.className = 'state';
    duration.textContent = '连接中';
    stop.textContent = '断开';
    stop.setAttribute('aria-label', '断开 ' + address + ' 连接 ' + id);
    stop.onclick = async () => {
      stop.disabled = true;
      try { await invoke('disconnect_peer', {id:Number(id)}); }
      catch (e) { stop.disabled = false; info.textContent = String(e); }
    };
    row.append(name, duration, stop);
    peerList.append(row);
    peers.set(id, {row, duration, address,auth,relay});
  }
  function showPeers() {
    const blocked = controlBlocked();
    lockControls(blocked);
    if (!blocked) void scan();
    updateDisconnectLabels();
    $('#peers').hidden = !peers.size;
    $('#instructions').hidden = !!peers.size;
    if (!peers.size || !approval.hidden) return;
    const pending = [...peers.values()].some(p => !p.connected);
    title.textContent = '共享桌面';
    value.textContent = peers.size + ' 台设备';
    hostStatus(pending ? '正在连接' : watch?'仅观看 · 屏幕 '+watch.screen.id:'正在被控', pending ? '正在协商视频连接…' : watch?'对方只能观看所选屏幕，不能操作键鼠':'对方可操作本机所有显示器');
    if (!pending && !connecting) info.textContent = '关闭主窗口后仍会保持连接';
  }
  function onStatus(line) {
    if (done) return;
    if(line==='ACCESS_ERROR'){hostPaused=true;summary='保存暂停状态失败，请核对访问设置';if(!hostSession.stopPending)void endShare.onclick();return}
    if (line === 'PAUSED') { hostPaused = true; return; }
    if (line === 'GRANTED' || line === 'ACCESS_CHANGED') { void window.hostAccess.reload(); return; }
    if (line === 'GRANT_FAILED') {
      lastHostError = 'grant_failed';
      summary = '无法保存可信设备，已拒绝请求';
      info.textContent = summary;
      return;
    }
    if(hostSession.stopping)return;
    const fields = line.split(' ');
    if(fields[0]==='REQUEST_READY' && request){
      title.textContent='本次控制';
      value.textContent=request.ip;
      endShare.textContent='取消连接';
      hostStatus('等待连接','已允许本次控制，等待对方连接…');
      request.ready(fields[1]);
      return;
    }
    if(fields[0]==='WATCH_READY'){
      if(watch)watch.ready(fields[1]);
      title.textContent='仅观看 · 屏幕 '+watch.screen.id;
      endShare.textContent='停止分享';
      hostStatus('等待观看','等待对方打开画面…');return;
    }
    if(fields[0]==='READY'||(standby&&fields[0]==='REJECTED'&&!peers.size)){
      window.hostAccess.recovered();
      queueMicrotask(()=>window.hostAccess.updateAvailability());
      standbyIdle=true;lockControls(false);approval.hidden=true;
      updateDisconnectLabels();
      hostSession.pending=null;title.textContent='长期访问';value.textContent='等待连接';
      endShare.textContent='暂停访问';
      hostStatus('等待连接','已授权的设备可以直接连接');
      scan();publishState();return;
    }
    if(fields[0]==='APPROVE'||fields[0]==='ADMITTED'){
      if ($('#relay').open) $('#relay').close();
      if ($('#relay-qr').open) $('#relay-qr').close();
      window.hostAccess?.clearSecrets();
      password.value = '';
      remember.checked = false;
      updateEntry();
      if(!$('#host').hidden)$('main').scrollTop=0;
      window.devicesPage?.dismissControl();
      standbyIdle=false;lockControls(true);
    }
    if (fields[0] !== 'STATS') queueMicrotask(()=>{publishState();window.hostAccess?.updateAvailability()});
    if (fields[0] === 'STATS') {
      const peer = peers.get(fields[1]);
      if (peer) peer.stats = {view:+fields[2],fps:+fields[3],kbps:+fields[4],heartbeat_age_ms:+fields[5],codec:fields[6]};
      return;
    }
    if (fields[0] === 'CONNECTED') {
      const peer = peers.get(fields[1]);
      if (peer) {
        peer.connected = true;
        peer.start = performance.now();
        updateDurations();
      }
      showPeers();
      return;
    }
    if (fields[0] === 'LEFT') {
      peers.get(fields[1])?.row.remove();
      peers.delete(fields[1]);
      showPeers();
      return;
    }
    hostSession.pending = null;
    value.textContent = '';
    share.hidden = true;
    if (fields[0] === 'APPROVE') {
      for(const d of document.querySelectorAll('#conversation-box[open],#rename[open],#device-name[open],#diagnostics[open]'))d.close();
      if (audioDialog.open) audioDialog.close();
      if (updateDialog.open && !dismissUpdate.disabled) updateDialog.close();
      $('#toast').hidden = true;
      title.textContent = peers.size ? '请求加入并共同控制本机' : '请求控制本机';
      value.textContent = fields[2];
      activate($('#in'));
      requestId = Number(fields.at(-1));
      hostSession.pending = {id:'r'+hostSession.prefix+'-'+requestId, ip:fields[2]};
      approval.hidden = false;
      window.hostAccess?.updateAvailability();
      hostStatus('待确认','允许后，对方可查看所有显示器、操作键鼠并收听已共享的声音。');
      const binding=fields[1]==='bind_password';
      $('#trust-once').hidden=!binding;
      if(binding){
        title.textContent='可信设备申请 · '+fields.slice(4,-1).join(' ');
        hostMessage.textContent='长期密码已验证 · '+fields[3]+'。允许并信任后，对方可免码控制本机全部屏幕，无需再次确认。';
      }
      info.textContent = '请在 45 秒内核对来源地址并确认';
      $('#deny').focus();
      $('.host-status').scrollIntoView({block:'nearest'});
    } else if (fields[0] === 'ADMITTED') {
      approval.hidden=true;
      addPeer(fields[2], fields[1],fields[3]);
      if(fields[3]==='trusted')void window.hostAccess?.reload();
      showPeers();
    } else if (fields[0] === 'REJECTED') {
      approval.hidden = true;
      if (!peers.size && lastHostError !== 'grant_failed') summary = '本次请求未获允许';
      showPeers();
    }
  };
  try {
    sessionTask = runHost({ip:hostSession.ip,
      access:standby?'standby':null,
      request:request?{remote:request.ip,expected:request.peer}:null,
      watch:watch?{remote:watch.remote,screen:watch.screen,source:watch.source}:null}, onStatus);
    await sessionTask;
  }
  catch (e) {
    if (!hostSession.stopping) {
      summary = String(e);
      lastHostError = 'host_failed';
      if (standby && !peers.size && !hostSession.stopPending) window.hostAccess.failed(String(e));
    }
  }
  finally {
    done = true;
    clearInterval(clock);
    peerList.replaceChildren();
    $('#peers').hidden = true;
    $('#instructions').hidden = false;
    sharing = false;
    standbyIdle=false;
    void window.hostAccess?.reload();
    hostSession = null;
    updateDisconnectLabels();
    publishState();
    localStatus.classList.add('offline');
    $('#in').classList.remove('active');
    hostStatus('', summary);
    if(lastHostError && info.textContent===summary) troubleshoot.dataset.error=summary;
    value.textContent = '';
    title.textContent = '远程访问';
    endShare.hidden = approval.hidden = true;
    addresses.disabled = $('#local-refresh').disabled = false;
    lockControls(false);
    void localInfo();
    scan();
  }
};

// Read the same state the tray and the two tabs use. Never serialize a worker
// request, a saved key, or an unfiltered status line.
function hostSnapshot() {
  const h = hostSession;
  const peers = Array.from(h?.peers || [], ([id, p]) => ({
    id:'s'+h.prefix+'-'+id, ip:p.address, auth:p.auth, ...(p.relay ? {relay:true} : {}),
    state:p.connected ? 'connected' : 'connecting',
    duration_s:p.connected ? Math.floor((performance.now()-p.start)/1000) : 0
  }));
  const requests = h?.pending && !approval.hidden ? [h.pending] : [];
  const incoming = window.devicesPage?.pendingControl;
  if (incoming) requests.push(incoming);
  const state = incoming ? 'pending' : !h ? 'idle' : h.stopping ? 'stopping' : peers.length ? 'hosting' :
    requests.length ? 'pending' : standbyIdle?'standby':'starting';
  return {state, paused:hostPaused, ip:h?.ip || null, sessions:peers.length, max_sessions:16, peers, requests,
    last_error:lastHostError || null};
}
const clipboardEnabled = $('#clipboard-enabled');
const clipboardFiles = $('#clipboard-files');
$('#clipboard-settings').onclick = () => $('#clipboard-dialog').showModal();
const clipboardAuto = $('#clipboard-auto');
async function clipboardSetting(enabled, options) {
  clipboardEnabled.disabled = clipboardFiles.disabled = clipboardAuto.disabled = true;
  try {
    clipboardEnabled.checked = await invoke('clipboard_setting', {enabled});
    const current = await invoke('clipboard_options', {options});
    clipboardFiles.checked = !!current?.files;
    clipboardAuto.checked = !!current?.auto_download;
  } catch (error) {
    // A failed save can still revoke access for the current run.
    clipboardEnabled.checked = await invoke('clipboard_setting').catch(() => false);
    const current = await invoke('clipboard_options').catch(() => null);
    clipboardFiles.checked = !!current?.files;
    clipboardAuto.checked = !!current?.auto_download;
    showToast(String(error));
  } finally {
    clipboardEnabled.disabled = false;
    clipboardFiles.disabled = !clipboardEnabled.checked;
    clipboardAuto.disabled = clipboardFiles.disabled || !clipboardFiles.checked;
    $('#clipboard-summary').textContent = !clipboardEnabled.checked ? '远控文字和文件共享已关闭'
      : !clipboardFiles.checked ? '仅共享文字，远控文件传输已关闭'
      : clipboardAuto.checked ? '共享文字，复制远端文件时自动下载' : '共享文字，远端文件按需读取';
  }
}
clipboardEnabled.onchange = () => clipboardSetting(clipboardEnabled.checked);
clipboardFiles.onchange = clipboardAuto.onchange = () => clipboardSetting(undefined, {
  files:clipboardFiles.checked, auto_download:clipboardAuto.checked
});
void clipboardSetting();
