"""Invoke through test-access.sh in a private network namespace."""
import json
import os
from pathlib import Path
import runpy
import socket
import subprocess
import sys
import time
from io import BytesIO
from unittest.mock import patch
from cli_test import attach
from desktop_test import Desktop

root = Path(os.environ['XDG_CONFIG_HOME'])
assert (root / 'check').is_file() and os.environ['DISPLAY'] != ':0'
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
m = runpy.run_path('host/mini-remote.py', run_name='test_access')
gtk, glib = m['Gtk'], m['GLib']
ctx = glib.MainContext.default()
m['access_settings'].HOST = root / 'mini-host'
app = m['Pairing']()
app.set_application_id('com.mini.Remote.AccessTest')
assert app.register()
app.activate()
change = Desktop(app).change


def wait(condition, timeout=8):
    start = time.monotonic()
    while not condition():
        if time.monotonic()-start > timeout:
            raise AssertionError((app.hint.get_text(), app.child and app.child.poll()))
        ctx.iteration(False)
        time.sleep(.005)


def send(method, value=''):
    client.stdin.write(method+' '+value+'\n')
    client.stdin.flush()


def ready():
    wait(lambda: app.child is not None and app.code.get_text() == '等待连接')


def listening():
    # Don't start an authentication attempt just to check the socket.
    return bool(subprocess.check_output(['ss', '-Hlnt', 'sport = :47321']).strip())


def check_presence_only():
    assert app.presence is not None and app.presence.poll() is None and not app.child
    def accepting_chat():
        with socket.socket() as probe:
            probe.settimeout(.2)
            return probe.connect_ex(('192.168.88.1', 47322)) == 0
    if app.locked:
        assert not accepting_chat()
    else:
        wait(accepting_chat)
    # In the isolated namespace the control port must still be free.
    with socket.socket() as probe:
        probe.settimeout(1)
        assert probe.connect_ex(('192.168.88.1', 47321)) != 0


def controls(container):
    for w in container.get_children():
        yield w
        if isinstance(w, gtk.Container):
            yield from controls(w)


def rename_device(name):
    app.edit_name.clicked()
    entry = next(w for w in controls(app.name_dialog) if isinstance(w, gtk.Entry))
    entry.set_text(name)
    app.name_dialog.response(gtk.ResponseType.OK)
    assert app.name_dialog is None
    expected = name.strip() or app.hostname
    assert app.machine.get_text() == cli('status')['device'] == expected
    assert m['access_settings'].helper('--local-desktop')['name'] == expected


def broadcast():
    send('scan')
    return client.stdout.readline().strip()


def set_password():
    assert app.pages.get_visible_child_name() == 'access'
    assert not any(isinstance(w, gtk.Dialog) and w.get_visible() for w in gtk.Window.list_toplevels())
    items = list(controls(app.access_page))
    toggle = next(w for w in items if isinstance(w, gtk.CheckButton) and w.get_label() == '允许长期密码连接')
    field = next(w for w in items if isinstance(w, gtk.Entry))
    assert not field.get_parent().get_visible()
    toggle.set_active(True)
    assert field.get_parent().get_visible()
    field.set_text('unused')
    toggle.set_active(False)
    assert not field.get_parent().get_visible() and field.get_text() == ''
    toggle.set_active(True)
    save = next(w for w in items if isinstance(w, gtk.Button) and w.get_label() == '保存')
    field.set_text('123')
    save.clicked()
    assert app.editing and not app.settings.data.get('password')
    field.set_text('long-password-for-test')
    assert not any(isinstance(w, gtk.CheckButton) and w.get_label() == '每次连接均需在本机确认' for w in items)
    save.clicked()
    assert app.pages.get_visible_child_name() == 'settings' and not app.editing
    assert not app.access_page


client = subprocess.Popen([root/'check'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
try:
    assert m['access_settings'].helper('--nearby') == []
    check_presence_only()
    cli = attach(m, app, wait)
    assert cli('status')['management']
    initial = app.machine.get_text()
    assert '的' in initial and initial == cli('status')['device']
    assert (root / 'mini-remote/device-name').read_text(encoding='utf-8') == initial
    assert m['access_settings'].helper('--local-desktop')['name'] == initial
    wait(lambda: broadcast() == f'true||{initial}', timeout=12)
    suggestion = m['access_settings'].helper('--suggest-device-name', [initial])
    assert '的' in suggestion and suggestion != initial
    rename_device(suggestion)
    assert 'error' in m['access_settings'].helper('--save-device-name', 'bad\nname')
    wait(lambda: broadcast() == f'true||{suggestion}', timeout=12)
    app.cli_enabled.set_active(False)
    assert not cli('status')['management']
    assert cli('host', 'invite', expected=1)['error'] == 'disabled'
    assert cli('host', 'interfaces') == ['192.168.88.1']
    doctor = cli('doctor', 'host')
    assert doctor['lan']
    contract = json.loads(Path(__file__).with_name('ui-contract.json').read_text(encoding='utf-8'))
    report = doctor['diagnostics']
    assert report['schema'] == contract['diagnosis']['schema']
    assert sorted(report['state']) == contract['healthKeys']
    assert [c['label'] for c in report['checks']] == [c['label'] for c in contract['diagnosis']['checks']]
    assert not any(v in json.dumps(report) for v in ('192.168.88.1', 'long-password-for-test', str(root)))
    assert cli('host', 'displays')[0]['id'] == 1
    assert cli('host', 'capabilities')['displays'] == 1
    assert not cli('host', 'password', 'status')['enabled']
    assert cli('host', 'stats') == []
    assert cli('devices') == []
    app.cli_enabled.set_active(True)
    assert cli('client', 'connect', '192.168.88.2', '--trusted', expected=1)['error'] == 'not_found'
    events = root / 'watch.jsonl'
    with events.open('w') as output:
        watcher = subprocess.Popen([os.environ['LAB_CLI'], 'host', 'watch', '--json'], stdout=output)
        try:
            wait(lambda: 'snapshot' in events.read_text())
            assert cli('host', 'invite')['accepted']
            wait(lambda: app.until)
            wait(lambda: 'host.invitation_created' in events.read_text())
            original = app.current_code()
            # Discovery must never consume the five attempts or open a session.
            for _ in range(6):
                with socket.create_connection(('192.168.88.1', 47321), timeout=2) as probe:
                    probe.sendall(b'?')
                    probe.shutdown(socket.SHUT_WR)
                    answer = probe.makefile('rb')
                    assert answer.read(4) == b'MRP1'
                    size = int.from_bytes(answer.read(2), 'big')
                    fields = json.loads(answer.read(size))
                    assert fields['index'] == original[:2] and fields['probe'] == '1'
                    assert original not in str(fields)
                    answer.close()
            assert app.current_code() == original and not app.members
            rename_device('书房 PC-2')
            wait(lambda: broadcast() == f'false|{original[:2]}|书房 PC-2', timeout=12)
            assert app.current_code() == original
            rename_device('')
            assert cli('host', 'invite', 'status')['active']
            assert app.current_code() not in str(cli('status')) + events.read_text()
            assert cli('host', 'invite', 'cancel')['accepted']
            wait(lambda: app.child is None)
            wait(lambda: 'host.invitation_ended' in events.read_text())
        finally:
            watcher.terminate()
            watcher.wait(3)
    check_presence_only()
    app.action.clicked()
    wait(lambda: app.until)
    pending = app.child
    app.minimize_button.clicked()
    app.show_item.activate()
    assert app.current_code() and app.child is pending
    app.close()
    wait(lambda: app.child is None)
    assert pending.poll() is not None and not app.until
    check_presence_only()
    app.show_item.activate()
    app.settings_tab.clicked()
    access = next(w for w in controls(app.preferences)
                  if isinstance(w, gtk.Button) and w.get_label() == '管理权限')
    access.clicked()
    set_password()
    ready()
    assert cli('host', 'password', 'status')['enabled']
    assert not cli('host', 'access', 'status')['confirm']
    assert cli('host', 'stop')['accepted']
    wait(lambda: not app.child)
    app.maintain()
    check_presence_only()
    with socket.socket() as conflict:
        conflict.bind(('192.168.88.1',47321))
        conflict.listen()
        assert cli('host', 'resume')['accepted']
        wait(lambda: app.recovery.get_visible() and app.child is None)
        busy = cli('doctor')['diagnostics']
        assert any(e['code']=='listen_failed' and '47321' in e['message'] for e in busy['events'])
        app.maintain()
        assert not app.child
    app.host_retry.clicked()
    ready()
    assert not app.recovery.get_visible()
    # Only kill the isolated fixture's own worker. Verify automatic recovery
    # separately from the explicit retry above.
    crashed = app.child
    crashed.kill()
    wait(lambda: app.child is None and app.recovery.get_visible())
    ready()
    assert app.child is not crashed and not app.recovery.get_visible()
    chat = app.chat.child
    chat.kill()
    wait(lambda: app.chat.child is not chat and app.chat.receiver == 'ready')
    assert app.child and not app.stopping
    listener = app.child
    # A delayed launcher-close message must not shut down persistent access.
    listener.stdin.write(b'CLOSE_WINDOW\n')
    app.host_tab.clicked()
    app.settings_tab.clicked()
    assert app.child is listener and not app.stopping
    access.clicked()
    wait(lambda: app.access_page is not None)
    next(w for w in controls(app.access_page) if isinstance(w, gtk.Button) and w.get_label() == '取消').clicked()
    ready()
    listener = app.child
    app.remote_tab.clicked()
    wait(lambda: app.refresh.get_sensitive())
    assert '跨网段添加' in app.peers.get_children()[0].get_text()
    assert app.child is listener and listener.poll() is None
    app.host_tab.clicked()
    assert 'long-password-for-test' not in app.settings.path.read_text()
    assert app.settings.path.stat().st_mode & 0o777 == 0o600
    send('password', 'wrong-password-for-test')
    assert client.stdout.readline().strip() == 'false'
    assert not app.peer_ip
    time.sleep(1.1)
    send('password', 'long-password-for-test')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.peer_ip)
    assert app.method == 'password' and not app.settings.data['devices']
    assert cli('host', 'sessions')[0]['auth'] == 'password'
    assert cli('host', 'disconnect', '--all')['accepted']
    ready()
    # Temporary consent must never create a binding, even when the caller asked.
    for source in ('password', 'code'):
        credential = 'long-password-for-test'
        if source == 'code':
            assert cli('host', 'invite', '--ip', '192.168.88.1')['accepted']
            wait(lambda: app.until)
            credential = app.code.get_text().replace('-', '')
        send(source+'-bind', credential)
        wait(lambda: app.prompt)
        assert app.prompt.get_widget_for_response(gtk.ResponseType.APPLY)
        app.prompt.response(gtk.ResponseType.APPLY)
        assert client.stdout.readline().strip() == 'once'
        wait(lambda: app.peer_ip)
        assert app.method == source and not app.settings.data['devices']
        app.stop()
        ready()
    send('password-bind', 'long-password-for-test')
    wait(lambda: app.prompt)
    app.prompt.response(gtk.ResponseType.CANCEL)
    assert client.stdout.readline().strip() == 'denied'
    assert not app.settings.data['devices']
    ready()
    # A failed local commit rejects a binding and leaves the listener intact.
    time.sleep(1.1)
    send('password-bind', 'long-password-for-test')
    wait(lambda: app.prompt)
    with patch.object(app.settings, 'save', side_effect=OSError('read-only profile')):
        app.prompt.response(gtk.ResponseType.OK)
        wait(lambda: not app.request_info)
        assert client.stdout.readline().strip() == 'denied'
    assert not app.settings.data['devices'] and not app.peer_ip
    ready()
    previous = 'ab' * 32
    app.settings.save(dict(app.settings.data, trust=False, devices={previous:'OLD-PC'}))
    # Third password authentication on this listener has a two-second backoff.
    time.sleep(2.1)
    send('password-bind', 'long-password-for-test')
    wait(lambda: app.prompt)
    app.prompt.response(gtk.ResponseType.OK)
    assert not app.settings.data.get('trust')
    wait(lambda: app.peer_ip)
    assert client.stdout.readline().strip() == 'trusted'
    assert app.settings.data['devices'][app.method] == '书房 水獭'
    assert previous in app.settings.data['blocked']
    app.stop()
    ready()
    for grant in cli('host', 'trust', 'list'):
        assert cli('host', 'trust', 'revoke', grant['id'])['accepted']
        ready()
    assert not app.settings.data['devices']
    assert cli('host', 'invite', '--ip', '192.168.88.1')['accepted']
    wait(lambda: app.until)
    send('bind', app.code.get_text().replace('-', ''))
    wait(lambda: app.prompt)
    assert not app.prompt.get_widget_for_response(gtk.ResponseType.APPLY)
    request = cli('host', 'requests')[0]['id']
    status = cli('doctor')['diagnostics']
    assert status['state']['host']=='pending'
    assert request not in json.dumps(status) and 'WORK-PC' not in json.dumps(status)
    assert cli('host', 'review', request)['accepted']
    assert cli('host', 'reject', 'r0', expected=1)['error'] == 'not_found'
    assert not app.peer_ip
    app.prompt.response(gtk.ResponseType.OK)
    wait(lambda: app.peer_ip)
    assert client.stdout.readline().strip() == 'true'
    key = app.method
    assert app.settings.data['devices'][key] == 'WORK-PC'
    trust = cli('host', 'trust', 'list')
    assert len(trust)==1 and key not in str(trust) and not trust[0]['suspended']
    assert cli('host', 'trust', 'revoke', trust[0]['id'], expected=1)['error']=='busy'
    send('other-key')
    other_key = client.stdout.readline().strip()
    app.settings.save(dict(app.settings.data, devices={key:'WORK-PC', other_key:'SECOND-PC'}))
    app.stop()
    ready()
    # A confirmed lock without a matching Unlock signal. The same worker
    # remains usable for both manual trusted login and authenticated retry.
    app.lock(app.proxy, None, 'Lock', None)
    wait(lambda: not listening())
    assert not app.can_listen() and not app.chat.child
    change(Locked=True)
    wait(listening)
    assert not cli('doctor')['unlocked'] and app.can_listen()
    assert cli('host', 'invite', expected=1)['error']=='busy'
    send('password-bind', 'long-password-for-test')
    assert client.stdout.readline().strip() == 'denied'
    assert not app.prompt and not app.request_info
    send('retry')
    assert client.stdout.readline().strip() == 'false'
    send('login')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.peer_ip)
    assert app.method == key
    assert app.locked and app.can_listen()
    # The WebRTC stub cannot reach CONNECTED. Inject only the worker's
    # post-CONNECTED retry event, never infer a retry from another peer.
    app.read(BytesIO(f'RETRY_ALLOWED {key}\n'.encode()), None, app.child)
    ready()
    send('retry')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.peer_ip)
    assert app.method == key
    # The legacy Noise exchange can succeed, but its grant is already in use.
    # A different grant on the very same IP can still join during the lock.
    send('login')
    assert client.stdout.readline().strip() == 'true'
    send('other-login')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: len(app.members) == 2)
    assert [member[1] for member in app.members.values()] == [key, other_key]
    assert app.bar.end_all.get_label() == '断开全部'
    worker = app.child
    first, second = app.members
    sessions = cli('host', 'sessions')
    assert len(sessions) == 2 and sessions[0]['id'] != sessions[1]['id']
    assert key not in str(sessions)
    assert cli('host', 'disconnect', sessions[0]['id'])['accepted']
    assert key in app.settings.data['blocked'] and not app.stopping
    assert app.child is worker and app.bar.rows[second][2].get_sensitive()
    send('login')
    assert client.stdout.readline().strip() == 'false'
    app.disconnect()
    ready()
    app.settings.save(dict(app.settings.data, devices={key:'WORK-PC'}, blocked=[key]))
    send('login')
    assert client.stdout.readline().strip() == 'false'
    change(Locked=False)
    wait(lambda: app.chat.receiver == 'ready')
    chat_source = app.chat.read_source
    app.lock(None, None, 'Lock', None)
    wait(lambda: not listening())
    assert app.chat.read_source is None and ctx.find_source_by_id(chat_source) is None
    change(Active=True)  # unrelated property, lock still pending
    assert not cli('doctor')['unlocked']
    change(LockedHint=True)
    wait(listening)
    app.lock(None, None, 'Unlock', None)
    assert app.locked and not cli('doctor')['unlocked']
    app.maintain()
    assert app.can_listen() and listening() and not app.chat.child
    send('login')  # The trusted device was explicitly suspended above.
    assert client.stdout.readline().strip() == 'false'
    send('password', 'long-password-for-test')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.method == 'password')
    assert not app.prompt
    previous_worker = app.child
    app.stop()
    wait(lambda: app.child and app.child is not previous_worker)
    ready()
    assert app.locked and listening() and not app.chat.child
    change(LockedHint=False)
    ready()
    wait(lambda: app.chat.receiver=='ready')
    # A legacy confirmation setting no longer changes authentication.
    app.settings.save(dict(app.settings.data, confirm=True))
    app.stop()
    ready()
    send('password', 'long-password-for-test')
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.peer_ip)
    assert app.method == 'password' and not app.prompt
    app.stop()
    ready()
    # The original failure: logind requests a lock, but local authentication
    # only changes properties. Both independent lock indicators must clear.
    app.lock(None, None, 'Lock', None)
    change(Locked=True)
    change(LockedHint=True)
    change(LockedHint=False)
    assert app.locked and app.can_listen() and not app.chat.child
    # Fail the automatic listener once. A retry only clears the warning
    # when the helper has actually bound the port.
    with socket.socket() as conflict:
        conflict.bind(('0.0.0.0', 47322))
        conflict.listen()
        change(Locked=False)
        wait(lambda: '47322' in app.chat.hint.get_text())
    app.chat.send('listen', on=True)
    wait(lambda: '47322' not in app.chat.hint.get_text())
    restored = cli('doctor')['diagnostics']
    assert restored['state']['receiver'] == 'ready'
    assert 'receiver_failed' in [event['code'] for event in restored['events']]
    ready()
    assert app.chat.child and app.chat.child.poll() is None
    assert cli('doctor')['unlocked']
    change(Active=False)
    wait(lambda: not app.child)
    check_presence_only()
    change(Active=True)
    ready()
    assert cli('host', 'pause')['accepted']
    wait(lambda: not app.child)
    change(LockedHint=True)
    change(LockedHint=False)
    check_presence_only()
    assert not app.settings.enabled()
    assert cli('host', 'resume')['accepted']
    ready()
    assert cli('host', 'trust', 'suspend', trust[0]['id'])['accepted']
    ready()
    assert cli('host', 'trust', 'list')[0]['suspended']
    assert cli('host', 'trust', 'revoke', trust[0]['id'])['accepted']
    ready()
    assert not cli('host', 'trust', 'list')
    app.action.clicked()
    wait(lambda: app.until)
    send('code', app.code.get_text().replace('-', ''))
    assert client.stdout.readline().strip() == 'true'
    wait(lambda: app.peer_ip)
    assert app.method == 'code' and not app.prompt
    # Simulate PAIRED reaching the UI after a close has already been sent.
    active = app.child
    active.stdin.write(b'CLOSE_WINDOW\nINVITE\n')
    wait(lambda: app.child is active and app.until)
    assert active.poll() is None and app.peer_ip
    print('Password, approval, trust, authenticated retry, disconnect, lock, pause and legacy code passed')
finally:
    client.kill()
    client.wait()
    if app.child:
        app.child.kill()
        app.child.wait()
    app.exit_app()
