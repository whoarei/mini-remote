'use strict';
const linuxDesktop=window.__MINI_LINUX__===true;
const platform=linuxDesktop?'linux':'windows';
let desktopState=linuxDesktop?'STARTING':'OPEN';
const $ = selector => document.querySelector(selector);
const ip = $('#ip'), list = $('#devices'), info = $('#info');
const refresh = $('#refresh'), connect = $('#connect'), empty = $('#empty');
const invoke = window.__TAURI__.core.invoke;
const appWindow = window.__TAURI__.window.getCurrentWindow();
$('#minimize').onclick = () => linuxDesktop ? appWindow.close() : appWindow.minimize();
// A platform without a tray uses its own window controls.
appWindow.isDecorated?.().then(native => { $('#minimize').hidden = native; }).catch(() => {});
const password = $('#password'), remember = $('#remember'), cancel = $('#cancel');
const modes = ['password', 'trusted'];
const key = d => d.id || d.ip;
// Keep each IP's capabilities and drafts separate. Only group discovery
// results by control ID, never by name or by an established conversation.
function deviceGroups(rows) {
  const groups = new Map();
  for (const d of rows) {
    const group = d.id && !d.sid && !d.manual && !d.offline ? d.id : d;
    if (!groups.has(group)) groups.set(group, []);
    groups.get(group).push(d);
  }
  return [...groups.values()];
}
function addressButtons(group, current, onPick) {
  const box = document.createElement('div');
  box.className = 'device-ips';
  box.setAttribute('role', 'group');
  box.setAttribute('aria-label', (current.name || '设备') + '的 IP 地址');
  for (const endpoint of group) {
    const button = document.createElement('button');
    button.type = 'button';
    button.value = button.textContent = endpoint.ip;
    button.setAttribute('aria-pressed', String(endpoint === current));
    button.onclick = () => onPick(endpoint);
    box.append(button);
  }
  return box;
}
// New listeners can answer a binding check even with no enabled grants.
// Only legacy listeners need the aggregate capability flag.
const canTryTrusted = d => !!(d?.saved && (d.trust_status || d.trusted));
// Keep only the preceding scan, per page. Never extend a grace period
// from a cached row or hide a changed address or binding.
function deviceHistory() {
  let previous = [], stamp = 0;
  return (rows, failed=false) => {
    const now = performance.now(), result = rows.slice();
    if (now - stamp < 15000) previous.forEach((d, i) => {
      if (rows.some(n => !n.offline && (n.ip === d.ip || (d.id && n.id === d.id)))) return;
      const saved = d.saved ? rows.find(n => n.offline && n.id === d.id) : null;
      if (d.saved && !saved && !failed) return;
      if (saved && result.includes(saved)) result.splice(result.indexOf(saved),1);
      result.splice(i,0,{...d,checking:true});
    });
    previous = rows.filter(d => !d.offline).map(d => ({...d}));
    stamp = now;
    return result;
  };
}
const controlHistory = deviceHistory();
let controlTarget='',controlAddress='';
let mode = 'password', selected, scanning = false, connecting = false;
let scheduled, lastSnapshot;
const tabs = [...document.querySelectorAll('nav [role=tab]')];
const disconnect = $('#disconnect');
let sharing = false;
let standbyIdle=false, accessPolicy={devices:[]}, accessBusy=false;
let hostSession, lastClientError, lastHostError, hostPaused = false;
let sessionTask;
const addresses = $('#addresses'), share = $('#share'), endShare = $('#end-share');
const hostMessage = $('#host-message'), localStatus = $('#sharing'), approval = $('#approval');
const mutualControlMessage = '不能与同一台设备互相控制，请先断开原连接';
function controlBlocked() {
  if (!sharing) return false;
  const h = hostSession;
  return !h || h.watch || h.pending || h.stopPending || h.stopping ||
    (!standbyIdle && !Array.from(h.peers.values()).some(p => p.connected));
}
function controlsHere({ip, relay}) {
  return !relay && !!hostSession && !hostSession.watch &&
    Array.from(hostSession.peers.values()).some(p => !p.relay && p.address === ip);
}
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
const helpTopics = {theme:'tray', 'settings-name':'host', 'login-enabled':'tray', 'cli-enabled':'cli-setup', 'clipboard-enabled':'share',
  'adaptive-bitrate':'quality', 'settings-access':'trust', 'audio-settings':'allow-sound', 'check-update':'update'};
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
  if ($('#relay').open || $('#relay-qr').open || document.activeElement?.closest('#relay-settings')) return openHelp('relay');
  const dialog=$('dialog[open]');
  const context={audio:'allow-sound',update:'update',diagnostics:'faq',direct:'missing',rename:'controller','device-name':'host',out:'controller',in:'host',settings:'settings',chats:'conversations','conversation-box':'conversations'};
  if (!dialog && document.activeElement?.closest('#access-policy')) return openHelp('trust');
  openHelp(context[dialog?.id || $('nav [aria-selected=true]').id] || 'top');
});
// Keep a failure link only as long as its corresponding status is visible.
new MutationObserver(()=>{
  troubleshoot.hidden=!info.textContent || troubleshoot.dataset.error!==info.textContent;
}).observe(info,{childList:true});
function showToast(message) {
  const toast = $('#toast');
  toast.textContent = message;
  clearTimeout(toastTimer);
  toast.hidden = false;
  toastTimer = setTimeout(() => { toast.hidden = true; }, 1700);
}
async function copyText(text, label) {
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    showToast(label + '已复制');
  } catch {
    showToast('无法访问剪贴板，请手动复制');
  }
}
async function stopForUpdate() {
  if (!connecting && !sharing) return;
  const task = Promise.allSettled([...(sharing ? [sessionTask] : []), ...Array.from(clients.values(), c=>c.task)]);
  await invoke('disconnect', {scope:'update'});
  let timer;
  try {
    await Promise.race([
      task,
      new Promise((_, reject) => {
        timer = setTimeout(() => reject('会话尚未结束，请稍后重试'), 10000);
      })
    ]);
  } finally { clearTimeout(timer); }
}

const versionButton = $('#version');
const adaptiveBitrate = $('#adaptive-bitrate');
userStore.ready.then(() => {
  adaptiveBitrate.checked = localStorage.getItem('adaptiveBitrate') !== 'false';
  adaptiveBitrate.disabled = false;
});
adaptiveBitrate.onchange = () => userStore.save('adaptiveBitrate', String(adaptiveBitrate.checked));

const updateFrequency = $('#update-frequency');
const dayMs = 24 * 60 * 60 * 1000;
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
    const intervalDays = Number(updateFrequency.value);
    userStore.save('updateCheck', JSON.stringify({currentVersion, lastCheck, newerVersion, intervalDays}));
  } catch { /* Keep the in-memory schedule if storage is unavailable. */ }
}

// A manual check can join a background request without blocking session controls.
function queryUpdate(startedAt = Date.now()) {
  if (!updateRequest) {
    updateRequest = invoke('check_update').then(result => {
      currentVersion = result.current;
      newerVersion = result.available ? result.latest : '';
      lastCheck = startedAt;
      saveCheck();
      showVersion();
      return result;
    }).finally(() => { updateRequest = null; });
  }
  return updateRequest;
}

function checkIfDue() {
  const interval = Number(updateFrequency.value) * dayMs;
  if (!interval || updateRequest || updateDialog.open) return;
  const now = Date.now();
  if (lastCheck <= now && now - lastCheck < interval) return;
  // Count failed automatic attempts too, so offline launches stay quiet.
  lastCheck = now;
  saveCheck();
  queryUpdate(now).catch(() => {});
}

Promise.all([window.__TAURI__.app.getVersion(), userStore.ready]).then(([version]) => {
  currentVersion = version;
  try {
    const cached = JSON.parse(localStorage.getItem('updateCheck'));
    // The frequency survives upgrades, while the last result is version-specific.
    if ([0, 1, 7, 30].includes(cached?.intervalDays))
      updateFrequency.value = String(cached.intervalDays);
    if (cached?.currentVersion === version && Number.isSafeInteger(cached.lastCheck)) {
      lastCheck = cached.lastCheck;
      if (typeof cached.newerVersion === 'string' && /^\d+\.\d+\.\d+$/.test(cached.newerVersion))
        newerVersion = cached.newerVersion;
    }
  } catch { /* Ignore a missing or damaged local cache. */ }
  updateFrequency.disabled = false;
  updateFrequency.onchange = () => {
    saveCheck();
    checkIfDue();
  };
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
    const differentService = kind !== 'deb' && accessPolicy.service === 'outdated';
    if (!available) {
      updateMessage.textContent = `当前版本 ${current} 已是最新版本。` +
        (differentService && kind === 'setup' ? '\n远控服务与当前程序版本不同。可运行同版或更高版本的安装程序，按升级助手提示同步服务。' : '');
      return;
    }
    const confirmInstall = connecting || sharing;
    const method = kind==='deb'?'将下载并校验适合本机架构的 DEB 安装包和当前版本恢复包，安装需管理员授权。':kind==='setup' ? '安装版将下载并校验安装程序，静默覆盖安装。' :
      '便携版将下载 ZIP，按文件清单更新当前目录。';
    updateMessage.textContent = `当前版本 ${current}，发现新版本 ${latest}。\n${method}完成后自动重启 mini-remote。\n如需管理员授权，会在断开前请求。` +
      (differentService ? '\n远控服务与当前程序版本不同。校验通过后将一并升级，保留原有授权。' : '') +
      (confirmInstall ? '\n下载不会断开连接，安装前会再次确认。' : '');
    dismissUpdate.textContent = '稍后';
    installUpdate.textContent = confirmInstall ? '下载更新' : '安装并重启';
    installUpdate.hidden = false;
    let prepared = false;
    let approvedSessions;
    const activeSessions = () => [
      ...clients.keys(),
      ...(hostSession ? [hostSession, ...hostSession.peers.values()] : [])
    ];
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
          approvedSessions = new Set(activeSessions());
          if (active || confirmInstall) {
            updateMessage.textContent = `版本 ${latest} 已通过校验。` +
              (active ? '安装将停止本机重连，断开全部远程连接。' : '') +
              (sharing ? '\n新版可信控制端会尝试重连。密码连接需重新输入，临时协助需再次确认。' : '') +
              '\n确定现在安装并重启 mini-remote 吗？';
            progress.hidden = true;
            dismissUpdate.disabled = installUpdate.hidden = false;
            dismissUpdate.textContent = '取消';
            installUpdate.textContent = active ? (sharing ? '更新并尝试重连' : '断开并安装') : '安装并重启';
            dismissUpdate.focus();
            return;
          }
        }
        updateMessage.textContent = '正在准备恢复文件和安装助手，请按系统提示授权。此时仍可远控。';
        await invoke('authorize_update', {version: latest});
        if (activeSessions().some(session => !approvedSessions.has(session))) {
          throw '准备期间有新连接，已保留会话，请重新确认更新';
        }
        updateMessage.textContent = '助手已就绪，正在安装更新，请勿关闭程序…';
        await stopForUpdate();
        prepared = false;
        await invoke('install_update', {version: latest});
        updateMessage.textContent = '更新包已就绪，正在重启 mini-remote…';
      } catch (e) {
        if (prepared) {
          prepared = false;
          await invoke('discard_update').catch(() => {});
        }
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
const login = $('#login-enabled');
let savingLogin = false, loginRevision = 0;
async function refreshLogin(enabled) {
  if (savingLogin) return;
  const revision = ++loginRevision;
  savingLogin = enabled !== undefined;
  login.disabled = true;
  try {
    const actual = await invoke('login_setting', {enabled});
    if (revision !== loginRevision) return;
    if (['无法设置开机自启动，请检查当前用户权限','无法读取开机自启动设置'].includes(info.textContent)) info.textContent='';
    login.checked = actual;
    login.disabled = false;
  } catch {
    if (revision !== loginRevision) return;
    if (savingLogin) {
      login.checked = !enabled;
      login.disabled = false;
      info.textContent = '无法设置开机自启动，请检查当前用户权限';
    } else info.textContent = '无法读取开机自启动设置';
  } finally {
    if (revision === loginRevision) savingLogin = false;
  }
}
login.onchange = () => refreshLogin(login.checked);
window.addEventListener('focus', () => { if (!$('#preferences').hidden) void refreshLogin(); });
function activate(tab) {
  if (tab !== $('#out') && mode === 'password') {
    password.value = '';
    updateEntry();
  }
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
  if (tab === $('#in')) {
    void localInfo();
    void window.hostAccess?.reload();
  } else window.hostAccess?.leave();
  if (tab === $('#chats')) window.devicesPage?.show();
  if (tab === $('#settings')) void refreshLogin();
}
// Approval prompts and CLI commands may switch pages temporarily.
function selectTab(tab) {
  activate(tab);
  try { userStore.save('mainTab', tab.id); } catch {}
}
function restoreTab() {
  let id;
  try { id = localStorage.getItem('mainTab'); } catch {}
  activate(tabs.find(tab => tab.id === id) || $('#chats'));
}
const zoomStep = 10;
let mainZoom = 100;
async function setMainZoom(percent, save) {
  if (percent === mainZoom || percent < 80 || percent > 150 || percent % zoomStep !== 0) return;
  try {
    // Native page zoom also updates the viewport used by the compact layouts.
    await window.__TAURI__.webview.getCurrentWebview().setZoom(percent / 100);
    mainZoom = percent;
    $('#main-zoom').textContent = percent + '%';
    $('#main-zoom').hidden = percent === 100;
    if (save) userStore.save('mainZoom', String(percent));
  } catch {
    showToast('无法调整界面缩放');
  }
}
// Apply successive keystrokes in order, even while restoring the saved scale.
let zoomReady = userStore.ready.then(() => {
  try { return setMainZoom(Number(localStorage.getItem('mainZoom')), false); } catch {}
});
document.addEventListener('keydown', e => {
  if (e.key==='F5' || (e.ctrlKey && e.key.toLowerCase()==='r')) e.preventDefault();
  if (e.altKey || e.metaKey || e.isComposing || (e.shiftKey && e.key !== '+')) return;
  if (e.ctrlKey && ['+', '=', '-', '0'].includes(e.key)) {
    e.preventDefault();
    const step = e.key === '-' ? -zoomStep : zoomStep;
    zoomReady = zoomReady.then(() => setMainZoom(e.key === '0' ? 100 : mainZoom + step, true));
    return;
  }
  const slot = e.ctrlKey && /^[1-4]$/.test(e.key) ? Number(e.key)-1 : -1;
  if (slot < 0 && e.key !== 'F5') return;
  e.preventDefault(); // never reload the WebView during a session
  if (e.repeat || $('dialog[open]') || (CSS.supports('selector(:popover-open)')&&$(':popover-open'))) return;
  if (slot >= 0) selectTab(tabs[slot]);
  else if (!$('#conversations').hidden) void window.devicesPage?.show();
  else if (!$('#controller').hidden) void scan();
  else if (!$('#host').hidden) $('#local-refresh').click();
  else if (!$('#preferences').hidden) void refreshLogin();
});
for (const tab of tabs) {
  tab.onclick = () => selectTab(tab);
  tab.onkeydown = e => {
    if (!['ArrowUp','ArrowDown','Home','End'].includes(e.key)) return;
    e.preventDefault();
    const step = e.key === 'ArrowUp' ? -1 : 1;
    const next = (tabs.indexOf(tab) + step + tabs.length) % tabs.length;
    selectTab(e.key === 'Home' ? tabs[0] : e.key === 'End' ? tabs.at(-1) : tabs[next]);
  };
}
function requestByIp() {
  return mode !== 'trusted' && ip.value.trim() && !remember.checked &&
    !password.value;
}
function updateEntry() {
  $('#connect span').textContent = requestByIp() ? '请求控制' : '连接';
}
password.oninput = () => { updateEntry(); info.textContent = ''; };
remember.onchange = updateEntry;
function updateEnrollment() {
  // Discovery reports whether *any* grant is enabled, never this device's
  // authorization. Allow an explicit password request even with a saved key.
  $('#use-trusted').hidden = !canTryTrusted(selected) || mode === 'trusted';
  $('#use-trusted').textContent = selected?.trust_paused ? '重试免码' : '可信设备';
  const supported = mode === 'password' && selected?.password && selected?.enroll_v2;
  $('.remember').hidden = !supported;
  if ($('.remember').hidden) remember.checked = false;
}
function choose(next) {
  if (controlBlocked()) return;
  if (next !== mode) remember.checked = false;
  mode = next;
  $('#confirm-forget').hidden = true;
  $('#use-password').hidden = mode === 'password';
  updateEnrollment();
  password.hidden = mode !== 'password';
  if (password.hidden) password.value = '';
  updateEntry();
  info.textContent = '';
  for (const row of list.children) row.querySelector('.select').setAttribute('aria-pressed', String(!!selected && row.dataset.key === key(selected)));
  (mode === 'trusted' ? connect : ip.value ? password : ip).focus();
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
  userStore.save('collapseOffline', String(collapsed));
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
      if (text) userStore.save(aliasKey(device), text);
      else userStore.save(aliasKey(device),null);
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
// Session events can change a row even when discovery returns the same snapshot.
const deviceRows = new Map();
const controlLabels = {connecting:'正在连接', connected:'正在控制', reconnecting:'正在重连', stopping:'正在断开'};
function groupControl(group) {
  for (const endpoint of group) {
    const control = findControl(endpoint);
    if (control) return control;
  }
}
function explainAddressChange(control) {
  // Make sure the footer's disconnect action targets this device.
  renderClients(control.id);
  info.textContent = '请先断开这台设备的当前连接，再用所选 IP 连接';
}
function updateDeviceStates() {
  for (const [row, {device, group}] of deviceRows) {
    const control = !device.offline && groupControl(group);
    for (const button of row.querySelectorAll('.device-ips button')) {
      button.setAttribute('aria-pressed', String(button.value === device.ip));
      button.classList.toggle('in-use', !!control && !control.relay && control.ip === button.value);
    }
    const trusted = canTryTrusted(device);
    const paused = trusted && device.trust_paused && !device.offline;
    const service = device.idle ? device.chat_reachable : device.control_reachable;
    const warning = device.checking ? '正在确认' : service === false ? (device.idle ? '请求服务未响应' : '远控未响应') : '';
    const state = row.querySelector('.state'), quick = row.querySelector('.quick');
    row.classList.toggle('waiting', !control && !!warning);
    row.classList.toggle('trust-paused', !control && !!paused);
    if (control) {
      state.textContent = controlLabels[control.state];
      state.removeAttribute('title');
      quick.textContent = control.state === 'connected' ? '切回' : '查看状态';
    } else {
      state.textContent = warning || (device.idle ? '在线 · 可请求控制' : device.offline ? '离线' :
        paused ? '免码已暂停' : trusted ? '已绑定' : device.password ? '长期密码' : '未绑定');
      if (trusted) state.title = '本机已保存凭据，免码权限以对方授权为准';
      if (warning) state.title = '请刷新或手动重试，检查对方服务和防火墙';
      quick.textContent = device.idle ? '请求控制' : device.offline ? '更新 IP' : paused ? '重试' :
        trusted ? '连接' : '选择';
    }
    quick.setAttribute('aria-label', quick.textContent + ' ' + (device.name || device.ip));
  }
}
function render(devices) {
  const snapshot = JSON.stringify(devices);
  if (snapshot === lastSnapshot) return;
  lastSnapshot = snapshot;
  menu.hidePopover();
  const fragment = document.createDocumentFragment();
  if (selected) {
    const matches = devices.filter(d => !!d.idle === !!selected.idle && key(d) === key(selected));
    const match = matches.find(d => d.ip === selected.ip) || matches[0];
    if (!match) {
      const idle = devices.some(d => d.idle && d.ip === selected.ip);
      selected = undefined;
      password.value = '';
      remember.checked = false;
      ip.value = '';
      choose('password');
      info.textContent = idle ? '设备在线，可重新选择并请求本次控制' : '设备已离开，请重新选择';
    } else {
      if (ip.value === selected.ip && selected.ip !== match.ip) {
        ip.value = match.ip;
        if (!connecting) info.textContent = '原 IP 本轮未发现，连接前请核对新地址';
      }
      if (selected.ip !== match.ip ||
          selected.enroll_v2 !== match.enroll_v2 || selected.password !== match.password ||
          selected.saved !== match.saved || canTryTrusted(selected) !== canTryTrusted(match) ||
          selected.trust_paused !== match.trust_paused) {
        password.value = '';
        remember.checked = false;
      }
      selected = match;
      if (mode === 'trusted' && !canTryTrusted(match)) {
        const message = info.textContent;
        choose('password');
        info.textContent = message;
      } else {
        updateEnrollment();
        updateEntry();
      }
    }
  }
  deviceRows.clear();
  const groups = deviceGroups(devices);
  for (const group of groups) {
    let device = group.includes(selected) ? selected : group[0];
    const row = $('#device').content.firstElementChild.cloneNode(true);
    row.dataset.key = key(device);
    row.classList.toggle('offline', Boolean(device.offline));
    const select = row.querySelector('.select'), quick = row.querySelector('.quick');
    select.setAttribute('aria-pressed', String(Boolean(selected && key(selected) === key(device))));
    function showEndpoint() {
      deviceRows.set(row, {device, group});
      showName(row, device);
      const os = ['windows','linux'].includes(device.os) ? device.os : 'desktop';
      row.querySelector('use').setAttribute('href', '#' + os + '-icon');
      row.querySelector('svg').setAttribute('class', os);
      row.classList.toggle('saved', canTryTrusted(device) && (!device.trust_paused || device.offline));
    }
    showEndpoint();
    row.oncontextmenu = e => {
      e.preventDefault();
      openMenu(device, row, e.clientX, e.clientY);
    };
    row.querySelector('.more').onclick = e => {
      const box = e.currentTarget.getBoundingClientRect();
      openMenu(device, row, box.left, box.bottom);
    };
    if (group.length > 1) {
      row.classList.add('multi');
      row.querySelector('.detail').hidden = true;
      row.append(addressButtons(group, device, endpoint => {
        if (controlBlocked()) return;
        device = endpoint;
        showEndpoint();
        updateDeviceStates();
        select.click();
        const control = groupControl(group);
        if (control && (control.relay || control.ip !== device.ip)) {
          explainAddressChange(control);
        }
      }));
    } else {
      row.querySelector('.detail').textContent = device.ip + (device.offline ? ' · 上次地址' : '');
    }
    row.classList.toggle('idle', !!device.idle);
    select.onclick = () => {
      if (controlBlocked()) return;
      if (!selected || key(selected) !== key(device) || selected.ip !== device.ip) {
        password.value = '';
        remember.checked = false;
      }
      if(controlAddress!==device.ip)controlTarget=controlAddress="";
      selected = device;
      ip.value = device.ip;
      const trusted = canTryTrusted(device);
      choose(trusted ? 'trusted' : 'password');
      if (trusted && device.trust_paused && !device.offline) info.textContent = '免码访问已暂停，请对方恢复后重试，也可使用长期密码';
      if (!trusted && !device.password) info.textContent = '仅填 IP 请求本次控制，需对方同意';
    };
    quick.onclick = () => {
      if (controlBlocked()) return;
      if (!device.offline && showControl(groupControl(group))) return;
      select.click();
      if (device.offline) {
        ip.focus();
        ip.select();
      } else if (device.idle) {
        password.value = '';
        updateEntry();
        $('form').requestSubmit();
      } else if (canTryTrusted(device)) $('form').requestSubmit();
    };
    select.ondblclick = () => {
      if (device.offline || controlBlocked() || showControl(groupControl(group))) return;
      if (canTryTrusted(device)) $('form').requestSubmit();
    };
    fragment.append(row);
  }
  updateDeviceStates();
  list.replaceChildren(fragment);
  showOffline();
  $('#count').textContent = String(groups.length);
  empty.hidden = devices.length > 0;
  empty.textContent = '未发现设备。两台电脑不在同一网段时，点「跨网段添加」。';
}

let rescanBindings = false;
function refreshBindings() {
  if (scanning) rescanBindings = true;
  else void scan();
}
async function scan() {
  if (scanning || controlBlocked() || document.hidden || $('#controller').hidden) return;
  // A hidden WebView can still report document.visibilityState === 'visible'.
  try {
    if (!await appWindow.isVisible() || scanning || controlBlocked() || $('#controller').hidden) return;
  } catch {
    if(!$('#controller').hidden)info.textContent='无法读取窗口状态，请重新刷新';
    return;
  }
  clearTimeout(scheduled);
  rescanBindings = false;
  scanning = refresh.disabled = true;
  refresh.setAttribute('aria-busy','true');
  try {
    const devices = await invoke('list_devices');
    if (!rescanBindings && !controlBlocked() && !$('#controller').hidden) {
      if (['查找失败，请检查网络后刷新','无法读取窗口状态，请重新刷新'].includes(info.textContent)) info.textContent='';
      render(controlHistory(devices));
    }
  } catch {
    if (!controlBlocked() && !connecting && !$('#controller').hidden) {
      info.textContent = '查找失败，请检查网络后刷新';
      troubleshoot.dataset.error=info.textContent;
      render(controlHistory([],true));
      lastSnapshot = undefined;
      empty.textContent = '未能获取局域网设备';
    }
  } finally {
    scanning = false;
    refresh.disabled = controlBlocked();
    refresh.setAttribute('aria-busy','false');
    if (!controlBlocked() && !$('#controller').hidden) scheduled = setTimeout(scan, rescanBindings ? 0 : 5000);
  }
}

ip.oninput = () => {
  controlTarget=controlAddress="";
  if (!controlBlocked() && !connecting) info.textContent = '';
  if (mode !== 'trusted' && selected) {
    selected = undefined;
    remember.checked = false;
    updateEnrollment();
    $('#use-password').hidden = mode === 'password';
    $('#use-trusted').hidden = $('#confirm-forget').hidden = true;
    for (const row of list.querySelectorAll('.select')) row.setAttribute('aria-pressed', 'false');
  }
  updateEntry();
};
$('#controller form').addEventListener('keydown', event => {
  if (event.key !== 'Escape' || controlBlocked()) return;
  if (!$('#confirm-forget').hidden) {
    $('#keep').click();
    return;
  }
  selected = undefined;
  password.value = ip.value = '';
  remember.checked = false;
  choose('password');
});
refresh.onclick = scan;
document.addEventListener('visibilitychange', () => {
  if (document.hidden) {
    password.value = '';
    updateEntry();
    window.hostAccess?.leave();
  }
  else {
    scan();
    if (!$('#host').hidden) void window.hostAccess?.reload();
  }
});
window.addEventListener('focus', scan);
$('#keep').onclick = () => { $('#confirm-forget').hidden = true; };
$('#remove').onclick = async () => {
  try {
    const device = selected;
    await invoke('forget', {id:device.id});
    userStore.save(aliasKey(device),null);
    selected = undefined;
    ip.value = '';
    choose('password');
    lastSnapshot = undefined;
    scan();
  } catch (e) { info.textContent = String(e); }
};
// Only the GUI follows the footer selection. CLI callers select by ID or IP.
const clients = new Map(), picker = $('#client-picker');
const watching = () => Array.from(clients.values()).some(c => c.watch);
let nextClient = 1;
function findControl({ip, id, expected, relay}) {
  return Array.from(clients.values()).find(c => !c.watch &&
    ((!relay && !c.relay && ip && c.ip === ip) || (id && c.binding === id) || (expected && c.expected === expected)));
}
function showControl(c) {
  if (!c) return false;
  renderClients(c.id);
  if (c.state === 'connected') {
    invoke('focus_viewer', {clientId:c.id}).catch(() => {
      if (picker.value === c.id) info.textContent = '请从任务栏切回远控窗口 · ' + c.ip;
    });
  }
  return true;
}
function renderClients(selectedId = picker.value) {
  const all = Array.from(clients.values());
  connecting = all.length > 0;
  updateDisconnectLabels();
  updateDeviceStates();
  window.hostAccess?.updateAvailability();
  publishState();
  const current = clients.get(selectedId) || all.at(-1);
  picker.replaceChildren(...all.map(c => new Option(c.id+' · '+(c.relay ? c.name : c.ip || '连接中'),c.id)));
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

async function run(c, request, fromCli) {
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
    if (line.startsWith('TARGET ')) {
      c.ip=line.slice(7);
    } else if (line === 'RETRYING') {
      c.state='reconnecting';
      c.stats='';
    } else if (line.startsWith('CONNECTED ')) {
      c.ip=line.slice(10);
      c.state='connected';
      if (request.mode==='trusted' || request.mode.startsWith('enroll')) refreshBindings();
    } else return;
    renderClients();
  };
  try {
    const result = await invoke('connect', {request, status, clientId:c.id});
    if (!fromCli && c.state === 'connecting' && result?.startsWith('existing ')) {
      showControl(clients.get(result.slice(9)));
    }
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
    refreshBindings();
  }
}
$('form').onsubmit = async e => {
  e.preventDefault();
  if (controlBlocked() || !$('#confirm-forget').hidden) return;
  const address = ip.value.trim();
  if (!address) {
    info.textContent = '请选择设备或填写 IP';
    ip.focus();
    return;
  }
  const parts = address.split('.');
  if (parts.length !== 4 || !parts.every(n => /^(0|[1-9]\d{0,2})$/.test(n) && Number(n) < 256)) {
    info.textContent = '请输入有效的 IPv4 地址';
    return;
  }
  if (controlsHere({ip:address})) {
    info.textContent = mutualControlMessage;
    return;
  }
  if (selected?.ip === address) {
    const row = [...deviceRows.values()].find(item => item.device === selected);
    const control = row && row.group.length > 1 && groupControl(row.group);
    if (control && (control.relay || control.ip !== address)) return explainAddressChange(control);
  }
  updateEnrollment();
  const ask = requestByIp();
  if (remember.checked && !password.value) {
    info.textContent = '申请成为可信设备需要输入长期密码';
    password.focus();
    return;
  }
  if (ask && (selected?.ip !== address || selected.offline) && await offerDirect(address)) return;
  const auth = ask ? 'request' : remember.checked ? 'enroll_password' : mode;
  const request = {ip:ip.value.trim(), mode:auth,
    secret:password.value, id:selected?.saved ? selected.id : '', name:selected?.name || ''};
  if(controlTarget&&request.ip===controlAddress)request.expected=controlTarget;
  else if(selected?.expected)request.expected=selected.expected;
  if(request.expected||selected?.identity)request.identity=true;
  if (auth.startsWith('enroll') && selected?.utf8_name) request.utf8Name = true;
  startClient(request);
};
function startClient(request, fromCli = false) {
  if (request.mode === 'watch' ? sharing : controlBlocked()) return null;
  if (request.mode !== 'watch' && controlsHere(request)) {
    info.textContent = mutualControlMessage;
    return null;
  }
  const existing = request.mode !== 'watch' && findControl(request);
  if (existing && fromCli) return null;
  $('#confirm-forget').hidden = true;
  password.value = '';
  remember.checked = false;
  updateEntry();
  if (showControl(existing)) return existing.id;
  lastClientError = null;
  const id='c'+nextClient++;
  const c={id,ip:request.ip,binding:request.id,expected:request.expected,
    state:'connecting',name:request.name,watch:request.mode==='watch',relay:!!request.relay};
  clients.set(id,c);
  renderClients(id);
  if (request.mode.startsWith('enroll')) info.textContent='等待对方确认可信设备申请…';
  if (request.mode === 'request') info.textContent='等待对方允许本次控制…';
  c.task=run(c,request,fromCli);
  return id;
}
