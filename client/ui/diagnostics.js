'use strict';

// Collect only enums, counts and flags. Rust generates the shareable text
// from those fields and known local event codes, never from UI strings.
window.runtimeDiagnostics = (() => {
  const dialog = $('#diagnostics');
  const refresh = $('#diag-refresh'), copy = $('#diag-copy'), note = $('#diag-info');
  let revision = 0, summary = '';

  function read() {
    const host = hostSnapshot();
    return invoke('diagnostics', {state: {
      receiver:window.devicesPage?.receiver || 'starting',
      host:host.state, clients:clients.size, peers:host.sessions,
      paused:host.paused, policy_readable:accessPolicy.readable !== false,
      retry_seconds:window.hostAccess.retrySeconds()
    }});
  }

  function row(label, value, event = false, warning = false) {
    const line = document.createElement('div');
    const name = document.createElement(event ? 'time' : 'span');
    const detail = document.createElement(event ? 'span' : 'strong');
    name.textContent = label;
    detail.textContent = value;
    if (warning) detail.className = 'warning';
    line.append(name,detail);
    return line;
  }

  async function check() {
    const ticket = ++revision;
    summary = '';
    copy.disabled = refresh.disabled = true;
    note.className = '';
    note.textContent = '正在检查本机状态…';
    $('#diag-checks').replaceChildren();
    $('#diag-events').replaceChildren();
    try {
      const report = await read();
      if (!dialog.open || ticket !== revision) return;
      $('#diag-checks').replaceChildren(...report.checks.map(c=>row(c.label,c.value,false,c.warning)));
      $('#diag-events').replaceChildren(...report.events.map(e=>row(e.age,e.message,true)));
      if (!report.events.length) $('#diag-events').textContent = '暂无可用记录';
      summary = report.summary;
      copy.disabled = false;
      note.textContent = '摘要不含设备名、IP、配对码、密码或会话内容。';
    } catch {
      if (dialog.open && ticket === revision) {
        note.className = 'warning';
        note.textContent = '诊断暂时不可用，请重新检查。';
      }
    } finally {
      if (ticket === revision) refresh.disabled = false;
    }
  }

  $('#diagnose').onclick = () => {
    dialog.showModal();
    void check();
  };
  refresh.onclick = check;
  copy.onclick = async () => {
    const ticket = revision;
    if (!summary) return;
    try {
      await navigator.clipboard.writeText(summary);
      if (ticket === revision) note.textContent = '诊断摘要已复制';
    } catch {
      if (ticket === revision) note.textContent = '无法访问剪贴板，请稍后重试';
    }
  };
  $('#diag-close').onclick = () => dialog.close();
  dialog.onclose = () => {
    if (!dialog.open) { ++revision; summary = ''; }
  };
  return {read};
})();
