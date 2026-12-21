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
import tempfile
import time
from gi.repository import Gio, GLib

STATE = Path('/var/lib/mini-remote-access')
RUNTIME = Path('/run/mini-remote-login')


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


def provision(api, request, owner):
    if not owner or set(request) != {'action', 'interface', 'profile'}:
        raise ValueError()
    account = pwd.getpwuid(owner)
    greeter_account = pwd.getpwnam('lightdm')
    if not account.pw_uid or owner == greeter_account.pw_uid:
        raise ValueError()
    name, profile = request['interface'], request['profile']
    if (not isinstance(name, str) or not re.fullmatch(r'[a-zA-Z0-9_.-]{1,15}', name)
            or name == 'lo' or not socket.if_nametoindex(name) or not api.address(name)):
        raise ValueError()
    data = json.dumps(profile, separators=(',', ':')).encode()
    subprocess.run([api.HOST, '--validate-service'], input=data+b'\n', check=True, timeout=8,
                   user=owner, group=account.pw_gid, extra_groups=[],
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    keys = list(profile['permissions']['devices'])
    version = password_version(profile['password']) if profile['password'] else None
    selected = [hashlib.sha256(key.encode()).hexdigest()[:16] for key in keys]
    status = dict(owner=owner, interface=name, devices=selected, password=password_hint(version),
                  restricted=profile.get('scope') is not None, scope=profile.get('scope'))
    STATE.mkdir(mode=0o711, parents=True, exist_ok=True)
    STATE.chmod(0o711)
    api.CONFIG.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    api.systemctl('stop')
    try:
        write_record(api.CONFIG, dict(owner=owner, interface=name, profile=profile), 0o600)
        write_record(STATE/'policy.json', status, 0o640, (0,account.pw_gid))
        write_record(STATE/'allowed.json', dict(devices=selected, password=version),
                     0o640, (owner, greeter_account.pw_gid))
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


def active_user(api, bus, owner):
    sessions = bus.call_sync(api.LOGIN, '/org/freedesktop/login1', api.LOGIN+'.Manager',
                             'ListSessions', None, None, Gio.DBusCallFlags.NO_AUTO_START, 300, None).unpack()[0]
    # Do not bridge across a fast user switch, even if the configured
    # owner subsequently becomes active during the handoff deadline.
    other = any(seat == 'seat0' and uid not in (owner, pwd.getpwnam('lightdm').pw_uid)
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
    if len(hello) != 5 or hello[0] not in (1,2) or socket.inet_ntoa(hello[1:]) != ip:
        raise ValueError()
    return hello[0]


def forward(channel, peer):
    # Pass one accepted connection, never the listener or the service vault.
    channel.sendmsg([b'C'], [(socket.SOL_SOCKET, socket.SCM_RIGHTS,
                               array.array('i', [peer.fileno()]))])


class Handoff:
    """Renew a transport-only worker for one transition to the service owner."""
    def __init__(self, child, route, ip, policy):
        self.child, self.route = child, route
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
        self.route.close()
        try:
            self.child.stdin.close()
        except OSError:
            pass
        api.stop(self.child)


def supervise(api, bus, account, config):
    path = RUNTIME/'desktop.sock'
    path.unlink(missing_ok=True)
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(path))
    path.chmod(0o666)  # SO_PEERCRED and the active local seat gate admission.
    server.listen(4)
    listener = child = channel = target = ip = None
    route = handoff = None
    ready_at = 0
    refresh = retry = 0
    try:
        while True:
            try:
                now = time.monotonic()
                if now >= refresh:
                    selected = api.address(config['interface'])
                    if ip != selected:
                        if listener:
                            listener.close()
                        listener = None
                        ip = selected
                    refresh = now + 1
                if ip and not listener:
                    listener = socket.socket()
                    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                    listener.bind((ip, 47321))
                    listener.listen(32)
                    listener.setblocking(False)
                seat = api.greeter(bus, account.pw_uid)
                uid = config['owner']
                session = None if seat else active_user(api, bus, uid)
                policy = narrow(config) if seat else None
                wanted = (seat,session,ip,policy) if ip and (session or (seat and policy)) else None
            except (GLib.Error, OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError):
                wanted = None
                session = False
                if listener:
                    listener.close()
                listener = None
                refresh = time.monotonic()+1
                ip = None
            if wanted != target or (child and child.poll() is not None):
                if channel:
                    channel.close()
                if child and route and target and ip == target[2] and not seat and session is not False:
                    try:
                        handoff = Handoff(child, route, ip, target[3])
                        child = route = None
                    except OSError:
                        pass
                api.stop(child)
                if route:
                    route.close()
                    route = None
                child = channel = None
                target = wanted
                retry = 0
            if handoff:
                try:
                    keep = (ip and not seat and handoff.renew(ip, session, narrow(config),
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
                    with tx:
                        child = api.launch((*seat, ip), policy, auth, listener, tx)
                if child:
                    try:
                        child.stdin.write(b'ACTIVE\n')
                        child.stdin.flush()
                    except BrokenPipeError:
                        api.stop(child)
                        route.close()
                        route = None
                        child = None
                        retry = now+1
                time.sleep(.15)
                continue
            ready = select.select([server,listener]+([channel] if channel else []),[],[],.1)[0]
            if channel and channel in ready:
                channel.close()
                channel = None
            if server in ready:
                conn,_ = server.accept()
                try:
                    role = attach(conn, uid, ip)
                    # A running session owns its route until it releases it.
                    if channel:
                        raise ValueError()
                    conn.sendall(b'\1')
                    channel = conn
                    # At login the resident agent can briefly precede the tray.
                    ready_at = time.monotonic() + (5 if role == 2 else .5)
                except (OSError, ValueError):
                    conn.close()
            if listener in ready:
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
        for sock in (server, listener, channel):
            if sock:
                sock.close()
