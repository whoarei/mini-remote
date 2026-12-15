'use strict';
const $ = selector => document.querySelector(selector);
const ip = $('#ip'), code = $('#code'), list = $('#devices'), info = $('#info');
const refresh = $('#refresh'), connect = $('#connect'), empty = $('#empty');
const invoke = window.__TAURI__.core.invoke;
const appWindow = window.__TAURI__.window.getCurrentWindow();
$('#minimize').onclick = () => appWindow.minimize();
$('#maximize').onclick = () => appWindow.toggleMaximize();
$('#close').onclick = () => appWindow.close();
async function updateCaption() {
  const maximized = await appWindow.isMaximized();
  const button = $('#maximize');
  button.classList.toggle('restore', maximized);
  button.title = maximized ? '还原' : '最大化';
  button.setAttribute('aria-label', button.title);
}
window.addEventListener('resize', updateCaption);
updateCaption();
const password = $('#password'), remember = $('#remember'), cancel = $('#cancel');
const modes = ['code', 'password', 'trusted'];
const key = d => d.id || (d.ip + '/' + d.index);
let mode = 'code', selected, scanning = false, connecting = false, cancelled = false;
let scheduled, lastSnapshot;

function choose(next) {
  if (connecting) return;
  mode = next;
  $('#confirm-forget').hidden = true;
  $('#forget').hidden = !selected?.saved;
  $('#use-trusted').hidden = !selected?.saved;
  $('#pair').hidden = mode !== 'code';
  password.hidden = mode !== 'password';
  if (password.hidden) password.value = '';
  if (mode !== 'code') code.value = '';
  for (const name of modes) $('#use-' + name).setAttribute('aria-pressed', String(name === mode));
  $('#address-label').textContent = mode === 'code' ? '设备 IP（可选）' : '设备 IP';
  ip.placeholder = mode === 'code' ? '留空时按配对码自动查找' : '选择设备或输入 IP';
  info.textContent = mode === 'trusted' ? '连接时将验证双方的设备密钥' :
    mode === 'password' ? '仅授权本次连接，不会添加可信设备' : '请输入被控端显示的 8 位配对码';
  for (const row of list.children) row.setAttribute('aria-pressed', String(selected && row.dataset.key === key(selected) || false));
  (mode === 'code' ? code : mode === 'trusted' ? connect : password).focus();
}
for (const name of modes) $('#use-' + name).onclick = () => choose(name);

function render(devices) {
  const snapshot = JSON.stringify(devices);
  if (snapshot === lastSnapshot) return;
  lastSnapshot = snapshot;
  const fragment = document.createDocumentFragment();
  if (selected) {
    const match = devices.find(d => key(d) === key(selected));
    if (!match) {
      selected = undefined;
      ip.value = '';
      choose('code');
      info.textContent = '设备已离开，请重新选择';
    } else {
      if (ip.value === selected.ip) ip.value = match.ip;
      selected = match;
    }
  }
  for (const device of devices) {
    const row = $('#device').content.firstElementChild.cloneNode(true);
    const trusted = device.saved && device.trusted;
    row.dataset.key = key(device);
    row.classList.toggle('saved', Boolean(trusted));
    row.classList.toggle('offline', device.offline);
    row.setAttribute('aria-pressed', String(Boolean(selected && key(selected) === key(device))));
    row.querySelector('strong').textContent = device.name || '远程电脑';
    const detail = device.index ? '配对码前缀 ' + device.index :
      device.offline ? '上次地址' : trusted ? '已绑定' : device.password ? '长期密码' : '仅限可信设备';
    row.querySelector('span').textContent = device.ip + '  ·  ' + detail;
    row.querySelector('i').textContent = device.offline ? '离线' : trusted ? '双击连接' : '选择';
    row.onclick = () => {
      if (connecting) return;
      if (!selected || key(selected) !== key(device)) {
        code.value = password.value = '';
        remember.checked = false;
      }
      selected = device;
      ip.value = device.ip;
      choose(trusted ? 'trusted' : device.password ? 'password' : 'code');
      if (!device.index && !trusted && !device.password) info.textContent = '请先在被控端生成一次性配对码';
    };
    row.ondblclick = () => {
      if (trusted && !device.offline && !connecting) $('form').requestSubmit();
    };
    fragment.append(row);
  }
  list.replaceChildren(fragment);
  $('#count').textContent = String(devices.length);
  empty.hidden = devices.length > 0;
  empty.textContent = '未发现设备，请开启远控或手动输入 IP';
}

async function scan() {
  if (scanning || connecting || document.hidden) return;
  clearTimeout(scheduled);
  scanning = refresh.disabled = true;
  refresh.setAttribute('aria-busy','true');
  try {
    const devices = await invoke('list_devices');
    if (!connecting) render(devices);
  } catch {
    if (!connecting) info.textContent = '查找失败，请刷新或手动输入 IP';
  } finally {
    scanning = false;
    refresh.disabled = connecting;
    refresh.setAttribute('aria-busy','false');
    if (!connecting) scheduled = setTimeout(scan, 5000);
  }
}

ip.oninput = () => {
  if (mode !== 'trusted' && selected) {
    selected = undefined;
    $('#forget').hidden = $('#use-trusted').hidden = $('#confirm-forget').hidden = true;
    for (const row of list.children) row.setAttribute('aria-pressed', 'false');
  }
};
refresh.onclick = scan;
document.addEventListener('visibilitychange', scan);
$('#forget').onclick = () => { $('#confirm-forget').hidden = false; };
$('#keep').onclick = () => { $('#confirm-forget').hidden = true; };
$('#remove').onclick = async () => {
  try {
    await invoke('forget', {id:selected.id});
    selected = undefined;
    ip.value = '';
    choose('code');
    lastSnapshot = undefined;
    scan();
  } catch (e) { info.textContent = String(e); }
};
cancel.onclick = () => {
  cancelled = true;
  invoke('cancel_retry');
  cancel.hidden = true;
};

function attempt(request) {
  const status = new window.__TAURI__.core.Channel();
  status.onmessage = () => {
    info.textContent = '已连接，正在远程控制中';
    cancel.hidden = true;
  };
  return invoke('connect', {request, status});
}

async function run(request) {
  let result = await attempt(request);
  let deadline;
  while (result !== 'closed' && !cancelled) {
    if (result === 'lost') deadline = Date.now() + 30000;
    cancel.hidden = false;
    info.textContent = '连接中断，正在重新查找并验证可信设备…';
    const devices = await invoke('list_devices');
    const match = devices.find(d => d.id === request.id && d.saved && d.trusted && !d.offline);
    if (match) request.ip = match.ip;
    request.retryMs = deadline - Date.now();
    if (cancelled) break;
    if (request.retryMs <= 0) throw new Error('30 秒内未能恢复连接');
    result = await attempt(request);
  }
  info.textContent = cancelled ? '已停止重连' : '会话已结束';
}

$('form').onsubmit = async e => {
  e.preventDefault();
  if (connecting) return;
  const digits = code.value.replace(/[- ]/g, '');
  if (mode === 'code' && !/^\d{8}$/.test(digits)) {
    info.textContent = '请输入 8 位数字配对码';
    return;
  }
  if (mode === 'code' && selected?.index && selected.index !== digits.slice(0,2)) {
    info.textContent = '配对码前两位与所选设备不符，请核对';
    return;
  }
  if (mode !== 'code' && !ip.value.trim()) {
    info.textContent = '请选择设备或填写 IP';
    return;
  }
  const request = {ip:ip.value.trim(), mode:mode === 'code' && remember.checked ? 'enroll' : mode,
    code:mode === 'password' ? password.value : digits, id:selected?.id || '', name:selected?.name || ''};
  connecting = true;
  cancelled = false;
  clearTimeout(scheduled);
  for (const item of document.querySelectorAll('main button:not(#cancel), main input')) item.disabled = true;
  info.textContent = request.mode === 'enroll' ? '请在被控端确认绑定这台电脑…' : '正在连接，请留意被控端的确认提示…';
  $('#confirm-forget').hidden = true;
  code.value = password.value = '';
  remember.checked = false;
  try {
    await run(request);
  } catch (err) {
    info.textContent = String(err);
  } finally {
    cancel.hidden = true;
    connecting = false;
    for (const item of document.querySelectorAll('main button, main input')) item.disabled = false;
    refresh.disabled = scanning;
    lastSnapshot = undefined;
    scan();
  }
};
scan();
