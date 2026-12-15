"""Run with dbus-run-session -- xvfb-run -a /usr/bin/python3 build/test-session.py."""
import os
from pathlib import Path
import runpy
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from unittest.mock import patch


def wait(predicate):
    deadline = time.monotonic() + 4
    while not predicate():
        if time.monotonic() > deadline:
            raise AssertionError('Session state did not change')
        context.iteration(False)
        time.sleep(.005)


def start(events, ignore_stop=False):
    # Deliver multiple events in one write, as when GTK has been busy.
    script = 'import signal, time\n'
    if ignore_stop:
        script += 'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
    script += f'print({events!r}, flush=True)\n'
    if 'CONNECTED 1' in events and 'CONNECTED 2' not in events:
        script += "input()\nassert input() == 'DISCONNECT 1'\n"
    else:
        script += 'time.sleep(10)'
    spawn = subprocess.Popen
    def worker(args, **kwargs):
        return spawn([sys.executable, '-c', script], **kwargs)
    with patch.object(subprocess, 'Popen', worker):
        app.action.clicked()
    return app.child


def check_idle():
    wait(lambda: app.child is None)
    assert app.peer_ip is None and app.connected_at is None
    assert not app.bar.is_visible() and not app.end_item.get_sensitive()
    assert not app.end_item.get_visible() and not app.cancel_pairing.get_visible()
    assert app.client_address.get_label() == '暂无连接的客户端'
    assert not app.client_status.get_visible() and not app.client_status.get_label()
    assert app.action.get_sensitive() and app.code.get_text() == '未开启'
    assert app.address_view.get_visible_child() is app.addr and not app.local_ip.get_text()
    assert app.detail.get_text() == '暂无连接的客户端'
    assert ip not in app.item.get_label() and ip not in app.bar.status.get_text()


with TemporaryDirectory() as config:
    os.environ['XDG_CONFIG_HOME'] = config
    host = Path(__file__).resolve().parents[1] / 'host'
    sys.path.insert(0, str(host))
    module = runpy.run_path(str(host / 'mini-remote.py'), run_name='session_test')
    app = module['Pairing']()
    # Never register against the running desktop application's bus name.
    app.set_application_id('com.mini.Remote.SessionTest')
    assert app.register()
    context = module['GLib'].MainContext.default()
    app.prepare()
    assert app.clients_item in app.menu.get_children()
    assert app.clients_item.get_label() == '客户端'
    assert app.end_item in app.clients_item.get_submenu().get_children()
    app.interfaces = lambda: {'192.168.1.2': 'test0'}
    app.update_ips()
    app.window.show_all()
    ip = '192.168.1.30'
    paired = f'PAIR 12345678 1\nPAIRED {ip} 1 code'
    try:
        check_idle()
        assert app.pages.get_visible_child_name() == 'host'
        worker = start('PAIR 12345678 1')
        wait(lambda: app.until is not None)
        deadline = app.until
        with patch.object(module['access_settings'], 'helper', return_value=[
                {'name': 'Test-PC', 'ip': ip, 'index': '63'}]):
            app.remote_tab.clicked()
            wait(lambda: app.refresh.get_sensitive())
        assert app.pages.get_visible_child_name() == 'controller'
        assert app.peers.get_children()[0].get_children()[0].get_text() == 'Test-PC'
        assert app.session_action.get_visible() and app.child is worker and app.until == deadline
        app.host_tab.clicked()
        assert app.pages.get_visible_child_name() == 'host'
        assert app.info_label.get_text() == '一次性配对码'
        assert app.code.get_text() == '12-345678' and app.detail.get_text().startswith('剩余 ')
        assert '等待配对' in app.status.get_text()
        assert app.action.get_name() == 'cancel'
        assert app.address_view.get_visible_child() is app.local_ip
        assert app.local_ip.get_text() == '192.168.1.2'
        pairing_size = app.window.get_preferred_size().natural_size
        assert not app.bar.is_visible()
        assert app.cancel_pairing.get_visible() and not app.end_item.get_visible()
        app.close()
        check_idle()

        for control in ('row', app.end_item, app.action, app.session_action):
            worker = start(paired + '\nCONNECTED 1')
            wait(lambda: app.connected_at is not None)
            assert app.until is None and app.bar.is_visible() and not app.window.is_visible()
            assert '1' in app.bar.rows and ip in app.client_address.get_label()
            assert app.client_address.get_visible() and app.client_status.get_visible()
            assert app.end_item.get_visible() and app.end_item.get_sensitive()
            assert not app.cancel_pairing.get_visible()
            assert '远程控制中' in app.client_status.get_label()
            assert app.bar.get_sensitive() and not app.bar.footer.get_visible()
            app.show_item.activate()
            assert app.window.is_visible() and app.code.get_text() == ip
            assert app.info_label.get_text() == '当前客户端 IP'
            assert app.local_ip.get_text() == '192.168.1.2'
            assert '远程控制中' in app.status.get_text()
            assert app.detail.get_text() == '已连接 ' + app.bar.rows['1'][1].get_text()
            assert app.action.get_name() == 'stop'
            size = app.window.get_preferred_size().natural_size
            assert (size.width, size.height) == (pairing_size.width, pairing_size.height)
            assert app.action.get_label() == app.end_item.get_label() == '断开连接'
            if control == 'row':
                control = app.bar.rows['1'][2]
                app.close()
                assert app.bar.is_visible() and worker.poll() is None
                wait(lambda: app.bar.rows['1'][1].get_text() > '00:00:00')
                assert app.bar.rows['1'][1].get_text() in app.client_status.get_label()
                assert app.bar.rows['1'][1].get_text() in app.detail.get_text()
            if control is app.end_item:
                control.activate()
            else:
                control.clicked()
            row = control is app.bar.rows['1'][2]
            assert not (control if row else app.bar).get_sensitive()
            check_idle()
            assert worker.returncode == (0 if row else -signal.SIGTERM)

        worker = start(paired + '\nCONNECTED 1\nPAIRED 192.168.1.31 2 code\nCONNECTED 2')
        wait(lambda: len(app.members) == 2 and app.members['2'][2])
        assert app.add_peer.get_visible()
        assert app.action.get_label() == '断开全部' and ip in app.client_address.get_label()
        assert '192.168.1.31' in app.client_address.get_label()
        assert app.bar.footer.get_visible() and len(app.bar.rows) == 2
        wait(lambda: not app.bar.expanded and app.bar.get_size().width <= 40)
        assert app.bar.count.get_text() == '2'
        app.bar.expand(True)
        wait(lambda: app.bar.get_size().width > 200)
        app.bar.rows['1'][2].clicked()
        assert not app.bar.rows['1'][2].get_sensitive() and app.bar.rows['2'][2].get_sensitive()
        assert worker.poll() is None and not app.stopping
        from io import BytesIO
        app.read(BytesIO(b'LEFT 1\n'), None, worker)
        assert app.peer_ip == '192.168.1.31' and app.add_peer.get_visible()
        app.add_peer.clicked()
        app.read(BytesIO(b'PAIR 01234567 1\n'), None, worker)
        assert app.until and app.code.get_text() == '01-234567'
        app.read(BytesIO(b'EXPIRED\n'), None, worker)
        assert app.peer_ip == '192.168.1.31' and app.add_peer.get_visible()
        app.disconnect()
        check_idle()

        worker = start(paired, ignore_stop=True)
        wait(lambda: app.peer_ip == ip)
        assert app.connected_at is None and app.bar.is_visible()
        assert app.client_status.get_label() == '正在连接'
        app.end_item.activate()
        assert app.client_status.get_label() == '正在断开'
        assert not app.end_item.get_sensitive()
        check_idle()
        assert worker.returncode == -signal.SIGKILL
        assert '失败' not in app.hint.get_text()
        app.pause_access()
        assert app.code.get_text() == '已暂停' and '已暂停' in app.status.get_text()
        app.action.clicked()
        check_idle()
        assert '暂停' not in app.hint.get_text()
        print('Session status, disconnect controls, re-pairing and forced stop passed')
    finally:
        if app.child:
            app.child.kill()
            app.child.wait()
        app.exit_app()
