"""Login service policy, local configuration and optional isolated worker tests."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace
from unittest.mock import Mock, patch

import gi
gi.require_version('Gtk', '3.0')
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
import login_service as service
import login_screen as screen


def refused(fn, *args):
    try:
        fn(*args)
    except (ValueError, OSError, subprocess.SubprocessError):
        return
    raise AssertionError('invalid request was accepted')


def policy():
    bus = Mock()
    user = ('c8', 120, 'lightdm', 'seat0', '/org/freedesktop/login1/session/c8')
    sessions = [user]
    props = dict(Id='c8', User=(120, '/u'), Seat=('seat0', '/s'), Class='greeter',
                 Type='x11', Remote=False, Active=True, State='active', Display=':2')
    def call(_name, _path, _iface, method, *args):
        value = sessions if method == 'ListSessions' else props
        return SimpleNamespace(unpack=lambda: (value,))
    bus.call_sync.side_effect = call
    assert service.greeter(bus, 120) == ('c8', ':2')
    assert not service.greeter(bus, 500)
    sessions.append(('c9', 1000, 'regular', 'seat0', '/other'))
    assert not service.greeter(bus, 120)
    sessions.pop()
    for k, bad in dict(Id='c7', User=(1000, '/u'), Seat=('seat1', '/s'), Class='user',
                       Type='wayland', Remote=True, Active=False, State='closing',
                       Display='host:0').items():
        with patch.dict(props, {k: bad}):
            assert not service.greeter(bus, 120)
        with patch.dict(props):
            del props[k]
            assert not service.greeter(bus, 120)
    with patch.object(subprocess, 'check_output', return_value=json.dumps([
            dict(ifname='other', addr_info=[dict(local='10.0.0.1', prefixlen=24)]),
            dict(ifname='test0', addr_info=[dict(local='192.168.88.1', prefixlen=24)])]).encode()):
        assert not service.address('missing')
        assert service.address('test0') == '192.168.88.1'
        assert screen.rdp_address('192.168.88.2') == '192.168.88.2'
        for addr in ('192.168.88.1', '192.168.88.2 /admin', '192.168.89.9', '8.8.8.8', 'localhost'):
            refused(screen.rdp_address, addr)
    print('Greeter session, display, local network and Windows destination checks passed')


def configuration():
    with tempfile.TemporaryDirectory() as tmp, \
            patch.object(service, 'CONFIG', Path(tmp)/'etc/login.json'), \
            patch.object(service, 'systemctl') as ctl, \
            patch.object(service.pwd, 'getpwnam', return_value=SimpleNamespace(pw_uid=120)), \
            patch.object(socket, 'if_nametoindex', return_value=3), \
            patch.object(subprocess, 'check_output', return_value=b'{"setup":"abc","record":"test"}') as helper:
        request = dict(action='enable', interface='eth0', secret=secrets.token_urlsafe(24))
        for changes in (dict(interface='lo'), dict(secret='short'), dict(interface='../bad'),
                        dict(path='/tmp'), dict(action='unexpected')):
            refused(service.configure, dict(request, **changes))
        assert not ctl.called and not helper.called
        service.configure(request)
        assert request['secret'] not in str(helper.call_args.args)
        assert json.loads(helper.call_args.kwargs['input']) == request['secret']
        assert request['secret'] not in service.CONFIG.read_text()
        assert service.CONFIG.stat().st_mode & 0o777 == 0o600
        assert [c.args for c in ctl.call_args_list] == [('enable',), ('restart',)]
        service.configure({'action': 'disable'})
        assert not service.CONFIG.exists()
        ctl.assert_called_with('disable', '--now')
        ctl.side_effect = [None, OSError('restart failed'), None]
        refused(service.configure, request)
        assert not service.CONFIG.exists()
        ctl.assert_called_with('disable', '--now')
    print('Opt-in, admin input validation, private credential, removal and failure cleanup passed')


def worker():
    # test-access.sh created a private network namespace, Xvfb and a no-video host.
    root = Path(os.environ['XDG_CONFIG_HOME'])
    assert os.environ['DISPLAY'] != ':0' and (root/'check').is_file()
    assert service.address('test0') == '192.168.88.1'
    service.HOST = root/'mini-host'
    secret = secrets.token_urlsafe(24)
    record = json.loads(subprocess.check_output([service.HOST, '--password'],
                                                input=json.dumps(secret).encode()+b'\n'))
    target = ('lab-seat', os.environ['DISPLAY'], '192.168.88.1')
    for command in (b'DESKTOP OPEN\n', b'INVITE\n', b''):
        child = service.launch(target, record, os.environ['XAUTHORITY'])
        try:
            child.stdin.write(b'ACTIVE\n' + command)
            child.stdin.flush()
            assert child.wait(timeout=2) == 0
        finally:
            service.stop(child)
    child = service.launch(target, record, os.environ['XAUTHORITY'])
    def renew():
        try:
            while child.poll() is None:
                child.stdin.write(b'ACTIVE\n')
                child.stdin.flush()
                time.sleep(.1)
        except (OSError, ValueError):
            pass
    thread = threading.Thread(target=renew, daemon=True)
    thread.start()
    try:
        for _ in range(80):
            if subprocess.check_output(['ss', '-Hlnt', 'sport = :47321']).strip():
                break
            time.sleep(.04)
        else:
            raise AssertionError('no greeter listener')
        assert not subprocess.check_output(['ss', '-Hlnt', 'sport = :47322']).strip()
        def authenticate(method, value, result):
            reply = subprocess.check_output([root/'check'], input=f'{method} {value}\n',
                                             text=True, timeout=10)
            assert reply.strip() == result, method
        authenticate('password-bind', secret, 'denied')
        authenticate('password', 'wrong-password', 'false')
        time.sleep(1.1)
        authenticate('password', secret, 'true')
    finally:
        service.stop(child)
        thread.join(timeout=1)
    print('Real greeter password accepted, wrong password and enrollment rejected, lease expired')


policy()
configuration()
if '--worker' in sys.argv:
    worker()
