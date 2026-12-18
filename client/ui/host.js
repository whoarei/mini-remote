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

async function stopHost({pause = false, idleOnly = false, suspend = false, temporary = false} = {}) {
  const current = hostSession;
  if (!current || current.stopPending || current.stopping) throw Error('会话已结束或正在停止');
  current.stopPending = true;
  endShare.disabled = true;
  try {
    // Keep processing events until the backend accepts the request. A failed
    // write must not erase a code, an approval, the timer or a new peer.
    await invoke('disconnect', {idleOnly, suspend, pause});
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
    current.deadline = current.pending = null;
    share.hidden = approval.hidden = true;
    clearCode();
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
const remaining = $('#remaining'), copyCode = $('#copy-code');
copyCode.onclick = () => copyText($('#invite-code').textContent.replace(/-/g, ''), '配对码');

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

async function localInfo() {
  if (sharing) return;
  const revision=++localRevision;
  try {
    const local = await invoke('local_desktop');
    if (sharing || revision!==localRevision) return;
    deviceName.display(local);
    const previous = addresses.value;
    addresses.replaceChildren(...local.addresses.map(ip => new Option(ip,ip)));
    if (local.addresses.includes(previous)) addresses.value = previous;
    addresses.classList.toggle('single', local.addresses.length === 1);
    $('#copy-ip').disabled = !addresses.value;
    share.textContent = hostPaused ? '恢复被控' : '生成配对码';
    share.disabled = !hostPaused && (connecting || !addresses.value);
    invite.textContent = hostPaused ? '已暂停被控，恢复后可重新邀请' :
      connecting ? '请先结束当前远控会话' : !addresses.value ? '未找到局域网地址' :
      local.addresses.length > 1 ? '选择与对方在同一局域网的网卡地址' : '2 分钟内有效，仅可使用一次';
    return true;
  } catch {
    if (sharing || revision!==localRevision) return;
    share.disabled = true;
    $('#copy-ip').disabled = true;
    invite.textContent = '读取失败，请刷新';
    return false;
  }
}

$('#local-refresh').onclick = localInfo;
function lockControls(locked) {
  for (const item of document.querySelectorAll('#controller button, #controller input')) {
    item.disabled = locked;
  }
  refresh.disabled = locked || scanning;
}
function hostStatus(label, message) {
  localStatus.textContent = label;
  localStatus.classList.toggle('waiting', ['等待配对','正在启动','待确认'].includes(label));
  invite.textContent = message;
  info.textContent = $('#host').hidden ? message : '';
}
function clearCode() {
  remaining.hidden = copyCode.hidden = true;
  $('#invite-code').classList.remove('live');
  $('#invite-code').textContent = '';
}

endShare.onclick = () => stopHost({pause:standbyIdle, suspend:!standbyIdle}).catch(e => { info.textContent = String(e); });
async function setHostPaused(paused) {
  await invoke('set_access_paused', {paused});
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
    $('#invite-code').textContent = allow ? '正在连接' : '已拒绝';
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
share.onclick = async () => {
  if (standbyIdle) {
    try { await stopIdle(); }
    catch (e) { info.textContent = String(e); return; }
  }
  return beginHost();
};
async function beginHost(standby=false, watch=null, request=null) {
  if (hostPaused) {
    if (request) return;
    try { await setHostPaused(false); }
    catch (e) { info.textContent = String(e); }
    return;
  }
  if (sharing) {
    if (request) return;
    if (hostSession.stopPending || share.hidden) return;
    share.hidden = true;
    try { await invoke('invite_again'); }
    catch (e) { share.hidden = false; info.textContent = String(e); }
    return;
  }
  if (!addresses.value || connecting) return;
  sharing = true;
  standbyIdle=false;
  clipboardEnabled.disabled = !clipboardEnabled.checked;
  clearTimeout(scheduled);
  lockControls(true);
  addresses.disabled = $('#local-refresh').disabled = share.hidden = true;
  endShare.hidden = endShare.disabled = false;
  endShare.textContent = '停止配对';
  localStatus.classList.remove('offline');
  $('#in').classList.add('active');
  hostStatus('正在启动',standby?'正在启动常驻访问…':watch?'正在准备屏幕分享…':request?'正在准备本次控制…':'正在生成一次性配对码…');
  $('#host-recovery').hidden=true;
  let timer, done = false, summary = '被控会话已结束';
  const peers = new Map();
  hostSession = {peers, ip:addresses.value, standby,watch:!!watch,prefix:crypto.getRandomValues(new Uint32Array(1))[0].toString(16)};
  publishState();
  lastHostError = null;
  const title = $('#invite-title'), value = $('#invite-code');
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
    const row = document.createElement('div'), name = document.createElement('span');
    const duration = document.createElement('time'), stop = document.createElement('button');
    name.textContent = address;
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
    peers.set(id, {row, duration, address,auth});
  }
  function showPeers() {
    $('#peers').hidden = !peers.size;
    $('#instructions').hidden = !!peers.size;
    if (!peers.size || !approval.hidden || timer) return;
    const multiple = peers.size > 1;
    const pending = [...peers.values()].some(p => !p.connected);
    share.hidden = !!watch||peers.size >= 16 || pending;
    share.textContent = '邀请更多人';
    endShare.textContent = multiple ? '断开全部' : '断开连接';
    title.textContent = '共享桌面';
    value.textContent = peers.size + ' 台设备';
    hostStatus(pending ? '正在连接' : watch?'仅观看 · 屏幕 '+watch.screen.id:'正在被控', pending ? '正在协商视频连接…' : watch?'对方只能观看所选屏幕，不能操作键鼠':'对方可操作本机所有显示器');
    if (!pending) info.textContent = '关闭主窗口后仍会保持连接';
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
      standbyIdle=true;lockControls(false);share.hidden=false;approval.hidden=true;
      hostSession.pending=null;title.textContent='长期访问';value.textContent='等待连接';
      share.textContent='生成配对码';endShare.textContent='暂停访问';
      hostStatus('等待连接','已授权的设备可以直接连接');
      scan();publishState();return;
    }
    if(fields[0]==='APPROVE'||fields[0]==='PAIRED'){
      window.devicesPage?.dismissControl();
      standbyIdle=false;lockControls(true);
    }
    if (fields[0] !== 'STATS') queueMicrotask(publishState);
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
    clearInterval(timer);
    timer = null;
    hostSession.deadline = null;
    hostSession.pending = null;
    clearCode();
    share.hidden = true;
    if (fields[0] === 'PAIR') {
      title.textContent = peers.size ? '追加一次性配对码' : '一次性配对码';
      value.textContent = fields[1].slice(0,2) + '-' + fields[1].slice(2);
      value.classList.add('live');
      remaining.hidden = copyCode.hidden = false;
      const deadline = performance.now() + 120000;
      hostSession.deadline = deadline;
      const tick = () => {
        if (hostSession.stopping) return;
        remaining.value = Math.max(0, Math.ceil((deadline-performance.now())/1000));
        if (!remaining.value) clearCode();
        localStatus.textContent = peers.size ? '正在被控' : '等待配对';
        localStatus.classList.toggle('waiting', !peers.size);
        const time = [Math.floor(remaining.value/60),remaining.value%60].map(n=>String(n).padStart(2,'0')).join(':');
        invite.textContent = remaining.value ? '剩余 ' + time : '配对码已过期';
      };
      info.textContent = '';
      tick();
      timer = setInterval(tick, 1000);
    } else if (fields[0] === 'APPROVE') {
      for(const d of document.querySelectorAll('#conversation-box[open],#access-policy[open],#rename[open],#device-name[open],#diagnostics[open]'))d.close();
      if (audioDialog.open) audioDialog.close();
      if (updateDialog.open && !dismissUpdate.disabled) updateDialog.close();
      $('#toast').hidden = true;
      title.textContent = peers.size ? '请求加入并共同控制本机' : '请求控制本机';
      value.textContent = fields[2];
      activate($('#in'));
      requestId = Number(fields.at(-1));
      hostSession.pending = {id:'r'+hostSession.prefix+'-'+requestId, ip:fields[2]};
      approval.hidden = false;
      hostStatus('待确认','允许后，对方可查看所有显示器、操作键鼠并收听已共享的声音。');
      const binding=fields[1].startsWith('bind');
      $('#trust-once').hidden=!binding;
      $('#allow').hidden=fields[1]==='bind';
      if(binding){
        title.textContent='可信设备申请 · '+fields.slice(4,-1).join(' ');
        invite.textContent=(fields[1]==='bind_password'?'长期密码':'配对码')+'已验证 · '+fields[3]+'。允许并信任后，对方可免码控制本机全部屏幕，无需再次确认。';
      }
      info.textContent = '请在 45 秒内核对来源地址并确认';
      $('#deny').focus();
      $('.invite').scrollIntoView({block:'nearest'});
    } else if (fields[0] === 'PAIRED') {
      approval.hidden=true;
      addPeer(fields[2], fields[1],fields[3]);
      if(fields[3]==='trusted')void window.hostAccess?.reload();
      showPeers();
    } else if (['EXPIRED','INVITE_CANCELLED','REJECTED','INVITE_FAILED'].includes(fields[0])) {
      if (fields[0] === 'INVITE_FAILED') lastHostError = 'invite_failed';
      approval.hidden = true;
      if (!peers.size && lastHostError !== 'grant_failed') summary = fields[0] === 'EXPIRED' ? '配对码过期或尝试次数已用完' : '本次请求未获允许';
      if (fields[0] === 'INVITE_CANCELLED') summary = '已取消邀请';
      showPeers();
      if (fields[0] === 'INVITE_FAILED') invite.textContent = '邀请失败，请检查本机网卡和端口';
    }
  };
  try {
    sessionTask = runHost({ip:addresses.value,clipboard:clipboardEnabled.checked,standby,
      request:request?{remote:request.ip,expected:request.peer}:null,
      watch:watch?{remote:watch.remote,screen:watch.screen,source:watch.source}:null}, onStatus);
    await sessionTask;
  }
  catch (e) {
    if (!hostSession.stopping) {
      summary = String(e);
      lastHostError = 'host_failed';
      if (standby && !peers.size && !hostSession.stopPending) window.hostAccess.failed();
    }
  }
  finally {
    done = true;
    clearInterval(clock);
    peerList.replaceChildren();
    $('#peers').hidden = true;
    $('#instructions').hidden = false;
    clearInterval(timer);
    sharing = false;
    standbyIdle=false;
    void window.hostAccess?.reload();
    clipboardEnabled.disabled = false;
    hostSession = null;
    publishState();
    localStatus.classList.add('offline');
    $('#in').classList.remove('active');
    hostStatus('', summary);
    if(lastHostError && info.textContent===summary) troubleshoot.dataset.error=summary;
    clearCode();
    $('#invite-title').textContent = '一次性配对码';
    endShare.hidden = approval.hidden = true;
    share.textContent = '生成配对码';
    addresses.disabled = $('#local-refresh').disabled = share.hidden = false;
    lockControls(false);
    if (hostPaused) void localInfo();
    scan();
  }
};

// Read the same state the tray and the two tabs use. Never serialize a worker
// request, a pairing code, a saved key, or an unfiltered status line.
function hostSnapshot() {
  const h = hostSession;
  const peers = Array.from(h?.peers || [], ([id, p]) => ({
    id:'s'+h.prefix+'-'+id, ip:p.address, auth:p.auth||'code',
    state:p.connected ? 'connected' : 'connecting',
    duration_s:p.connected ? Math.floor((performance.now()-p.start)/1000) : 0
  }));
  const requests = h?.pending && !approval.hidden ? [h.pending] : [];
  const incoming = window.devicesPage?.pendingControl;
  if (incoming) requests.push(incoming);
  const expires_in = Math.max(0, Math.ceil(((h?.deadline || 0)-performance.now())/1000));
  const state = incoming ? 'pending' : !h ? 'idle' : h.stopping ? 'stopping' : peers.length ? 'hosting' :
    requests.length ? 'pending' : expires_in ? 'inviting' : standbyIdle?'standby':'starting';
  return {state, paused:hostPaused, ip:h?.ip || null, sessions:peers.length, max_sessions:16, peers, requests,
    invitation:{active:expires_in > 0, expires_in}, last_error:lastHostError || null};
}
const clipboardEnabled = $('#clipboard-enabled');
clipboardEnabled.onchange = async () => {
  if (!sharing) return;
  clipboardEnabled.checked=false;
  clipboardEnabled.disabled=true;
  try { await invoke('disable_clipboard'); }
  catch { await endShare.onclick(); }
};
