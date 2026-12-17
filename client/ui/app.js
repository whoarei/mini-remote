'use strict';
const $ = selector => document.querySelector(selector);
const ip = $('#ip'), code = $('#code'), list = $('#devices'), info = $('#info');
const refresh = $('#refresh'), connect = $('#connect'), empty = $('#empty');
const invoke = window.__TAURI__.core.invoke;
const appWindow = window.__TAURI__.window.getCurrentWindow();
$('#minimize').onclick = () => appWindow.minimize();
const password = $('#password'), remember = $('#remember'), cancel = $('#cancel');
const modes = ['code', 'password', 'trusted'];
const key = d => d.id || (d.ip + '/' + d.index);
let mode = 'code', selected, scanning = false, connecting = false;
let scheduled, lastSnapshot;
const tabs = [...document.querySelectorAll('nav [role=tab]')];
const disconnect = $('#disconnect'), manual = $('#manual');
let sharing = false;
let standbyIdle=false, accessPolicy={devices:[],confirm:true}, accessBusy=false;
let hostSession, lastClientError, lastHostError, hostPaused = false;
let sessionTask;
const addresses = $('#addresses'), share = $('#share'), endShare = $('#end-share');
const invite = $('#invite-message'), localStatus = $('#sharing'), approval = $('#approval');
const checkUpdate = $('#check-update'), updateDialog = $('#update');
const dismissUpdate = $('#dismiss-update'), installUpdate = $('#install-update');
const updateMessage = $('#update-message'), progress = $('#update progress');
let checking = false;

const audioDialog = $('#audio'), audioForm = $('#audio form'), audioSave = $('#audio-save');
const audioHint = $('#audio-hint'), audioEnabled = $('#audio-enabled');
$('#audio-cancel').onclick = () => audioDialog.close();
$('#audio-settings').onclick = async () => {
  const open = $('#audio-settings');
  open.disabled = true;
  try {
    const [{devices,config}, displays] = await invoke('audio_settings');
    if (!approval.hidden || $('#preferences').hidden) return;
    const outputs = $('#audio-outputs'), mappings = $('#audio-mappings');
    const allowed = new Set(config.allowed), mapping = {...config.mapping};
    audioEnabled.checked = config.enabled;
    outputs.replaceChildren();
    mappings.replaceChildren();
    function hint() {
      const ids = displays.map(d => mapping[d.id] || 'default')
        .map(id => id === 'default' ? devices[0]?.id : id);
      const missing = ids.some(id => !allowed.has(id) || !devices.some(d => d.id === id));
      const same = new Set(ids).size < ids.length;
      audioHint.classList.toggle('warning', audioEnabled.checked && (missing || same));
      audioHint.textContent = !audioEnabled.checked ? '声音共享已关闭。保存后生效。' :
        missing ? '部分屏幕绑定的音源未共享或已离线，跟随这些屏幕时将暂停收听。' :
        same ? '绑定同一音源的屏幕会共享混合声音。' :
        '跟随屏幕时收听绑定的设备。此处设置不改变应用的声音输出。';
    }
    function output(id,name) {
      const label = document.createElement('label'), check = document.createElement('input');
      check.type = 'checkbox';
      check.checked = allowed.has(id);
      check.onchange = () => {
        if (check.checked) allowed.add(id);
        else allowed.delete(id);
        hint();
      };
      label.append(check, name);
      outputs.append(label);
    }
    if (!devices.length) outputs.textContent = '未检测到可用的输出设备';
    devices.forEach(({id,name},i) => output(id, name + (i === 0 ? '（系统默认）' : '')));
    for (const id of allowed) {
      if (!devices.some(d => d.id === id)) output(id, '已离线 · ' + id);
    }
    for (const {id,primary} of displays) {
      const label = document.createElement('label'), title = document.createElement('span');
      title.textContent = '显示器 ' + id + (primary ? '（主屏）' : '');
      const select = document.createElement('select');
      select.append(new Option('系统默认','default'), ...devices.map(d => new Option(d.name,d.id)));
      const value = mapping[id] || 'default';
      if (value !== 'default' && !devices.some(d => d.id === value)) {
        select.append(new Option('原设备已离线',value));
      }
      select.value = value;
      select.onchange = () => { mapping[id] = select.value; hint(); };
      label.append(title,select);
      mappings.append(label);
    }
    audioEnabled.onchange = hint;
    hint();
    audioForm.onsubmit = async e => {
      e.preventDefault();
      audioSave.disabled = true;
      try {
        await invoke('save_audio', {config:{enabled:audioEnabled.checked,allowed:[...allowed],mapping}});
        audioDialog.close();
      } catch (e) {
        audioHint.textContent = '保存失败，' + String(e);
        audioHint.classList.add('warning');
      } finally { audioSave.disabled = false; }
    };
    audioDialog.showModal();
  } catch (e) {
    info.textContent = '无法读取声音设置，' + String(e);
  } finally { open.disabled = false; }
};

let toastTimer;
const troubleshoot = $('#troubleshoot');
const helpTopics = {theme:'tray', 'cli-enabled':'cli-setup', 'clipboard-enabled':'share',
  'audio-settings':'allow-sound', 'check-update':'update'};
for (const [id,topic] of Object.entries(helpTopics)) {
  const row = $('#'+id).closest('.preference');
  const text = row.querySelector('span');
  const button = document.createElement('button');
  button.type='button';
  button.className='topic';
  button.dataset.help=topic;
  button.textContent='i';
  button.title=text.firstChild.textContent+'帮助';
  button.setAttribute('aria-label',button.title);
  text.firstChild.after(button);
}
async function openHelp(topic) {
  try { await invoke('open_help',{topic}); }
  catch (err) {
    const toast=$('#toast');
    toast.textContent=String(err);
    clearTimeout(toastTimer);
    toast.hidden=false;
    toastTimer=setTimeout(()=>{toast.hidden=true;},4000);
  }
}
document.addEventListener('click',e=>{
  const button=e.target.closest('[data-help]');
  if (button) {
    e.preventDefault();
    openHelp(button.dataset.help);
  }
});
document.addEventListener('keydown',e=>{
  if (e.key!=='F1' || e.ctrlKey || e.altKey || e.metaKey || e.shiftKey) return;
  e.preventDefault();
  if (e.repeat) return;
  const dialog=$('dialog[open]');
  const context={audio:'allow-sound',update:'update',rename:'controller',out:'controller',in:'host',settings:'settings',chats:'conversations','conversation-box':'conversations','access-policy':'trust'};
  openHelp(context[dialog?.id || $('nav [aria-selected=true]').id] || 'top');
});
// Keep a failure link only as long as its corresponding status is visible.
new MutationObserver(()=>{
  troubleshoot.hidden=!info.textContent || troubleshoot.dataset.error!==info.textContent;
}).observe(info,{childList:true});
async function copyText(text, label) {
  if (!text) return;
  const toast = $('#toast');
  try {
    await navigator.clipboard.writeText(text);
    toast.textContent = label + '已复制';
  } catch {
    toast.textContent = '无法访问剪贴板，请手动复制';
  }
  clearTimeout(toastTimer);
  toast.hidden = false;
  toastTimer = setTimeout(() => { toast.hidden = true; }, 1700);
}
$('#copy-ip').onclick = () => copyText(addresses.value, 'IP 地址');
const remaining = $('#remaining'), copyCode = $('#copy-code');
copyCode.onclick = () => copyText($('#invite-code').textContent.replace(/-/g, ''), '配对码');

async function stopForUpdate() {
  if (!connecting && !sharing) return;
  const task = sharing ? sessionTask : Promise.allSettled(Array.from(clients.values(), c=>c.task));
  await invoke('disconnect');
  let timer;
  try {
    await Promise.race([
      task.catch(() => {}), // A cancelled connection attempt can reject.
      new Promise((_, reject) => {
        timer = setTimeout(() => reject('会话尚未结束，请稍后重试'), 10000);
      })
    ]);
  } finally { clearTimeout(timer); }
}

const versionButton = $('#version');
const week = 7 * 24 * 60 * 60 * 1000;
let updateRequest, currentVersion, lastCheck = 0, newerVersion = '';

function showVersion() {
  const hint = newerVersion ? `可更新至 v${newerVersion}，点击查看` : '点击检查更新';
  versionButton.title = hint;
  versionButton.setAttribute('aria-label', `当前版本 ${currentVersion}，${hint}`);
  $('#version span').textContent = 'v' + currentVersion;
  $('#version i').hidden = !newerVersion;
  versionButton.hidden = false;
  $('#current-version').textContent = '当前版本 ' + currentVersion +
    (newerVersion ? ' · 可更新至 ' + newerVersion : '');
}

function saveCheck() {
  try {
    localStorage.setItem('updateCheck', JSON.stringify({currentVersion, lastCheck, newerVersion}));
  } catch { /* Keep the in-memory schedule if storage is unavailable. */ }
}

// A manual check can join a background request without blocking session controls.
function queryUpdate() {
  if (!updateRequest) {
    updateRequest = invoke('check_update').then(result => {
      currentVersion = result.current;
      newerVersion = result.available ? result.latest : '';
      lastCheck = Date.now();
      saveCheck();
      showVersion();
      return result;
    }).finally(() => { updateRequest = null; });
  }
  return updateRequest;
}

function checkIfDue() {
  const now = Date.now();
  if (updateRequest || updateDialog.open || (lastCheck <= now && now - lastCheck < week)) return;
  // Count failed automatic attempts too, so offline launches stay quiet.
  lastCheck = now;
  saveCheck();
  queryUpdate().catch(() => {});
}

window.__TAURI__.app.getVersion().then(version => {
  currentVersion = version;
  try {
    const cached = JSON.parse(localStorage.getItem('updateCheck'));
    if (cached?.currentVersion === version && Number.isSafeInteger(cached.lastCheck)) {
      lastCheck = cached.lastCheck;
      if (typeof cached.newerVersion === 'string' && /^\d+\.\d+\.\d+$/.test(cached.newerVersion))
        newerVersion = cached.newerVersion;
    }
  } catch { /* Ignore a missing or damaged local cache. */ }
  showVersion();
  checkIfDue();
  setInterval(checkIfDue, 3600000);
  window.addEventListener('focus', checkIfDue);
});

dismissUpdate.onclick = () => updateDialog.close();
updateDialog.oncancel = e => { if (dismissUpdate.disabled) e.preventDefault(); };
versionButton.onclick = checkUpdate.onclick = async () => {
  if (checking) return;
  checking = checkUpdate.disabled = true;
  installUpdate.hidden = true;
  progress.hidden = false;
  dismissUpdate.textContent = '关闭';
  updateMessage.textContent = '正在从 GitHub 检查新版本…';
  updateDialog.showModal();
  try {
    const {current, latest, available, package:kind} = await queryUpdate();
    if (!updateDialog.open) return;
    if (!available) {
      updateMessage.textContent = `当前版本 ${current} 已是最新版本。`;
      return;
    }
    const confirmInstall = connecting || sharing;
    const method = kind==='setup' ? '安装版将下载并校验安装程序，静默覆盖安装。' :
      '便携版将下载 ZIP，按文件清单更新当前目录。';
    updateMessage.textContent = `当前版本 ${current}，发现新版本 ${latest}。\n${method}完成后自动重启 mini-remote。` +
      (confirmInstall ? '\n下载不会断开连接，安装前会再次确认。' : '');
    dismissUpdate.textContent = '稍后';
    installUpdate.textContent = confirmInstall ? '下载更新' : '安装并重启';
    installUpdate.hidden = false;
    let prepared = false;
    updateDialog.onclose = () => {
      if (prepared) invoke('discard_update').catch(e => { info.textContent = String(e); });
    };
    installUpdate.onclick = async () => {
      if (dismissUpdate.disabled) return;
      dismissUpdate.disabled = installUpdate.hidden = true;
      progress.hidden = false;
      try {
        if (!prepared) {
          updateMessage.textContent = `正在下载并校验 ${latest}…`;
          await invoke('prepare_update', {version: latest,package:kind});
          prepared = true;
          const active = connecting || sharing;
          if (active || confirmInstall) {
            updateMessage.textContent = `版本 ${latest} 已通过校验。` +
              (active ? '安装将停止配对和重连，断开全部远程连接。' : '') +
              '\n确定现在安装并重启 mini-remote 吗？';
            progress.hidden = true;
            dismissUpdate.disabled = installUpdate.hidden = false;
            dismissUpdate.textContent = '取消';
            installUpdate.textContent = active ? '断开并安装' : '安装并重启';
            dismissUpdate.focus();
            return;
          }
        }
        updateMessage.textContent = connecting || sharing ? '正在结束会话并安装更新…' : '正在安装更新，请勿关闭程序…';
        await stopForUpdate();
        prepared = false;
        await invoke('install_update', {version: latest});
        updateMessage.textContent = '更新包已就绪，正在重启 mini-remote…';
      } catch (e) {
        updateMessage.textContent = '更新失败，' + String(e);
        dismissUpdate.disabled = false;
        progress.hidden = true;
        dismissUpdate.textContent = '关闭';
        dismissUpdate.focus();
      }
    };
  } catch (e) {
    updateMessage.textContent = '检查更新失败，' + String(e);
  } finally {
    checking = false;
    checkUpdate.disabled = false;
    progress.hidden = true;
  }
};
async function localInfo() {
  if (sharing) return;
  try {
    const local = await invoke('local_desktop');
    if (sharing) return;
    $('#hostname').textContent = local.name || '本机';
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
  } catch {
    share.disabled = true;
    invite.textContent = '读取失败，请刷新';
  }
}
function activate(tab) {
  if (tab !== $('#out') && mode === 'password') password.value = '';
  for (const t of tabs) {
    t.tabIndex = t === tab ? 0 : -1;
    t.setAttribute('aria-selected', String(t === tab));
    document.getElementById(t.getAttribute('aria-controls')).hidden = t !== tab;
  }
  $('main').scrollTop = 0;
  tab.focus();
  if (!sharing && !connecting) info.textContent = '';
  if (tab === $('#out')) scan();
  else clearTimeout(scheduled);
  if (tab === $('#in')) localInfo();
  if (tab === $('#chats')) window.devicesPage?.show();
}
for (const tab of tabs) {
  tab.onclick = () => activate(tab);
  tab.onkeydown = e => {
    if (!['ArrowUp','ArrowDown','Home','End'].includes(e.key)) return;
    e.preventDefault();
    const step = e.key === 'ArrowUp' ? -1 : 1;
    const next = (tabs.indexOf(tab) + step + tabs.length) % tabs.length;
    activate(e.key === 'Home' ? tabs[0] : e.key === 'End' ? tabs.at(-1) : tabs[next]);
  };
}
$('#local-refresh').onclick = localInfo;
function lockControls(locked) {
  for (const item of document.querySelectorAll('#controller button, #controller input')) {
    item.disabled = locked || item.matches('.idle .select');
  }
  refresh.disabled = locked || scanning;
}
function hostStatus(label, message) {
  localStatus.textContent = label;
  invite.textContent = message;
  info.textContent = $('#host').hidden ? message : '';
}
function clearCode() {
  remaining.hidden = copyCode.hidden = true;
  $('#invite-code').classList.remove('live');
  $('#invite-code').textContent = '';
}

let closingShare = false;
endShare.onclick = async () => {
  if(standbyIdle)hostPaused=true;
  closingShare = true;
  publishState();
  share.hidden = true;
  approval.hidden = true;
  endShare.disabled = true;
  clearCode();
  hostStatus('正在停止','正在结束被控会话…');
  try { await invoke('disconnect'); }
  catch (e) { if (sharing) { endShare.disabled = false; info.textContent = String(e); } }
};
let requestId;
async function decide(allow,trust=false) {
  if (approval.hidden || !sharing || closingShare) return;
  approval.hidden = true;
  $('#invite-code').textContent = allow ? '正在连接' : '已拒绝';
  publishState();
  hostStatus(allow ? '正在连接' : '已拒绝',allow ? '正在建立连接…' : '已拒绝本次请求');
  try { await invoke('approve_share', {request:requestId, allow,trust}); }
  catch (e) { info.textContent = String(e); }
}
$('#allow').onclick = () => decide(true);
$('#trust-once').onclick = () => decide(true,true);
$('#deny').onclick = () => decide(false);
share.onclick = async () => {
  if(standbyIdle)await stopIdle();
  return beginHost();
};
async function beginHost(standby=false, watch=null) {
  if (hostPaused) {
    hostPaused = false;
    await localInfo();
    return;
  }
  if (sharing) {
    if (closingShare || share.hidden) return;
    share.hidden = true;
    try { await invoke('invite_again'); }
    catch (e) { share.hidden = false; info.textContent = String(e); }
    return;
  }
  if (!addresses.value || connecting) return;
  sharing = true;
  standbyIdle=standby;
  clipboardEnabled.disabled = !clipboardEnabled.checked;
  closingShare = false;
  clearTimeout(scheduled);
  lockControls(!standby);
  addresses.disabled = $('#local-refresh').disabled = share.hidden = true;
  endShare.hidden = endShare.disabled = false;
  endShare.textContent = '停止配对';
  localStatus.classList.remove('offline');
  $('#in').classList.add('active');
  hostStatus('被控','正在生成一次性配对码…');
  const status = new window.__TAURI__.core.Channel();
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
  status.onmessage = line => {
    if (done) return;
    if(line==='ACCESS_ERROR'){hostPaused=true;summary='保存暂停状态失败，请核对访问设置';if(!closingShare)void endShare.onclick();return}
    if(closingShare)return;
    const fields = line.split(' ');
    if(fields[0]==='WATCH_READY'){
      if(watch)watch.ready(fields[1]);
      title.textContent='仅观看 · 屏幕 '+watch.screen.id;
      endShare.textContent='停止分享';
      hostStatus('等待观看','等待对方打开画面…');return;
    }
    if(fields[0]==='PAUSED'){hostPaused=true;return}
    if(fields[0]==='READY'||(standby&&fields[0]==='REJECTED'&&!peers.size)){
      standbyIdle=true;lockControls(false);share.hidden=false;approval.hidden=true;
      hostSession.pending=null;title.textContent='长期访问';value.textContent='等待连接';
      share.textContent='生成配对码';endShare.textContent='暂停访问';
      hostStatus('等待连接',accessPolicy.confirm?'每次连接需本机确认':'已授权的设备可以直接连接');
      scan();publishState();return;
    }
    if(fields[0]==='APPROVE'||fields[0]==='PAIRED'){standbyIdle=false;lockControls(true)}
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
      const deadline = Date.now() + 120000;
      hostSession.deadline = deadline;
      const tick = () => {
        if (closingShare) return;
        remaining.value = Math.max(0, Math.ceil((deadline-Date.now())/1000));
        if (!remaining.value) clearCode();
        localStatus.textContent = peers.size ? '正在被控' : '等待配对';
        invite.textContent = remaining.value ? '剩余 ' + remaining.value + ' 秒' : '配对码已过期';
      };
      info.textContent = '';
      tick();
      timer = setInterval(tick, 1000);
    } else if (fields[0] === 'APPROVE') {
      for(const d of document.querySelectorAll('#conversation-box[open],#access-policy[open],#rename[open]'))d.close();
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
        title.textContent='可信设备申请 · '+fields[4];
        invite.textContent=(fields[1]==='bind_password'?'长期密码':'配对码')+'已验证 · '+fields[3]+'。允许并信任后可免码操作本机全部屏幕。'+(accessPolicy.confirm?'以后仍需确认。':'以后无需再次确认。');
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
      if (!peers.size) summary = fields[0] === 'EXPIRED' ? '配对码过期或尝试次数已用完' : '本次请求未获允许';
      if (fields[0] === 'INVITE_CANCELLED') summary = '已取消邀请';
      showPeers();
      if (fields[0] === 'INVITE_FAILED') invite.textContent = '邀请失败，请检查本机网卡和端口';
    }
  };
  try {
    sessionTask = invoke('share',{ip:addresses.value,clipboard:clipboardEnabled.checked,status,standby,
      watch:watch?{remote:watch.remote,screen:watch.screen}:null});
    await sessionTask;
  }
  catch (e) { if (!closingShare) { summary = String(e); lastHostError = 'host_failed'; } }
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
function addressEntry() {
  return mode === 'code' && $('#address').hidden && code.value.includes('.');
}
const codeDigits = () => code.value.replace(/[- ]/g, '');
function updateEntry() {
  const index = mode === 'code' && selected?.index;
  const prefix = $('#code-prefix');
  prefix.textContent = index ? index + '-' : '';
  prefix.hidden = !index || codeDigits().length > 6;
  code.placeholder = index ? '输入后 6 位' : $('#address').hidden ? '输入 8 位配对码或设备 IP' : '输入 8 位配对码';
  code.setAttribute('aria-label', index ? '配对码前两位为 ' + index + '，输入后 6 位或完整 8 位' : code.placeholder);
  $('#connect span').textContent = addressEntry() ? '下一步' : '连接';
  manual.hidden = mode !== 'code' || ($('#address').hidden && (!code.value.trim() || addressEntry()));
  $('#pair').classList.toggle('ipv4', addressEntry());
}
code.oninput = () => {
  updateEntry();
  if (!sharing && !connecting) info.textContent = '';
};
password.oninput = () => { info.textContent = ''; };
function showAddress(visible) {
  if (visible && addressEntry() && !selected) {
    ip.value = code.value.trim();
    code.value = '';
  }
  $('#address').hidden = !visible;
  updateEntry();
  manual.textContent = visible ? '自动查找' : '指定 IP';
  manual.setAttribute('aria-expanded', String(visible));
}
manual.onclick = () => {
  if ($('#address').hidden) {
    showAddress(true);
    ip.focus();
  } else {
    ip.value = '';
    ip.oninput();
    showAddress(false);
    code.focus();
  }
};

function updateEnrollment() {
  const supported = mode === 'code' ? !selected?.temporary_only :
    mode === 'password' && selected?.password && selected?.enroll_v2;
  $('.remember').hidden = !supported || !!selected?.saved;
  if ($('.remember').hidden) remember.checked = false;
}
function choose(next) {
  if ((sharing && !standbyIdle)) return;
  if (next === 'password' && addressEntry() && !selected) ip.value = code.value.trim();
  if (next !== mode) remember.checked = false;
  mode = next;
  $('#confirm-forget').hidden = true;
  $('#use-trusted').hidden = !selected?.saved || mode === 'trusted';
  $('#use-code').hidden = mode === 'code';
  $('#use-password').hidden = mode === 'password' || !!selected?.temporary_only;
  updateEnrollment();
  showAddress(mode !== 'code' || !!ip.value);
  $('#pair').hidden = mode !== 'code';
  password.hidden = mode !== 'password';
  if (password.hidden) password.value = '';
  if (mode !== 'code') code.value = '';
  info.textContent = '';
  for (const row of list.children) row.querySelector('.select').setAttribute('aria-pressed', String(!!selected && row.dataset.key === key(selected)));
  (mode === 'code' ? code : mode === 'trusted' ? connect : password).focus();
}
for (const name of modes) $('#use-' + name).onclick = () => choose(name);

const menu = $('#menu'), rename = $('#rename'), offlineToggle = $('#offline-toggle');
let collapsed = localStorage.getItem('collapseOffline') === 'true';
function showOffline() {
  const rows = list.querySelectorAll('.offline');
  offlineToggle.hidden = !rows.length;
  offlineToggle.textContent = (collapsed ? '显示离线' : '隐藏离线') + ' (' + rows.length + ')';
  offlineToggle.setAttribute('aria-expanded', String(!collapsed));
  for (const row of rows) row.hidden = collapsed;
  $('.list').hidden = collapsed && rows.length > 0 && rows.length === list.childElementCount;
}
offlineToggle.onclick = () => {
  collapsed = !collapsed;
  localStorage.setItem('collapseOffline', String(collapsed));
  showOffline();
};
const aliasKey = d => 'alias:' + d.id;
const alias = d => d.saved ? localStorage.getItem(aliasKey(d)) : '';
function showName(row, device) {
  const label = row.querySelector('strong');
  label.textContent = alias(device) || device.name || '远程电脑';
  label.title = [device.name, device.os].filter(Boolean).join(' · ');
}
$('#cancel-rename').onclick = () => rename.close();
function openMenu(device, row, x, y) {
  if (connecting || (sharing && !standbyIdle)) return;
  $('#menu-forget').hidden = $('#edit-alias').hidden = !device.saved;
  $('#copy-device').onclick = () => copyText(device.ip, 'IP 地址');
  $('#menu-forget').onclick = () => {
    if (!row.isConnected || connecting || (sharing && !standbyIdle)) return;
    row.querySelector('.select').click();
    $('#confirm-forget').hidden = false;
    $('#remove').setAttribute('aria-label', '忘记 ' + (alias(device) || device.name || device.ip));
    $('#keep').focus();
  };
  $('#edit-alias').onclick = () => {
    const input = $('#alias');
    input.value = alias(device) || '';
    rename.querySelector('form').onsubmit = () => {
      const text = input.value.trim();
      if (text) localStorage.setItem(aliasKey(device), text);
      else localStorage.removeItem(aliasKey(device));
      for (const item of list.children) {
        if (item.dataset.key === key(device)) showName(item, device);
      }
    };
    rename.showModal();
    input.select();
  };
  menu.showPopover();
  menu.style.left = Math.max(6, Math.min(x, innerWidth - menu.offsetWidth - 8)) + 'px';
  menu.style.top = Math.max(6, Math.min(y, innerHeight - menu.offsetHeight - 8)) + 'px';
}
menu.onclick = () => menu.hidePopover();
function render(devices) {
  const snapshot = JSON.stringify(devices);
  if (snapshot === lastSnapshot) return;
  lastSnapshot = snapshot;
  menu.hidePopover();
  const fragment = document.createDocumentFragment();
  if (selected) {
    const match = devices.find(d => !d.idle && key(d) === key(selected));
    if (!match) {
      const idle = devices.some(d => d.idle && d.ip === selected.ip);
      selected = undefined;
      code.value = password.value = '';
      remember.checked = false;
      ip.value = '';
      choose('code');
      info.textContent = idle ? '设备在线，请先在对方「被控」页生成配对码' : '设备已离开，请重新选择';
    } else {
      if (ip.value === selected.ip) ip.value = match.ip;
      if (selected.index !== match.index || selected.ip !== match.ip ||
          selected.enroll_v2 !== match.enroll_v2 || selected.password !== match.password) {
        code.value = password.value = '';
        remember.checked = false;
      }
      selected = match;
      updateEnrollment();
      updateEntry();
    }
  }
  for (const device of devices) {
    const row = $('#device').content.firstElementChild.cloneNode(true);
    const trusted = device.saved && device.trusted;
    row.dataset.key = key(device);
    row.classList.toggle('saved', Boolean(trusted));
    row.classList.toggle('offline', Boolean(device.offline));
    const select = row.querySelector('.select'), quick = row.querySelector('.quick');
    select.setAttribute('aria-pressed', String(Boolean(selected && key(selected) === key(device))));
    showName(row, device);
    if (['windows','linux'].includes(device.os)) {
      row.querySelector('use').setAttribute('href', '#' + device.os + '-icon');
      row.querySelector('svg').classList.add(device.os);
    }
    row.classList.toggle('waiting', !!device.index);
    row.oncontextmenu = e => {
      e.preventDefault();
      openMenu(device, row, e.clientX, e.clientY);
    };
    row.querySelector('.more').onclick = e => {
      const box = e.currentTarget.getBoundingClientRect();
      openMenu(device, row, box.left, box.bottom);
    };
    row.querySelector('.detail').textContent = device.ip + (device.index ? ' · 配对码 ' + device.index + '…' : device.offline ? ' · 上次地址' : '');
    if (device.idle) {
      row.classList.add('idle');
      row.querySelector('.state').textContent = '在线 · 未开启被控';
      select.disabled = true;
      quick.textContent = '复制 IP';
      quick.setAttribute('aria-label', '复制 IP ' + device.ip);
      quick.onclick = () => copyText(device.ip, 'IP 地址');
      fragment.append(row);
      continue;
    }
    row.querySelector('.state').textContent = device.offline ? '离线' : trusted ? '已绑定' :
      device.index ? '待配对' : device.password ? '长期密码' : '仅限可信设备';
    quick.textContent = device.offline ? '更新 IP' : trusted ? '连接' : device.index ? '配对' : '选择';
    quick.setAttribute('aria-label', quick.textContent + ' ' + (device.name || device.ip));
    select.onclick = () => {
      if ((sharing && !standbyIdle)) return;
      if (!selected || key(selected) !== key(device)) {
        code.value = password.value = '';
        remember.checked = false;
      }
      selected = device;
      ip.value = device.ip;
      choose(trusted ? 'trusted' : device.password ? 'password' : 'code');
      if (device.temporary_only) info.textContent = '一次性连接，配对后还需对方在本机允许';
      if (!device.index && !trusted && !device.password) info.textContent = '请先在被控端生成一次性配对码';
    };
    quick.onclick = () => {
      if ((sharing && !standbyIdle)) return;
      select.click();
      if (device.offline) {
        ip.focus();
        ip.select();
      } else if (trusted) $('form').requestSubmit();
    };
    select.ondblclick = () => {
      if (trusted && !device.offline && !(sharing && !standbyIdle)) $('form').requestSubmit();
    };
    fragment.append(row);
  }
  list.replaceChildren(fragment);
  showOffline();
  $('#count').textContent = String(devices.length);
  empty.hidden = devices.length > 0;
  empty.textContent = '未发现设备，请确认对方已打开软件并在同一局域网，或手动指定 IP';
}

async function scan() {
  if (scanning || (sharing && !standbyIdle) || document.hidden || $('#controller').hidden) return;
  // A hidden WebView can still report document.visibilityState === 'visible'.
  if (!await appWindow.isVisible() || scanning || (sharing && !standbyIdle) || $('#controller').hidden) return;
  clearTimeout(scheduled);
  scanning = refresh.disabled = true;
  refresh.setAttribute('aria-busy','true');
  try {
    const devices = await invoke('list_devices');
    if (!(sharing && !standbyIdle) && !$('#controller').hidden) render(devices);
  } catch {
    if (!(sharing && !standbyIdle) && !connecting && !$('#controller').hidden) {
      info.textContent = '查找失败，请刷新或手动输入 IP';
      lastSnapshot = undefined;
      menu.hidePopover();
      list.replaceChildren();
      showOffline();
      $('#count').textContent = '';
      empty.hidden = false;
      empty.textContent = '未能获取局域网设备';
    }
  } finally {
    scanning = false;
    refresh.disabled = (sharing && !standbyIdle);
    refresh.setAttribute('aria-busy','false');
    if (!(sharing && !standbyIdle) && !$('#controller').hidden) scheduled = setTimeout(scan, 5000);
  }
}

ip.oninput = () => {
  if (!(sharing && !standbyIdle) && !connecting) info.textContent = '';
  if (mode !== 'trusted' && selected) {
    selected = undefined;
    updateEntry();
    remember.checked = false;
    updateEnrollment();
    $('#use-password').hidden = mode === 'password';
    $('#use-trusted').hidden = $('#confirm-forget').hidden = true;
    for (const row of list.querySelectorAll('.select')) row.setAttribute('aria-pressed', 'false');
  }
};
$('#controller form').addEventListener('keydown', event => {
  if (event.key !== 'Escape' || (sharing && !standbyIdle)) return;
  if (!$('#confirm-forget').hidden) {
    $('#keep').click();
    return;
  }
  selected = undefined;
  code.value = password.value = ip.value = '';
  remember.checked = false;
  choose('code');
});
refresh.onclick = scan;
document.addEventListener('visibilitychange', () => {
  if (document.hidden) password.value = '';
  else scan();
});
window.addEventListener('focus', scan);
$('#keep').onclick = () => { $('#confirm-forget').hidden = true; };
$('#remove').onclick = async () => {
  try {
    const device = selected;
    await invoke('forget', {id:device.id});
    localStorage.removeItem(aliasKey(device));
    selected = undefined;
    ip.value = '';
    choose('code');
    lastSnapshot = undefined;
    scan();
  } catch (e) { info.textContent = String(e); }
};
// Only the GUI follows the footer selection. CLI callers select by ID or IP.
const clients = new Map(), picker = $('#client-picker');
let nextClient = 1;
function renderClients(selectedId = picker.value) {
  const all = Array.from(clients.values());
  connecting = all.length > 0;
  publishState();
  const current = clients.get(selectedId) || all.at(-1);
  picker.replaceChildren(...all.map(c => new Option(c.id+' · '+(c.ip || '连接中'),c.id)));
  picker.hidden = all.length < 2;
  if (current) picker.value = current.id;
  $('#out').classList.toggle('active', connecting);
  $('#stats').hidden = !current?.stats;
  $('#stats').textContent = current?.stats || '';
  cancel.hidden = current?.state !== 'reconnecting';
  disconnect.hidden = !current || !cancel.hidden;
  disconnect.disabled = current?.state === 'stopping';
  if (!current) return;
  const label = current.name || current.ip || '远程设备';
  const state = {connecting:'正在连接',connected:current.watch?'仅观看':'正在远控',reconnecting:'正在重连',stopping:'正在断开'};
  info.textContent = state[current.state]+' · '+label;
}
picker.onchange = () => renderClients();

async function stopClient(c) {
  if (!c || c.state==='stopping') return;
  const prev=c.state;
  c.state='stopping';
  renderClients();
  try { await invoke('disconnect',{clientId:c.id}); }
  catch (err) {
    if (clients.has(c.id)) { c.state=prev; renderClients(); throw err; }
  }
}
cancel.onclick = disconnect.onclick = () => stopClient(clients.get(picker.value))
  .catch(err => { info.textContent=String(err); });

async function run(c, request) {
  const status = new window.__TAURI__.core.Channel();
  status.onmessage = line => {
    if (!clients.has(c.id) || c.state === 'stopping') return;
    if (line.startsWith('STATS ')) {
      const [,fps,rtt] = line.split(' ');
      c.stats = fps+' FPS · '+rtt+' ms';
      if (picker.value===c.id) {
        $('#stats').hidden=false;
        $('#stats').textContent=c.stats;
      }
      return;
    }
    if (line === 'ACCESS_ONCE') {
      const toast = $('#toast');
      toast.textContent = (c.name || c.ip || c.id) + ' 仅允许本次控制，未绑定';
      clearTimeout(toastTimer);
      toast.hidden = false;
      toastTimer = setTimeout(() => {toast.hidden = true;}, 4000);
      return;
    }
    if (line === 'RETRYING') {
      c.state='reconnecting';
      c.stats='';
    } else if (line.startsWith('CONNECTED ')) {
      c.ip=line.slice(10);
      c.state='connected';
    } else return;
    renderClients();
  };
  try {
    await invoke('connect', {request, status, clientId:c.id});
    c.message = '会话已结束';
  } catch (err) {
    if (c.state !== 'stopping') {
      lastClientError = 'connection_failed';
      c.failed = true;
    }
    c.message = c.state === 'stopping' ? '会话已结束' : String(err);
  } finally {
    clients.delete(c.id);
    renderClients();
    if (!clients.size) info.textContent=c.message;
    else if (c.message!=='会话已结束') info.textContent=c.id+' · '+c.message;
    if (c.failed) troubleshoot.dataset.error=info.textContent;
    if (!$('#host').hidden) localInfo();
    lastSnapshot = undefined;
    scan();
  }
}
$('form').onsubmit = async e => {
  e.preventDefault();
  if(standbyIdle)await stopIdle();
  if (sharing || !$('#confirm-forget').hidden) return;
  if (addressEntry()) {
    const address = code.value.trim();
    const parts = address.split('.');
    if (parts.length !== 4 || !parts.every(n => /^(0|[1-9]\d{0,2})$/.test(n) && Number(n) < 256)) {
      info.textContent = '请输入有效的 IPv4 地址';
      return;
    }
    code.value = '';
    ip.value = address;
    showAddress(true);
    code.focus();
    info.textContent = '';
    return;
  }
  let digits = codeDigits();
  if (mode === 'code' && selected?.index && digits.length === 6) digits = selected.index + digits;
  if (mode === 'code' && !/^\d{8}$/.test(digits)) {
    info.textContent = selected?.index ? '请输入配对码后 6 位或完整 8 位' : '请输入 8 位数字配对码';
    return;
  }
  if (mode === 'code' && selected?.index && selected.index !== digits.slice(0,2)) {
    info.textContent = '配对码前两位与所选设备不符，请核对';
    troubleshoot.dataset.error=info.textContent;
    return;
  }
  if (mode !== 'code' && !ip.value.trim()) {
    info.textContent = '请选择设备或填写 IP';
    return;
  }
  updateEnrollment();
  const auth = !remember.checked ? mode : selected?.enroll_v2 ? 'enroll_' + mode : 'enroll';
  const request = {ip:ip.value.trim(), mode:auth,
    code:mode === 'password' ? password.value : digits, id:selected?.id || '', name:selected?.name || ''};
  startClient(request);
};
function startClient(request) {
  lastClientError = null;
  const id='c'+nextClient++;
  const c={id,ip:request.ip,state:'connecting',name:request.name,watch:request.mode==='watch'};
  clients.set(id,c);
  renderClients(id);
  if (request.mode.startsWith('enroll')) info.textContent='等待对方确认可信设备申请…';
  $('#confirm-forget').hidden = true;
  code.value = password.value = '';
  remember.checked = false;
  updateEntry();
  c.task=run(c,request);
  return id;
}
scan();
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
  const expires_in = Math.max(0, Math.ceil(((h?.deadline || 0)-Date.now())/1000));
  const state = !h ? 'idle' : closingShare ? 'stopping' : peers.length ? 'hosting' :
    requests.length ? 'pending' : expires_in ? 'inviting' : standbyIdle?'standby':'starting';
  return {state, paused:hostPaused, ip:h?.ip || null, sessions:peers.length, max_sessions:16, peers, requests,
    invitation:{active:expires_in > 0, expires_in}, last_error:lastHostError || null};
}
const cliEnabled = $('#cli-enabled');
const clipboardEnabled = $('#clipboard-enabled');
clipboardEnabled.onchange = async () => {
  if (!sharing) return;
  clipboardEnabled.checked=false;
  clipboardEnabled.disabled=true;
  try { await invoke('disable_clipboard'); }
  catch { await endShare.onclick(); }
};
const fail = (error,message) => ({error,message});
// Capture synchronously, in transition order. The feed never sees credentials,
// clipboard contents, input commands or pixels.
function sessionState() {
  const rows=Array.from(clients.values(),({id,ip,state})=>({id,ip:ip||null,state,last_error:null}));
  const client=rows.length===1 ? rows[0] : {
    state:rows.length?'multiple':'idle',count:rows.length,ip:null,last_error:lastClientError||null
  };
  return {platform:'windows',management:cliEnabled.checked,host:hostSnapshot(),client,clients:rows};
}
const feedInfo=Promise.all([window.__TAURI__.app.getVersion(),invoke('local_desktop')])
  .then(([version,local])=>({version,device:local.name})).catch(()=>({}));
let publishing=Promise.resolve();
function publishState() {
  const state=sessionState();
  publishing=publishing.then(async()=>invoke('cli_publish',{state:{...await feedInfo,...state}})).catch(()=>{});
}
cliEnabled.onchange=publishState;
async function cliCommand(q) {
  const cmd = q.cmd==='client.route' ? q.operation : q.cmd;
  const targeted = ['client.status','client.displays','client.stats','client.select',
    'client.input','client.text','client.snapshot','client.probe','client.disconnect'].includes(cmd);
  if (q.cmd==='client.route' && (!targeted || typeof q.target!=='string' || !q.target))
    return fail('invalid_args','无效的会话选择');
  const {host,clients:rows,client:summary}=sessionState();
  const matches=q.target ? rows.filter(c=>c.id===q.target || c.ip===q.target) : rows;
  if (targeted && matches.length>1) return {
    ...fail('ambiguous_session','请通过 -s 指定唯一的会话编号'),sessions:matches
  };
  if (targeted && q.target && !matches.length) return fail('not_found','远控会话不存在或已结束');
  const client=matches[0] || summary;
  switch (cmd) {
    case 'status': return {version:await window.__TAURI__.app.getVersion(), platform:'windows',
      device:(await invoke('local_desktop')).name, management:cliEnabled.checked, client:summary, clients:rows, host};
    case 'client.sessions': return rows;
    case 'devices': return (await invoke('list_devices')).map(({ip,name,os,idle,temporary_only,password,trusted,saved,offline}) =>
      ({ip,name,os,idle,temporary_only,password,trusted,saved,offline}));
    case 'host.interfaces': return (await invoke('local_desktop')).addresses;
    case 'host.displays':
    case 'host.audio.devices':
    case 'host.capabilities': {
      const [{devices,config}, displays]=await invoke('audio_settings');
      if (cmd==='host.displays') return displays;
      if (cmd==='host.audio.devices') return devices.map(({id,name})=>({id,name}));
      return {displays:displays.length,codecs:['h264'],max_sessions:16,temporary_only:false,
        audio_enabled:config.enabled,audio_devices:devices.length};
    }
    case 'client.status': return client;
    case 'client.stats':
    case 'client.displays':
      return client.state==='connected' ? {worker:true,session:client.id} : fail('not_ready','远控会话未连接');
    case 'doctor': {
      const local=await invoke('local_desktop');
      return {version:await window.__TAURI__.app.getVersion(),platform:'windows',role:q.role||'both',
        management:cliEnabled.checked,addresses:local.addresses,lan:!!local.addresses.length,
        client:client.state,host:host.state,paused:hostPaused,temporary_only:false};
    }
    case 'host.stats':
      return host.peers.map(p=>({id:p.id,stats:hostSession.peers.get(p.id.split('-')[1])?.stats||null}));
    case 'host.access.status': return {temporary_only:false,paused:hostPaused,clipboard:clipboardEnabled.checked,confirm:accessPolicy.confirm,password:!!accessPolicy.password,trusted_devices:accessPolicy.devices.length};
    case 'host.password.status': return {supported:true,enabled:!!accessPolicy.password};
    case 'host.trust.list': return accessPolicy.devices;
    case 'host.status': return host;
    case 'host.sessions': return host.peers;
    case 'host.requests': return host.requests;
    case 'host.invite.status': return host.invitation;
  }
  const busy = fail('busy','当前会话状态不允许此操作');
  const disabled = fail('disabled','请在设置中开启命令行管理');
  const missing = fail('not_found','目标不存在或已结束');
  if (!cliEnabled.checked) return disabled;
  if (sharing && closingShare) return busy;
  if (['client.connect','host.invite'].includes(cmd) && (checking || updateDialog.open || audioDialog.open)) return busy;
  switch (cmd) {
    case 'client.snapshot':
    case 'client.probe':
    case 'client.input':
    case 'client.text':
    case 'client.select':
      if(clients.get(client.id)?.watch && ['client.select','client.input','client.text'].includes(cmd))
        return fail('read_only','仅观看，不能操作对方桌面');
      return client.state==='connected' ? {worker:true,session:client.id} : fail('not_ready','远控会话未连接');
    case 'host.stop':
    case 'host.pause':
    case 'host.resume':
      hostPaused = cmd!=='host.resume';
      publishState();
      if (cmd!=='host.resume' && sharing) await endShare.onclick();
      if (!sharing) await localInfo();
      break;
    case 'host.trust.suspend':
    case 'host.trust.revoke':
    case 'host.access.settings':
      if(sharing&&!standbyIdle)return busy;
      if(cmd==='host.access.settings'){await invoke('cli_show');await window.hostAccess.open();}
      else {
        if(!accessPolicy.devices.some(d=>d.id===q.id))return missing;
        await window.hostAccess.change({kind:'device',id:q.id,action:cmd.endsWith('revoke')?'remove':'pause'});
      }
      break;
    case 'client.connect': {
      if(standbyIdle)await stopIdle();
      if (sharing) return busy;
      const {mode,ip,code} = q;
      if (typeof ip !== 'string' || !ip || !modes.includes(mode) ||
          (mode==='code' && !/^[0-9]{8}$/.test(code)) ||
          (mode==='password' && (typeof code!=='string' || !code))) return fail('invalid_args','连接参数无效');
      let id = '';
      if (mode === 'trusted') {
        const matches = (await invoke('list_devices')).filter(d => d.saved && d.trusted && !d.offline && d.ip===ip);
        if (matches.length !== 1) return fail('not_found','找不到唯一的已绑定在线设备');
        id = matches[0].id;
      }
      if (!cliEnabled.checked || sharing || checking || updateDialog.open) return busy;
      activate($('#out'));
      return {accepted:true,session:startClient({mode,ip,code:mode==='trusted' ? '' : code,id,name:''})};
    }
    case 'client.disconnect':
      if (!client.id) return missing;
      await stopClient(clients.get(client.id));
      return {accepted:true,session:client.id};
    case 'client.disconnect_all':
      if (!connecting) return missing;
      await invoke('disconnect');
      break;
    case 'host.invite': {
      if(standbyIdle)await stopIdle();
      if (hostPaused) return busy;
      if (connecting || host.requests.length || host.invitation.active || (sharing && share.hidden)) return busy;
      if (sharing && q.ip && q.ip !== host.ip) return fail('invalid_args','追加邀请必须使用当前地址');
      if (!sharing) {
        await localInfo();
        if (!cliEnabled.checked || connecting || sharing || checking || updateDialog.open) return busy;
        if (!q.ip && addresses.length !== 1) return fail('invalid_args','请用 --ip 指定本机地址');
        if (q.ip && !Array.from(addresses.options).some(o=>o.value===q.ip)) return fail('invalid_args','无此本机地址');
        if (q.ip) addresses.value = q.ip;
      }
      activate($('#in'));
      void share.onclick();
      await invoke('cli_show');
      break;
    }
    case 'host.invite.cancel':
      if (!host.invitation.active) return missing;
      await invoke('cancel_invite');
      break;
    case 'host.review':
    case 'host.reject':
      if (!host.requests.some(r=>r.id===q.id)) return missing;
      if (cmd==='host.reject') await decide(false);
      else { activate($('#in')); await invoke('cli_show'); }
      break;
    case 'host.disconnect':
      if (!host.peers.some(p=>p.id===q.id)) return missing;
      await invoke('disconnect_peer',{id:Number(q.id.split('-')[1])});
      break;
    case 'host.disconnect_all':
      if (!host.sessions) return missing;
      await endShare.onclick();
      break;
    default: return fail('invalid_args','未知命令');
  }
  return {accepted:true};
}
const cliChannel = new window.__TAURI__.core.Channel();
cliChannel.onmessage = async ({id,request}) => {
  let response;
  try { response = await cliCommand(request); }
  catch { response = fail('failed','操作失败，请检查主窗口'); }
  await invoke('cli_reply',{id,response});
};
invoke('cli_register',{channel:cliChannel}).then(publishState).catch(()=>{
  cliEnabled.checked = false;
  cliEnabled.disabled = true;
});
