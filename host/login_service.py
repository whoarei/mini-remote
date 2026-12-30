#!/usr/bin/python3 -I
"""Opt-in X11 broker, with a login worker only for LightDM."""
import ipaddress
import json
import os
from pathlib import Path
import pwd
import re
import socket
import subprocess
import sys
import tempfile
import time

from gi.repository import Gio, GLib

UNIT = 'mini-remote-login.service'
HOST = '/usr/lib/mini-remote/mini-host'
CONFIG = Path('/etc/mini-remote/login.json')
LOGIN = 'org.freedesktop.login1'


def systemctl(*args):
    subprocess.run(['/usr/bin/systemctl', *args, UNIT], check=True,
                   stdin=subprocess.DEVNULL, timeout=20)


def configure(request):
    """Only accept a device name and a new secret, never a path or a full policy."""
    if request == {'action': 'disable'}:
        systemctl('disable', '--now')
        CONFIG.unlink(missing_ok=True)
        return
    if set(request) != {'action', 'interface', 'secret'} or request['action'] != 'enable':
        raise ValueError()
    name, secret = request['interface'], request['secret']
    if (not isinstance(name, str) or not re.fullmatch(r'[a-zA-Z0-9_.-]{1,15}', name)
            or name == 'lo' or not socket.if_nametoindex(name)
            or not isinstance(secret, str) or not 12 <= len(secret) <= 128
            or not secret.strip() or not secret.isprintable()):
        raise ValueError()
    if not pwd.getpwnam('lightdm').pw_uid:
        raise ValueError()
    # The existing helper creates an OPAQUE record. No password in argv, logs or files.
    record = json.loads(subprocess.check_output(
        [HOST, '--password'], input=json.dumps(secret).encode() + b'\n', timeout=15))
    CONFIG.parent.mkdir(mode=0o700, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=CONFIG.parent, mode='w', delete=False) as tmp:
        try:
            json.dump(dict(interface=name, password=record), tmp)
            tmp.flush()
            os.fsync(tmp.fileno())
            os.replace(tmp.name, CONFIG)
        finally:
            Path(tmp.name).unlink(missing_ok=True)
    try:
        systemctl('enable')
        systemctl('restart')  # reload the credential even when rotating an existing secret
    except (OSError, subprocess.SubprocessError):
        CONFIG.unlink(missing_ok=True)
        systemctl('disable', '--now')
        raise


def valid_greeter(session, uid, properties):
    p = properties
    return (p.get('Id') == session and p.get('User', (None,))[0] == uid
            and p.get('Seat', ('',))[0] == 'seat0' and p.get('Class') == 'greeter'
            and p.get('Type') == 'x11' and p.get('Remote') is False
            and p.get('Active') is True and p.get('State') == 'active'
            and re.fullmatch(r':[0-9]{1,5}(?:\.0)?', p.get('Display', '')) is not None)


def greeter(bus, uid):
    def call(path, interface, method, args=None):
        return bus.call_sync(LOGIN, path, interface, method, args, None,
                             Gio.DBusCallFlags.NO_AUTO_START, 300, None).unpack()[0]

    sessions = call('/org/freedesktop/login1', LOGIN + '.Manager', 'ListSessions')
    local = [s for s in sessions if s[3] == 'seat0']
    # Fast user switching must never expose the login screen over an existing desktop.
    if len(local) != 1 or local[0][1] != uid or local[0][2] != 'lightdm':
        return None
    session, _, _, _, path = local[0]
    props = call(path, 'org.freedesktop.DBus.Properties', 'GetAll',
                 GLib.Variant('(s)', (LOGIN + '.Session',)))
    if valid_greeter(session, uid, props):
        return session, props['Display']
    return None


def addresses(listen):
    """Exclude an ambiguous local IP if any of its adapters is unselected."""
    from linux_system import ipv4_interfaces
    allowed, excluded = set(), set()
    for name, address in ipv4_interfaces():
        selected = listen['mode'] == 'all' or name in listen['ids']
        ip = ipaddress.IPv4Address(address)
        if not (ip.is_unspecified or ip.is_loopback or ip.is_multicast or int(ip) == 0xffffffff):
            (allowed if selected else excluded).add(ip)
    return [str(ip) for ip in sorted(allowed - excluded)]


def address(interface):
    return next(iter(addresses(dict(mode='selected', ids=[interface]))), None)


def launch(target, record, authority, listener=None, handoff=None):
    session, display, ip = target
    env = dict(os.environ, DISPLAY=display, XAUTHORITY=str(authority))
    inherited = ()
    if listener is not None:
        routed = listener.family == socket.AF_UNIX
        env['MINI_REMOTE_ROUTE_FD' if routed else 'MINI_REMOTE_LISTENER_FD'] = str(listener.fileno())
        inherited = (listener.fileno(),)
    if handoff is not None:
        env['MINI_REMOTE_HANDOFF_FD'] = str(handoff.fileno())
        inherited += (handoff.fileno(),)
    child = subprocess.Popen([HOST, ip, '--greeter'], env=env, stdin=subprocess.PIPE,
                             pass_fds=inherited,
                             stdout=subprocess.DEVNULL)
    try:
        policy = record if listener is not None else dict(password=record)
        child.stdin.write(json.dumps(dict(policy, login_session=session)).encode() + b'\n')
        child.stdin.flush()
        return child
    except OSError:
        stop(child)
        raise


def stop(child):
    if child is None:
        return
    if child.poll() is None:
        child.terminate()
    try:
        child.wait(.35)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()
    finally:
        child.stdin.close()


def supervise(bus, account, config):
    child = target = ip = None
    refresh = retry = 0
    try:
        while True:
            try:
                seat = greeter(bus, account.pw_uid)
                if seat and time.monotonic() >= refresh:
                    ip = address(config['interface'])
                    refresh = time.monotonic() + 1
                wanted = (*seat, ip) if seat and ip else None
            except (GLib.Error, OSError, ValueError, subprocess.SubprocessError):
                wanted = None
            if child and (child.poll() is not None or wanted != target):
                stop(child)
                child = None
                retry = time.monotonic() + 1
                refresh = 0
            if wanted and child is None and time.monotonic() >= retry:
                # Use only the greeter account's own X11 authorization.
                auth = Path('/run/lightdm/lightdm/xauthority')
                if not auth.is_file():
                    auth = Path(account.pw_dir) / '.Xauthority'
                child = launch(wanted, config['password'], auth)
                target = wanted
            if child:
                try:
                    child.stdin.write(b'ACTIVE\n')
                    child.stdin.flush()
                except BrokenPipeError:
                    stop(child)
                    child = None
                    retry = time.monotonic() + 1
            time.sleep(.15 if child else 2)
    finally:
        stop(child)


def main():
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import service_router
    api = sys.modules[__name__]
    if sys.argv[1:] == ['configure'] and os.geteuid() == 0:
        os.chdir('/')
        owner = int(os.environ.get("PKEXEC_UID", "0"))
        os.environ.clear()
        os.environ.update(PATH='/usr/sbin:/usr/bin:/sbin:/bin', LC_ALL='C', HOME='/root')
        os.umask(0o077)
        request = json.loads(sys.stdin.buffer.read(2 * 1024 * 1024 + 1))
        if request.get('action') == 'provision':
            service_router.provision(api, request, owner)
        elif request == {'action':'disable'}:
            configure(request)
            service_router.desktop_broker(False)
            for name in ('allowed.json','policy.json'):
                (service_router.STATE/name).unlink(missing_ok=True)
        else:
            raise ValueError()
    elif sys.argv[1:] == ['run'] and os.geteuid() != 0:
        from linux_system import DesktopSeat
        config = json.loads((Path(os.environ['CREDENTIALS_DIRECTORY']) / 'login').read_bytes())
        if config.get('desktop_only') is True:
            # DynamicUser UIDs need not be visible through NSS. Verify that
            # systemd assigned this non-root process the private runtime dir.
            if (set(config) != {'owner', 'listen', 'desktop_only'}
                    or os.geteuid() == config['owner']
                    or service_router.RUNTIME.stat().st_uid != os.geteuid()):
                return 1
            service_router.supervise(api, None, None, config, DesktopSeat())
            return 0
        bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        account = pwd.getpwnam('lightdm')
        if account.pw_uid != os.geteuid():
            return 1
        # A system service has no desktop user's preferred name. Give its
        # mDNS entry an explicit label, confined to the unit's runtime dir.
        subprocess.run([HOST, '--save-device-name'], input=json.dumps('Linux 登录界面').encode() + b'\n',
                       stdout=subprocess.DEVNULL, check=True, timeout=5)
        if "profile" in config:
            service_router.supervise(api, bus, account, config, DesktopSeat())
        else:
            supervise(bus, account, config)
    else:
        return 2
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, GLib.Error, subprocess.SubprocessError):
        sys.exit('mini-remote login service unavailable')
