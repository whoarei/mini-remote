"""Seat0 service routing. Only explicit provisioning via pkexec runs as root."""
import array
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import select
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import time
from gi.repository import Gio, GLib

STATE = Path('/var/lib/mini-remote-access')
RUNTIME = Path('/run/mini-remote-login')
DROP_IN = Path('/etc/systemd/system/mini-remote-login.service.d/50-mini-remote-desktop.conf')


def greeter_account():
    """Never assume another display manager can lend its greeter to LightDM."""
    manager = Path('/etc/X11/default-display-manager')
    try:
        if manager.is_file():
            lightdm = Path(manager.read_text().strip()).name == 'lightdm'
        else:
            lightdm = Path('/etc/systemd/system/display-manager.service').resolve().name == 'lightdm.service'
        return pwd.getpwnam('lightdm') if lightdm else None
    except (KeyError, OSError, ValueError):
        return None


def desktop_broker(enabled):
    # An account-less broker receives only the owner's UID and adapter names.
    # Install a fixed systemd override exclusively during administrator setup.
    if enabled:
        DROP_IN.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
        with tempfile.NamedTemporaryFile(mode='w', dir=DROP_IN.parent, delete=False) as f:
            try:
                f.write('[Service]\nUser=mini-remote-router\nDynamicUser=yes\nSupplementaryGroups=\n')
                f.flush()
                os.fchmod(f.fileno(), 0o644)
                os.fsync(f.fileno())
                os.replace(f.name, DROP_IN)
            finally:
                Path(f.name).unlink(missing_ok=True)
    elif DROP_IN.exists():
        DROP_IN.unlink()
    else:
        return
    subprocess.run(['/usr/bin/systemctl', 'daemon-reload'], check=True, timeout=15)


def write_record(path, data, mode, owner=None):
    with tempfile.NamedTemporaryFile(dir=path.parent, mode='w', delete=False) as tmp:
        try:
            json.dump(data, tmp, separators=(',', ':'))
            tmp.flush()
            if owner:
                os.fchown(tmp.fileno(), *owner)
            os.fchmod(tmp.fileno(), mode)
            os.fsync(tmp.fileno())
            os.replace(tmp.name, path)
        finally:
            Path(tmp.name).unlink(missing_ok=True)


def password_version(record):
    return hashlib.sha256(json.dumps(record, sort_keys=True, separators=(',', ':')).encode()).hexdigest()


def password_hint(version):
    return hashlib.sha256(version.encode()).hexdigest() if version else None


def relay_hash(registration):
    return hashlib.sha256(registration.encode('ascii')).hexdigest() if registration else None


def network(config):
    # Old desktop, login and metadata files stored one interface name.
    value = config.get('listen', {'mode': 'selected', 'ids': [config.get('interface')]})
    if value == {'mode': 'all'}:
        return value
    if not isinstance(value, dict) or set(value) != {'mode', 'ids'} or value['mode'] != 'selected':
        raise ValueError()
    names = value['ids']
    if (not isinstance(names, list) or not 1 <= len(names) <= 64
            or not all(isinstance(n, str) and re.fullmatch(r'[a-zA-Z0-9_.-]{1,15}', n)
                       and n not in ('lo', '.', '..') for n in names)
            or len(names) != len(set(names))):
        raise ValueError()
    return dict(mode='selected', ids=sorted(names))


def provision(api, request, owner):
    if not owner or set(request) not in ({'action', 'listen', 'profile'}, {'action', 'interface', 'profile'}):
        raise ValueError()
    account = pwd.getpwuid(owner)
    greeter = greeter_account()
    if not account.pw_uid or (greeter and (not greeter.pw_uid or owner == greeter.pw_uid)):
        raise ValueError()
    listen, profile = network(request), request['profile']
    if not api.addresses(listen):
        raise ValueError()
    data = json.dumps(profile, separators=(',', ':')).encode()
    subprocess.run([api.HOST, '--validate-service'], input=data+b'\n', check=True, timeout=8,
                   user=owner, group=account.pw_gid, extra_groups=[],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    keys = list(profile['permissions']['devices'])
    version = password_version(profile['password']) if profile['password'] else None
    selected = [hashlib.sha256(key.encode()).hexdigest()[:16] for key in keys]
    status = dict(owner=owner, listen=listen, devices=selected, password=password_hint(version),
                  restricted=profile.get('scope') is not None, scope=profile.get('scope'))
    if profile.get('relay'):
        status['relay_hash'] = relay_hash(profile['relay'])
    STATE.mkdir(mode=0o711, parents=True, exist_ok=True)
    STATE.chmod(0o711)
    api.CONFIG.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    api.systemctl('stop')
    try:
        status['desktop_only'] = greeter is None
        config = dict(owner=owner, listen=listen)
        if greeter:
            config['profile'] = profile
        else:
            config['desktop_only'] = True
        desktop_broker(greeter is None)
        write_record(api.CONFIG, config, 0o600)
        write_record(STATE/'policy.json', status, 0o640, (0,account.pw_gid))
        write_record(STATE/'allowed.json', dict(devices=selected, password=version),
                     0o640 if greeter else 0o600, (owner, greeter.pw_gid if greeter else account.pw_gid))
        api.systemctl('enable')
        api.systemctl('restart')
    except Exception:
        api.systemctl('disable', '--now')
        raise


def narrow(config):
    # This file can revoke grants but never supply new credentials.
    fd = os.open(STATE/'allowed.json', os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as stream:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != config['owner']:
            raise ValueError()
        mask = json.loads(stream.read(16385))
    profile = config['profile'].copy()
    if profile['password'] and password_version(profile['password']) != mask['password']:
        profile['password'] = None
    keys = profile['permissions']['devices']
    allowed = {k:v for k,v in keys.items() if hashlib.sha256(k.encode()).hexdigest()[:16] in mask['devices']}
    profile['permissions'] = dict(profile['permissions'],devices=allowed)
    return profile if allowed or profile['password'] else None


def active_user(api, bus, owner, greeter_uid=None):
    sessions = bus.call_sync(api.LOGIN, '/org/freedesktop/login1', api.LOGIN+'.Manager',
                             'ListSessions', None, None, Gio.DBusCallFlags.NO_AUTO_START, 300, None).unpack()[0]
    # Do not bridge across a fast user switch, even if the configured
    # owner subsequently becomes active during the handoff deadline.
    other = any(seat == 'seat0' and uid not in (owner, greeter_uid)
                for _, uid, _, seat, _ in sessions)
    for sid, uid, _, seat, path in sessions:
        if uid != owner or seat != 'seat0':
            continue
        p = bus.call_sync(api.LOGIN, path, 'org.freedesktop.DBus.Properties', 'GetAll',
                          GLib.Variant('(s)', (api.LOGIN+'.Session',)), None,
                          Gio.DBusCallFlags.NO_AUTO_START, 300, None).unpack()[0]
        if (p.get('Id') == sid and p.get('Active') is True and p.get('Class') == 'user'
                and p.get('User', (None,))[0] == owner and p.get('State') == 'active'
                and p.get('Seat', ('',))[0] == 'seat0'
                and p.get('Remote') is False and p.get('Type') == 'x11'):
            return sid
    if other:
        return False


def attach(sock, owner, ip):
    _, uid, _ = struct.unpack('3i', sock.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
    if uid != owner:
        raise ValueError()
    sock.settimeout(.15)
    hello = sock.recv(5, socket.MSG_WAITALL)
    allowed = [ip] if isinstance(ip, str) else ip
    if len(hello) != 5 or hello[0] not in (1,2) or socket.inet_ntoa(hello[1:]) not in allowed:
        raise ValueError()
    return hello[0]


def forward(channel, peer):
    # Pass one accepted connection, never the listener or the service vault.
    channel.sendmsg([b'C'], [(socket.SOL_SOCKET, socket.SCM_RIGHTS,
                               array.array('i', [peer.fileno()]))])


class Handoff:
    """Renew a transport-only worker for one transition to the service owner."""
    def __init__(self, child, route, ip, policy, previous_channel=None):
        self.child, self.route = child, route
        self.previous_channel = previous_channel
        self.ip = ip
        self.allowed = self.methods(policy)
        self.session = None
        self.deadline = time.monotonic() + 40
        self.delivered = False
        self.channel = None
        self.child.stdin.write(b'HANDOFF\n')
        self.child.stdin.flush()

    @staticmethod
    def methods(policy):
        if not policy:
            return set()
        methods = set(policy['permissions']['devices'])
        if policy['password']:
            methods.add('password')
        return methods

    def renew(self, ip, session, policy, channel, ready_at):
        if (self.child.poll() is not None or ip != self.ip
                or session is False or (self.session and session != self.session)):
            return False
        # narrow() only filters the immutable service profile. Revoke each
        # removed method individually, and never expand the original set.
        current = self.allowed.intersection(self.methods(policy))
        if not current:
            return False
        for method in self.allowed - current:
            self.child.stdin.write(b'DROP ' + method.encode('ascii') + b'\n')
        self.allowed = current
        now = time.monotonic()
        if not self.delivered and now >= self.deadline:
            return False
        self.session = session
        self.child.stdin.write(b'ACTIVE\n')
        self.child.stdin.flush()
        if not session or not channel or now < ready_at or (self.channel and channel is not self.channel):
            return True
        for _ in range(16):
            if not select.select([self.route], [], [], 0)[0]:
                break
            data, fds, flags, _ = socket.recv_fds(self.route, 1, 1)
            try:
                if data != b'H' or len(fds) != 1 or flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC):
                    return False
                pending = select.poll()
                pending.register(fds[0], select.POLLRDHUP)
                if pending.poll(0):
                    # This viewer closed while the desktop was starting.
                    continue
                sid = session.encode('ascii')
                if not 1 <= len(sid) <= 64 or not sid.isalnum():
                    return False
                if socket.send_fds(channel, [b'H' + sid.ljust(64, b'\0')], fds) != 65:
                    channel.shutdown(socket.SHUT_RDWR)
                    return False
                self.delivered = True
                self.channel = channel
            finally:
                for fd in fds:
                    os.close(fd)
        return True

    def close(self, api):
        if self.previous_channel:
            self.previous_channel.close()
        self.route.close()
        try:
            self.child.stdin.close()
        except OSError:
            pass
        api.stop(self.child)


def refresh_listeners(listeners, addresses, port=47321):
    for ip in set(listeners).difference(addresses):
        listeners.pop(ip).close()
    for ip in addresses:
        if ip in listeners:
            continue
        sock = socket.socket()
        try:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind((ip, port))
            sock.listen(32)
            sock.setblocking(False)
            listeners[ip] = sock
        except OSError:
            sock.close()  # Retry this adapter without losing the other sockets.


def supervise(api, bus, account, config, desktop=None):
    if account is None and desktop is None:
        raise ValueError('missing desktop seat')
    path = RUNTIME/'desktop.sock'
    path.unlink(missing_ok=True)
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(path))
    path.chmod(0o666)  # SO_PEERCRED and the active local seat gate admission.
    server.listen(4)
    listen = network(config)
    listeners = {}
    advertised = None
    child = channel = target = None
    route = handoff = None
    ready_at = 0
    refresh = retry = 0
    try:
        while True:
            try:
                now = time.monotonic()
                if now >= refresh:
                    refresh_listeners(listeners, api.addresses(listen))
                    bound = sorted(listeners)
                    if bound != advertised:
                        write_record(RUNTIME/'listeners.json', bound, 0o644)
                        advertised = bound
                    refresh = now + 1
                uid = config['owner']
                session = desktop.active(uid) if desktop else None
                seat = None
                # An active seat owned by the configured X11 user excludes
                # an active greeter. Avoid two bus round-trips on every poll.
                # During a handoff retain the full user-switch checks.
                if account and (not session or handoff or child):
                    seat = api.greeter(bus, account.pw_uid)
                    session = None if seat else active_user(api, bus, uid, account.pw_uid)
                policy = narrow(config) if seat else None
                # Keep one authenticated route when a different NIC changes.
                wanted = (seat,session,listen,policy) if listeners and (session or (seat and policy)) else None
            except (GLib.Error, OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
                if target:
                    print('mini-remote: route withdrawn, local check failed:',
                          type(error).__name__, file=sys.stderr, flush=True)
                wanted = None
                session = False
                refresh_listeners(listeners, [])
                advertised = None
                refresh = time.monotonic()+1
            if wanted != target or (child and child.poll() is not None):
                if target and channel:
                    print('mini-remote: route changed, active desktop or listeners changed',
                          file=sys.stderr, flush=True)
                if child and route and target and listeners and listen == target[2] and not seat and session is not False:
                    try:
                        # Do not signal EOF before the old worker reads HANDOFF.
                        handoff = Handoff(child, route, listen, target[3], channel)
                        child = route = channel = None
                    except OSError:
                        pass
                if channel:
                    channel.close()
                api.stop(child)
                if route:
                    route.close()
                    route = None
                child = channel = None
                target = wanted
                retry = 0
            if handoff:
                try:
                    keep = (listeners and not seat and handoff.renew(listen, session, narrow(config),
                                                              channel, ready_at))
                except (OSError, ValueError, TypeError, KeyError):
                    keep = False
                if not keep:
                    handoff.close(api)
                    handoff = None
            if not target:
                time.sleep(.2)
                continue
            if seat:
                if child is None and now >= retry:
                    auth = Path('/run/lightdm/lightdm/xauthority')
                    if not auth.is_file():
                        auth = Path(account.pw_dir)/'.Xauthority'
                    route, tx = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
                    channel, child_input = socket.socketpair()
                    channel.setblocking(False)
                    with tx, child_input:
                        child = api.launch((*seat, next(iter(listeners))), dict(policy, listen=listen),
                                           auth, child_input, tx)
                if child:
                    try:
                        child.stdin.write(b'ACTIVE\n')
                        child.stdin.flush()
                    except BrokenPipeError:
                        api.stop(child)
                        route.close()
                        route = None
                        channel.close()
                        child = channel = None
                        retry = now+1
            watched = list(listeners.values())
            if not seat:
                watched.append(server)
                if channel:
                    watched.append(channel)
            ready = select.select(watched, [], [], .1)[0]
            if channel and channel in ready:
                channel.close()
                channel = None
            if server in ready:
                conn,_ = server.accept()
                try:
                    role = attach(conn, uid, listeners)
                    # A running session owns its route until it releases it.
                    if channel:
                        raise ValueError()
                    conn.sendall(b'\1')
                    channel = conn
                    # At login the resident agent can briefly precede the tray.
                    ready_at = time.monotonic() + (5 if role == 2 else .5)
                except (OSError, ValueError):
                    conn.close()
            for listener in listeners.values():
                if listener not in ready:
                    continue
                try:
                    peer, _ = listener.accept()
                    with peer:
                        if channel:
                            forward(channel, peer)
                except OSError:
                    pass
    finally:
        if handoff:
            handoff.close(api)
        if route:
            route.close()
        api.stop(child)
        for sock in (server, *listeners.values(), channel):
            if sock:
                sock.close()
