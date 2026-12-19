'use strict';

// A copied invitation is plain text. Pasting one only fills the field.
const openDirect = (() => {
  const dialog = $('#direct'), field = $('#direct-input'), save = $('#direct-save');
  const local = $('#direct-local'), copy = $('#direct-copy'), share = $('#direct-share');
  const error = $('#direct-error'), feedback = $('#direct-feedback'), rows = $('#direct-list');
  const invitation = address => 'mini-remote 直连邀请 ' + address + ' 请在「设备」页点「＋」，粘贴整条邀请，再点「添加设备」，我来确认。';
  const pending = $('#direct-wait'), prompt = $('#direct-request');
  let outgoing, incoming, awaitingConsent;
  let origin, addresses, results, priority, removing, pickedLocal, copied, revision = 0, timer, changed;

  function message(text) {
    error.textContent = text;
    field.setAttribute('aria-invalid', String(!!text));
  }
  function enable(enabled) {
    save.disabled = !enabled;
    field.disabled = !enabled;
    $('#dial').disabled = !enabled;
  }
  function note() {
    if (!local.value) share.textContent = '没有可用的私网地址，请检查网络连接。';
    else if (copied && copied !== local.value) share.textContent = '本机 IP 已切换，请重新复制邀请发给对方。';
    else if (local.length > 1) share.textContent = '有多个本机 IP，请选对方能访问的地址，再复制邀请。';
    else share.textContent = '也可以把邀请发给对方，由对方发起添加，你只需确认。';
  }
  function button(label, style, run) {
    const b = document.createElement('button');
    b.type = 'button';
    b.className = style;
    b.textContent = label;
    b.onclick = run;
    return b;
  }
  function use(device) {
    dialog.close();
    if (origin === 'control') {
      if (ip.value.trim() === device.ip && (password.value || code.value)) {
        (mode === 'password' ? password : code).focus();
        return;
      }
      controlTarget = controlAddress = '';
      ip.value = device.ip;
      selected = device;
      code.value = password.value = '';
      remember.checked = false;
      choose(device.password ? 'password' : 'code');
      if (device.idle) info.textContent = '设备已选中，可请求对方允许本次控制';
    } else {
      if ($('#conversations').hidden) activate($('#chats'));
      window.devicesPage.openPeer(device);
    }
  }
  function draw() {
    $('#direct-count').textContent = addresses.length + ' / 16';
    const fragment = document.createDocumentFragment();
    let missing = false;
    for (const address of addresses) {
      const entry = results.get(address), device = entry?.device;
      const row = document.createElement('div'), details = document.createElement('div');
      row.className = 'direct-peer';
      details.className = 'direct-details';
      const title = document.createElement('b'), detail = document.createElement('small');
      title.textContent = device?.name || address;
      title.title = title.textContent;
      details.append(title, detail);
      row.append(details);
      fragment.append(row);
      if (removing === address) {
        title.textContent = '移除 ' + address + '？';
        detail.textContent = '保留绑定和当前会话';
        row.append(button('取消', '', () => { removing = null; draw(); }),
          button('确认移除', 'direct-confirm', () => update(address)));
        continue;
      }
      const state = document.createElement('span');
      state.className = 'state';
      row.append(state);
      if (device) {
        detail.textContent = device.name ? address : '';
        state.textContent = device.index ? '待配对' : '已发现';
        row.append(button(origin === 'control' ? '选择设备' : '打开会话', 'direct-primary', () => use(device)));
      } else if (entry?.local) {
        state.classList.add('pending');
        state.textContent = '本机地址';
        detail.textContent = '请移除并添加对方的新 IP';
      } else if (entry) {
        missing = true;
        state.classList.add('pending');
        state.textContent = '未响应';
        detail.textContent = entry.source ? '请确认对方已打开软件' : '请检查本机网络和路由';
        row.append(button('重新添加', 'direct-primary', () => add(address)));
      } else {
        state.classList.add('checking');
        state.textContent = '检测中…';
      }
      const remove = button('', 'direct-remove', () => { removing = address; draw(); });
      remove.setAttribute('aria-label', '移除 ' + address);
      remove.title = '移除 ' + address;
      remove.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7"/></svg>';
      row.append(remove);
    }
    rows.replaceChildren(fragment);
    $('#direct-help').hidden = !missing;
  }
  async function check() {
    clearTimeout(timer);
    const ticket = ++revision;
    if (!dialog.open || !addresses.length) return;
    try {
      const report = await invoke('direct_status');
      if (ticket !== revision || !dialog.open) return;
      const next = new Map(report.map(item => [item.ip,item]));
      const route = next.get(priority) || (report.length === 1 && report[0]);
      if (!pickedLocal && route?.source && [...local.options].some(o => o.value === route.source) && local.value !== route.source) {
        local.value = route.source;
        note();
      }
      if (JSON.stringify([...results]) !== JSON.stringify([...next])) {
        results = next;
        draw();
      }
      const missing = report.some(d=>!d.device&&!d.local);
      if (missing) feedback.textContent = '每 5 秒检查在线状态';
      else if (feedback.textContent !== '对方已同意添加') feedback.textContent = '';
    } catch {
      if (ticket !== revision || !dialog.open) return;
      feedback.textContent = '检测失败，稍后重试';
    }
    timer = setTimeout(check, 5000);
  }
  async function update(remove, failure='', confirmed=false) {
    const ticket = ++revision;
    clearTimeout(timer);
    enable(false);
    rows.inert = true;
    try {
      const saved = await invoke('direct_peers',{remove:remove||null});
      if (ticket !== revision || !dialog.open) return;
      changed = true;
      removing = null;
      if (remove) priority = null;
      addresses = saved.sort((a,b)=>Number(b===priority)-Number(a===priority));
      if (remove) results.delete(remove);
      else if (!failure) results.delete(priority);
      feedback.textContent = remove ? '已移除' : failure ? '' : confirmed ? '对方已同意添加' : '已添加';
      message(failure);
      draw();
      rows.scrollTop = 0;
    } catch (e) {
      if (ticket === revision) message(String(e));
    } finally {
      if (ticket === revision && dialog.open) {
        enable(true);
        rows.inert = false;
        field.focus();
        void check();
      }
    }
  }
  const reply = request => invoke('chat_action',{request}).catch(()=>{});
  function cancelRequest() {
    if (!outgoing) return;
    const sid = outgoing;
    outgoing = null;
    pending.hidden = true;
    void reply({op:'close',sid});
    if (dialog.open) void update(null,'已取消添加请求');
  }
  async function add(value) {
    if (outgoing) return;
    if (!value) { message('请输入对方的私网 IPv4 地址或粘贴邀请'); field.focus(); return; }
    ++revision;
    clearTimeout(timer);
    const sid = outgoing = 'd-'+crypto.randomUUID();
    awaitingConsent = false;
    feedback.textContent = '';
    enable(false);
    rows.inert = true;
    message('');
    pending.hidden = false;
    pending.querySelector('span').textContent = '正在检查地址…';
    try { await window.devicesPage.sendDirect(sid,value); }
    catch (e) {
      if (outgoing !== sid) return;
      outgoing = null;
      pending.hidden = true;
      await update(null,String(e));
    }
  }
  function decide(allow, busy=false) {
    if (!incoming) return;
    const {sid,timer,available,until} = incoming;
    incoming = null;
    clearTimeout(timer);
    prompt.close();
    allow = allow && !document.hidden && available() && performance.now()<until;
    void reply({op:'direct_reply',sid,allow,busy});
  }
  open.event = async (e, available) => {
    if (e.t==='direct_progress' && e.sid===outgoing) {
      priority = e.ip;
      awaitingConsent = e.waiting;
      pending.querySelector('span').textContent = e.ip + (e.waiting?' · 等待对方确认（最多 45 秒）':' · 正在添加…');
    } else if (e.t==='direct_result' && e.sid===outgoing) {
      outgoing = null;
      pending.hidden = true;
      if (!e.error) field.value='';
      await update(null,e.error,awaitingConsent);
    } else if (e.t==='direct_request') {
      const busy = () => outgoing || !available() || document.querySelector('dialog[open]:not(#direct)');
      if (incoming || busy()) return reply({op:'direct_reply',sid:e.sid,allow:false,busy:true});
      incoming = {sid:e.sid,available,until:performance.now()+45000,timer:setTimeout(()=>decide(false),45000)};
      try { await invoke('show_control_request'); }
      catch { if(incoming?.sid===e.sid)decide(false,true); return; }
      if (incoming?.sid!==e.sid) return;
      if (busy()) return decide(false,true);
      $('#direct-from').textContent = e.name+' · '+e.ip;
      $('#direct-identity').textContent = (e.verified?'身份已核验':'身份未核验')+' · '+e.peer.slice(0,16);
      prompt.showModal();
      $('#direct-deny').focus();
    } else if (e.t==='direct_end') {
      if (incoming?.sid===e.sid) {
        clearTimeout(incoming.timer);
        incoming = null;
        prompt.close();
      }
      if (e.accepted) {
        if (dialog.open && !outgoing) { priority=e.ip; await update(); }
        else if (!$('#conversations').hidden) void window.devicesPage.show();
        else if (!$('#controller').hidden) refreshBindings();
        showToast('已添加直连设备 '+e.ip);
      }
    }
  };
  $('#direct-allow').onclick = () => decide(true);
  $('#direct-deny').onclick = prompt.oncancel = () => decide(false);
  document.addEventListener('visibilitychange',()=>{if(document.hidden&&prompt.open)decide(false)});
  $('#direct-stop').onclick = cancelRequest;
  async function open(from, preset='') {
    if (dialog.open) return;
    const ticket = ++revision;
    origin = from;
    priority = preset;
    removing = null;
    changed = pickedLocal = false;
    copied = '';
    addresses = [];
    results = new Map();
    rows.inert = false;
    field.value = preset;
    $('#direct-title').textContent = from === 'settings' ? '直连设备' : '添加设备';
    $('#direct-once').hidden = from !== 'chat';
    feedback.textContent = '';
    share.textContent = '正在读取本机地址…';
    local.replaceChildren();
    copy.disabled = true;
    enable(false);
    message('');
    draw();
    dialog.showModal();
    try {
      const [saved,desktop] = await Promise.all([invoke('direct_peers',{remove:null}),invoke('local_desktop')]);
      if (ticket !== revision || !dialog.open) return;
      addresses = saved;
      for (const a of desktop.addresses.filter(a=>!a.startsWith('169.254.'))) local.add(new Option(a,a));
      if (!local.length) local.add(new Option('暂无地址',''));
      local.disabled = local.length <= 1;
      copy.disabled = !local.value;
      note();
      enable(true);
      field.focus();
      field.select();
      draw();
      void check();
    } catch {
      if (ticket === revision) message('无法读取地址，请关闭后重试。');
    }
  }
  field.oninput = () => {
    message('');
    const text = field.value.trim().replace(/\s+/g,' ');
    const address = text.match(/^mini-remote 直连邀请 ([\d.]+) /)?.[1];
    if (address) field.value = address;
  };
  local.onchange = () => { pickedLocal = true; note(); };
  copy.onclick = async () => {
    const address = local.value;
    try {
      await navigator.clipboard.writeText(invitation(address));
      copied = address;
      if (address === local.value) share.textContent = '已复制包含 ' + address + ' 的邀请，请发给对方。';
      else note();
    } catch { share.textContent = '复制失败，请手动把上方的 IP 发给对方。'; }
  };
  $('#direct form').onsubmit = e => { e.preventDefault(); void add(field.value.trim()); };
  $('#direct-cancel').onclick = () => dialog.close();
  $('#dial').onclick = async () => {
    const address = field.value.trim();
    if (!/^(?:\d{1,3}\.){3}\d{1,3}$/.test(address) || address.split('.').some(n=>+n>255)) {
      message('请输入一台设备的 IPv4 地址'); return;
    }
    const needs = await invoke('needs_direct',{ip:address}).catch(()=>false);
    if (!dialog.open || field.value.trim() !== address) return;
    if (needs) { message('这台设备在其他网段，请点「添加设备」发送请求。'); return; }
    use({ip:address,name:address,manual:true});
  };
  $('#manual-control').onclick = () => {
    dialog.close();
    activate($('#out'));
    code.focus();
  };
  dialog.onclose = () => {
    cancelRequest();
    ++revision;
    clearTimeout(timer);
    if (changed) {
      if (!$('#conversations').hidden) void window.devicesPage.show();
      if (!$('#controller').hidden) refreshBindings();
    }
  };
  $('#edit-direct').onclick = () => open('settings');
  $('#connect-direct').onclick = () => open('control',addressEntry()?code.value.trim():ip.value.trim());
  return open;
})();

async function offerDirect(address) {
  const needs = await invoke('needs_direct',{ip:address}).catch(()=>false);
  if ($('#controller').hidden || ip.value.trim() !== address) return true;
  if (!needs) return false;
  await openDirect('control',address);
  return true;
}
