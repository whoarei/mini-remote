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
let scanning = false, connecting = false, scheduled, selected, lastSnapshot;

function highlight() {
  for (const row of list.children) {
    const active = row.dataset.key === selected;
    row.setAttribute('aria-pressed', String(active));
    row.querySelector('i').textContent = active ? '已选择' : '选择';
  }
}

function render(devices) {
  const snapshot = JSON.stringify(devices);
  if (snapshot === lastSnapshot) return;
  lastSnapshot = snapshot;
  const fragment = document.createDocumentFragment();
  let stillHere = false;
  for (const device of devices) {
    const row = $('#device').content.firstElementChild.cloneNode(true);
    row.dataset.key = device.ip + '/' + device.index;
    row.querySelector('strong').textContent = device.name || '远程电脑';
    row.querySelector('span').textContent = device.ip + '  ·  配对码前缀 ' + device.index;
    if (row.dataset.key === selected) stillHere = true;
    row.onclick = () => {
      if (connecting) return;
      const deselect = selected === row.dataset.key;
      selected = deselect ? undefined : row.dataset.key;
      ip.value = deselect ? '' : device.ip;
      highlight();
      info.textContent = deselect ? '已恢复按配对码查找' : '请输入这台电脑上显示的完整配对码';
      code.focus();
    };
    fragment.append(row);
  }
  if (selected && !stillHere) {
    selected = undefined;
    ip.value = '';
    info.textContent = '所选设备已离开配对列表，请重新选择或手动输入 IP';
  }
  list.replaceChildren(fragment);
  highlight();
  $('#count').textContent = String(devices.length);
  empty.hidden = devices.length > 0;
  empty.textContent = '未发现设备，请在对方电脑点击「开启远控」';
}

async function scan() {
  if (scanning || connecting || document.hidden) return;
  clearTimeout(scheduled);
  scanning = true;
  refresh.disabled = true;
  refresh.setAttribute('aria-busy','true');
  try {
    const devices = await invoke('list_devices');
    if (!connecting) render(devices);
  } catch {
    if (!connecting) {
      render([]);
      lastSnapshot = undefined;
      empty.textContent = '查找失败，请刷新或手动输入 IP';
    }
  } finally {
    scanning = false;
    refresh.disabled = connecting;
    refresh.setAttribute('aria-busy','false');
    if (!connecting) scheduled = setTimeout(scan, 5000);
  }
}

ip.oninput = () => { selected = undefined; highlight(); };
refresh.onclick = scan;
document.addEventListener('visibilitychange', scan);
$('form').onsubmit = async e => {
  e.preventDefault();
  if (connecting) return;
  const digits = code.value.replace(/[- ]/g, '');
  if (!/^\d{8}$/.test(digits)) {
    info.textContent = '请输入 8 位数字配对码';
    return;
  }
  if (selected && !selected.endsWith('/' + digits.slice(0,2))) {
    info.textContent = '配对码前两位与所选设备不符，请核对';
    return;
  }
  const address = ip.value.trim();
  connecting = true;
  clearTimeout(scheduled);
  refresh.disabled = connect.disabled = code.disabled = ip.disabled = true;
  for (const row of list.children) row.disabled = true;
  info.textContent = '正在连接…';
  code.value = '';
  try {
    await invoke('connect', {code: digits, ip: address});
    info.textContent = '会话已结束';
  } catch (err) {
    info.textContent = String(err);
  } finally {
    if (selected) ip.value = '';
    selected = undefined;
    connecting = false;
    refresh.disabled = scanning;
    connect.disabled = code.disabled = ip.disabled = false;
    list.replaceChildren();
    lastSnapshot = undefined;
    $('#count').textContent = '';
    empty.hidden = false;
    empty.textContent = '正在查找局域网设备…';
    code.focus();
    scan();
  }
};
scan();
