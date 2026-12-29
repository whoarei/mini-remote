'use strict';

// Keep the pasted credential out of client rows, CLI state and local storage.
// A freshly parsed target never triggers a network request by itself.
(() => {
  const dialog = $('#relay'), form = dialog.querySelector('form');
  const code = $('#relay-code'), secret = $('#relay-password'), submit = $('#relay-connect');
  const target = $('#relay-target'), error = $('#relay-error');
  let parsed, revision = 0, starting = false;
  function reset() {
    ++revision;
    parsed = undefined;
    target.hidden = true;
    target.textContent = error.textContent = '';
    secret.value = '';
    secret.required = true;
    secret.placeholder = '输入被控电脑的长期密码';
    submit.disabled = true;
    submit.textContent = '连接';
  }
  function changed() {
    submit.disabled = starting || !parsed;
    submit.textContent = parsed?.saved && !secret.value ? '免码连接' : '连接';
  }
  $('#open-relay').onclick = () => {
    if (sharing && !standbyIdle) return;
    $('#toast').hidden = true;
    password.value = '';
    updateEntry();
    code.value = '';
    reset();
    dialog.showModal();
  };
  $('#relay-cancel').onclick = () => dialog.close();
  dialog.onclose = () => {
    code.value = '';
    reset();
  };
  code.oninput = async () => {
    reset();
    const ticket = revision, value = code.value.trim();
    if (!value) return;
    try {
      const result = await invoke('inspect_relay', {code:value});
      if (ticket !== revision || !dialog.open) return;
      parsed = result;
      const fingerprint = document.createElement('code');
      fingerprint.textContent = result.expected;
      target.replaceChildren('中继 '+result.address+' · 设备 ID', fingerprint);
      target.hidden = false;
      secret.required = !parsed.saved;
      if (parsed.saved) secret.placeholder = '留空使用已有可信绑定';
      changed();
    } catch (e) {
      if (ticket === revision && dialog.open) error.textContent = String(e);
    }
  };
  secret.oninput = () => { error.textContent = ''; changed(); };
  form.onsubmit = async e => {
    e.preventDefault();
    if (starting || !parsed || !dialog.open) return;
    const ticket = revision;
    starting = true;
    changed();
    try {
      if (standbyIdle) await stopIdle();
      if (ticket !== revision || !dialog.open) return;
      if (sharing) throw Error('请先结束被控或分享会话');
      if (!secret.value && !parsed.saved) return secret.focus();
      const request = {ip:parsed.ip, relay:code.value.trim(), id:parsed.id, expected:parsed.expected,
        identity:true, name:'中继 · ' + parsed.expected.slice(4,12),
        mode:secret.value ? 'password' : 'trusted', secret:secret.value};
      dialog.close();
      startClient(request);
    } catch (e) {
      if (ticket === revision) error.textContent = String(e);
    } finally {
      starting = false;
      changed();
    }
  };
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && dialog.open) dialog.close();
    if (document.hidden && $('#relay-qr').open) $('#relay-qr').close();
  });
})();
