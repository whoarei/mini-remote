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
import service_router as router
import resident


def refused(fn, *args):
    try:
        fn(*args)
    except (ValueError, OSError, subprocess.SubprocessError):
        return
    raise AssertionError('invalid request was accepted')


def policy():
    for address in ('100.64.10.20', '203.0.113.7', '169.254.1.1'):
        invalid = ['127.0.0.1', '0.0.0.0', '224.0.0.1', '255.255.255.255']
        data = [('vpn0', ip) for ip in invalid + [address]] + [('other', ip) for ip in invalid]
        with patch('linux_system.ipv4_interfaces', return_value=data):
            assert service.address('vpn0') == address
            assert service.address('other') is None
            data.append(('other', address))
            assert service.address('vpn0') is None
            assert service.addresses(dict(mode='all')) == [address]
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
    with patch('linux_system.ipv4_interfaces',
               return_value=[('other','10.0.0.1'), ('test0','192.168.88.1')]):
        assert not service.address('missing')
        assert service.address('test0') == '192.168.88.1'

    print('Greeter session, display and local network checks passed')


def handoff():
    ip = '192.168.88.1'
    profile = dict(permissions=dict(devices={'01'*32:'lab'}), password=True)
    def start():
        child = Mock()
        child.poll.return_value = None
        return router.Handoff(child, Mock(), ip, profile)
    assert not start().renew(ip, False, profile, None, 0)
    assert not start().renew('192.168.88.2', 'c2', profile, None, 0)
    assert not start().renew(ip, 'c2', None, None, 0)
    old = start()
    old.deadline = time.monotonic() - 1
    assert not old.renew(ip, None, profile, None, 0)
    link = start()
    assert link.renew(ip, None, profile, None, 0)
    assert link.renew(ip, 'c2', dict(profile, password=None), None, 0)
    link.child.stdin.write.assert_any_call(b'DROP password\n')
    assert link.renew(ip, 'c2', profile, None, 0)
    assert 'password' not in link.allowed
    assert not link.renew(ip, 'c3', profile, None, 0)
    assert not link.renew(ip, None, profile, None, 0)
    bus = Mock()
    sessions = [('c2', 1000, 'owner', 'seat0', '/session')]
    props = dict(Id='c2', Active=True, Class='user', User=(1000,'/u'), Seat=('seat0','/s'),
                 State='active', Type='x11', Remote=False)
    def call(_name, _path, _iface, method, *args):
        return SimpleNamespace(unpack=lambda: (sessions if method=='ListSessions' else props,))
    bus.call_sync.side_effect = call
    with patch.object(router.pwd, 'getpwnam', return_value=SimpleNamespace(pw_uid=104)):
        assert router.active_user(service,bus,1000)=='c2'
        assert router.active_user(service,bus,1234) is False
        for key, bad in dict(Active=False, Class='greeter', User=(1001,'/other'), State='closing',
                             Seat=('seat1','/s'), Remote=True, Type='wayland').items():
            with patch.dict(props,{key:bad}):
                assert not router.active_user(service,bus,1000)
    print('Handoff scope, seat, account, deadline, revocation and user-switch checks passed')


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


def desktop_only():
    """A GDM machine needs neither a LightDM user nor a second credential vault."""
    with tempfile.TemporaryDirectory() as tmp, \
            patch.object(router, 'STATE', Path(tmp)/'state'), \
            patch.object(router, 'DROP_IN', Path(tmp)/'drop-in/desktop.conf'), \
            patch.object(router, 'greeter_account', return_value=None), \
            patch.object(router.pwd, 'getpwuid', return_value=SimpleNamespace(pw_uid=501, pw_gid=502)), \
            patch.object(router.os, 'fchown') as owner, patch.object(subprocess, 'run') as run:
        api = SimpleNamespace(CONFIG=Path(tmp)/'etc/login.json', HOST='fixture',
                              addresses=lambda _: ['192.168.88.1'], systemctl=Mock())
        profile = dict(permissions=dict(devices={}), keys={'private':'local-only'},
                       identity={'seed':'fixture'}, password=dict(record='test-only'))
        router.provision(api, dict(action='provision', listen={'mode':'all'}, profile=profile), 501)
        assert json.loads(api.CONFIG.read_text()) == dict(owner=501, listen={'mode':'all'}, desktop_only=True)
        assert 'DynamicUser=yes' in router.DROP_IN.read_text()
        assert 'SupplementaryGroups=\n' in router.DROP_IN.read_text()
        assert json.loads((router.STATE/'policy.json').read_text())['desktop_only']
        assert (router.STATE/'allowed.json').stat().st_mode & 0o777 == 0o600
        assert owner.call_args.args[1:] == (501, 502)
        assert run.call_args_list[0].kwargs['user'] == 501
        assert run.call_args_list[0].kwargs['extra_groups'] == []
        router.desktop_broker(False)
        assert not router.DROP_IN.exists()
    print('Desktop-only broker gets no login secrets, video group or greeter authority')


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
    for command in (b'DESKTOP OPEN\n', b'UNSUPPORTED\n', b''):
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


def shared_profile():
    assert router.network({'interface':'eth0'}) == {'mode':'selected', 'ids':['eth0']}
    assert router.network({'listen':{'mode':'all'}}) == {'mode':'all'}
    assert router.network({'listen':{'mode':'selected','ids':['vpn0','eth0']}})['ids']==['eth0','vpn0']
    for value in (None, {}, {'mode':'all','ids':['eth0']}, {'mode':'selected','ids':[]},
                  {'mode':'selected','ids':['lo']}, {'mode':'selected','ids':['eth0','eth0']}):
        refused(router.network, {'listen':value})
    # Exercise the stored upper bound and its writable restriction separately.
    with tempfile.TemporaryDirectory() as tmp, patch.object(router, 'STATE', Path(tmp)):
        key = '01'*32
        other = '02'*32
        record = {'setup':'test-setup','record':'test-record'}
        profile = dict(permissions=dict(trust=True,devices={key:'Office'}),
                       keys={},password=record,scope=None)
        config = dict(profile=profile,owner=os.getuid())
        version = router.password_version(record)
        meta = dict(devices=[resident.fingerprint(key)],password=router.password_hint(version),
                    interface='test0')
        user = dict(keys={},devices={key:'Office',other:'Home'},trust=True,
                    password=record,interface='test0')
        def check(devices, password):
            mask = dict(devices=devices,password=password)
            (Path(tmp)/'allowed.json').write_text(json.dumps(mask))
            login = router.narrow(config)
            desktop = resident.desktop_policy(user,meta,mask)
            assert bool(login) == bool(desktop)
            if login:
                assert login['permissions']['devices'] == desktop['permissions']['devices']
                assert login['password'] == desktop['password']
                assert other not in login['permissions']['devices']
            return login
        assert check([], None) is None
        assert check([resident.fingerprint(other)],'changed') is None
        assert check([],version)['password'] == record
        assert check(meta['devices'],None)['password'] is None
        assert check(meta['devices'],version)['permissions']['devices'] == {key:'Office'}
        with patch.dict(user, relay='test-only-registration'):
            mask = dict(devices=meta['devices'],password=version)
            assert 'relay' not in resident.desktop_policy(user,meta,mask)
            with patch.dict(meta,relay_hash=router.relay_hash(user['relay'])):
                assert resident.desktop_policy(user,meta,mask)['relay'] == user['relay']
                with patch.dict(meta,restricted=True):
                    assert 'relay' not in resident.desktop_policy(user,meta,mask)
                with patch.dict(user,relay='different'):
                    assert 'relay' not in resident.desktop_policy(user,meta,mask)
                with patch.dict(user,paused=True):
                    assert resident.desktop_policy(user,meta,mask) is None
        with patch.dict(user,listen={'mode':'all'}):
            assert resident.desktop_policy(user,meta,dict(devices=meta['devices'],password=version)) is None
        with patch.dict(user,listen={'mode':'selected','ids':['test0']}):
            assert check(meta['devices'],version)['password']==record
        server,client=socket.socketpair()
        with server,client:
            client.sendall(b'\x01'+socket.inet_aton('192.168.88.1'))
            refused(router.attach,server,os.getuid()+1,'192.168.88.1')
            assert router.attach(server,os.getuid(),'192.168.88.1') == 1
        print('Machine grants narrowed independently, desktop restrictions and UID checks passed')


policy()
handoff()
configuration()
desktop_only()
shared_profile()
if '--worker' in sys.argv:
    worker()
