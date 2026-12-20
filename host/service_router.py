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
    for sid, uid, _, seat, path in sessions:
        if uid != owner or seat != 'seat0':
            continue
        p = bus.call_sync(api.LOGIN, path, 'org.freedesktop.DBus.Properties', 'GetAll',
                          GLib.Variant('(s)', (api.LOGIN+'.Session',)), None,
                          Gio.DBusCallFlags.NO_AUTO_START, 300, None).unpack()[0]
        if (p.get('Id') == sid and p.get('Active') is True and p.get('Class') == 'user'
                and p.get('Remote') is False and p.get('Type') == 'x11'):
            return sid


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


def supervise(api, bus, account, config):
    path = RUNTIME/'desktop.sock'
    path.unlink(missing_ok=True)
    server = socket.socket(socket.AF_UNIX)
    server.bind(str(path))
    path.chmod(0o666)  # SO_PEERCRED and the active local seat gate admission.
    server.listen(4)
    listener = child = channel = target = ip = None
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
                if listener:
                    listener.close()
                listener = None
                refresh = time.monotonic()+1
                ip = None
            if wanted != target or (child and child.poll() is not None):
                if channel:
                    channel.close()
                api.stop(child)
                child = channel = None
                target = wanted
                retry = 0
            if not target:
                time.sleep(.2)
                continue
            if seat:
                if child is None and now >= retry:
                    auth = Path('/run/lightdm/lightdm/xauthority')
                    if not auth.is_file():
                        auth = Path(account.pw_dir)/'.Xauthority'
                    child = api.launch((*seat, ip), policy, auth, listener)
                if child:
                    try:
                        child.stdin.write(b'ACTIVE\n')
                        child.stdin.flush()
                    except BrokenPipeError:
                        api.stop(child)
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
                    attach(conn, uid, ip)
                    # A running session owns its route until it releases it.
                    if channel:
                        raise ValueError()
                    conn.sendall(b'\1')
                    channel = conn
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
        api.stop(child)
        for sock in (server, listener, channel):
            if sock:
                sock.close()
