"""Current-user CLI bridge. GTK owns all session state and policy changes."""
import fcntl
import ipaddress
import json
import math
import os
from pathlib import Path
import socket
import stat
import struct
import threading
import time
from concurrent.futures import Future, TimeoutError

from gi.repository import GLib, Gtk
import access_settings
import updates


def error(code, message):
    return dict(error=code, message=message)


ACCEPTED = dict(accepted=True)
BUSY = error('busy', '当前会话状态不允许此操作')
MISSING = error('not_found', '目标不存在或已结束')
INVALID = error('invalid_args', '命令或参数无效')
FAILED = error('failed', '操作失败，请检查主窗口')


def host_status(app):
    now = time.monotonic()
    peers = []
    for sid, (ip, method, start) in app.members.items():
        peers.append(dict(id=f's{app.session_prefix}-{sid}', ip=ip,
                          auth=method if method in ('code', 'password') else 'trusted',
                          state='connected' if start else 'connecting',
                          duration_s=int(now-start) if start else 0))
    requests = [app.request_info] if app.prompt and app.request_info else []
    left = max(0, math.ceil((app.until or 0)-now))
    if app.stopping:
        state = 'stopping'
    elif peers:
        state = 'hosting'
    elif requests:
        state = 'pending'
    elif left:
        state = 'inviting'
    elif app.pending_invite or (app.child and not app.standby):
        state = 'starting'
    else:
        state = 'standby' if app.child else 'idle'
    return dict(state=state, ip=app.pending_invite or (app.listen_ip if app.child else None),
                sessions=len(peers), max_sessions=16, peers=peers, requests=requests,
                invitation=dict(active=bool(left), expires_in=left), last_error=app.host_error)


def client_status(app):
    if app.pending_view:
        return dict(state='connecting', ip=app.pending_view['ip'], last_error=None)
    state = 'idle'
    if app.viewer:
        state = 'stopping' if app.viewer.closed else 'connected' if app.viewer.connected else 'connecting'
    return dict(state=state, ip=app.viewer_ip if app.viewer else None, last_error=app.viewer_error)


def start_pending(app):
    # Standby must have exited before we can start the other role.
    view, invitation = app.pending_view, app.pending_invite
    app.pending_view = app.pending_invite = None
    if (not app.cli_enabled.get_active() or app.locked or app.editing or app.exiting
            or app.installing or app.viewer or app.child or app.settings.data.get('paused') and invitation):
        if view:
            app.viewer_error = 'cancelled'
        elif invitation:
            app.host_error = 'cancelled'
        app.maintain()
        return BUSY
    if view:
        app.remote_tab.set_active(True)
        app.start_viewer(view)
        return ACCEPTED if app.viewer else FAILED
    if invitation:
        app.show_window()
        if not app.addr.set_active_id(invitation):
            app.host_error = 'host_failed'
            app.maintain()
            return INVALID
        app.launch(invitation, False)
        return ACCEPTED if app.child else FAILED
    app.maintain()
    return MISSING


def dispatch(app, q):
    cmd = q.get('cmd')
    host = host_status(app)
    if cmd == 'status':
        return dict(version=updates.CURRENT, platform='linux', device=socket.gethostname(),
                    management=app.cli_enabled.get_active(), client=client_status(app), host=host)
    if cmd == 'client.status':
        return client_status(app)
    if cmd == 'host.status':
        return host
    if cmd == 'host.interfaces':
        return sorted(app.interfaces())
    if cmd == 'host.sessions':
        return host['peers']
    if cmd == 'host.requests':
        return host['requests']
    if cmd == 'host.invite.status':
        return host['invitation']
    if not app.cli_enabled.get_active():
        return error('disabled', '请在设置中开启命令行管理')
    if app.installing or app.exiting or app.editing:
        return BUSY
    if cmd == 'client.disconnect':
        if app.pending_view:
            app.pending_view = None
        elif app.viewer:
            app.viewer.close()
        else:
            return MISSING
        return ACCEPTED
    if cmd == 'host.invite.cancel' and app.pending_invite:
        app.pending_invite = None
        return ACCEPTED
    if app.stopping:
        return BUSY
    if cmd in ('host.review', 'host.reject'):
        if not app.prompt or app.request_info['id'] != q.get('id'):
            return MISSING
        if cmd == 'host.review':
            app.prompt.present()
        else:
            app.prompt.response(Gtk.ResponseType.CANCEL)
        return ACCEPTED
    if cmd == 'host.disconnect':
        for sid in app.members:
            if q.get('id') == f's{app.session_prefix}-{sid}':
                app.disconnect_peer(None, sid)
                return ACCEPTED
        return MISSING
    if cmd == 'host.disconnect_all':
        if not app.members:
            return MISSING
        app.disconnect()
        return ACCEPTED
    if cmd == 'host.invite.cancel':
        if not app.until or not app.child:
            return MISSING
        app.child.stdin.write(b'CANCEL_INVITE\n')
        return ACCEPTED
    if app.viewer or app.locked or app.prompt or app.until or app.after_stop:
        return BUSY
    if cmd == 'client.connect':
        if app.members or (app.child and not app.standby):
            return BUSY
        mode, code = q.get('mode'), q.get('code')
        if mode == 'trusted':
            return error('unsupported', 'Deepin 控制端支持配对码或长期密码')
        if mode not in ('code', 'password') or not isinstance(code, str):
            return INVALID
        if mode == 'code' and not (len(code) == 8 and code.isascii() and code.isdigit()):
            return INVALID
        if mode == 'password' and (not 6 <= len(code) <= 128 or not code.strip()):
            return INVALID
        app.pending_view = dict(ip=str(ipaddress.IPv4Address(q.get('ip'))), mode=mode, code=code)
    elif cmd == 'host.invite':
        if app.settings.data.get('paused'):
            return BUSY
        if app.members:
            if len(app.members) >= 16 or q.get('ip', app.listen_ip) != app.listen_ip:
                return BUSY
            app.show_window()
            app.invite_again()
            return ACCEPTED
        if app.child and not app.standby:
            return BUSY
        addresses = app.interfaces()
        ip = q.get('ip') or (next(iter(addresses)) if len(addresses) == 1 else None)
        if ip not in addresses:
            return error('invalid_args', '请用 --ip 指定本机地址')
        app.pending_invite = ip
    else:
        return INVALID
    if app.child:
        app.after_stop = lambda: start_pending(app)
        app.stop()
        return ACCEPTED
    return start_pending(app)


class Server:
    def __init__(self, app):
        self.app = app
        directory = Path(os.environ.get('XDG_RUNTIME_DIR', ''))
        info = directory.lstat()
        if (not directory.is_absolute() or not stat.S_ISDIR(info.st_mode)
                or info.st_uid != os.geteuid() or info.st_mode & 0o077):
            raise PermissionError()
        self.lock = (directory / 'mini-remote.lock').open('a')
        fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        path = directory / 'mini-remote.sock'
        path.unlink(missing_ok=True)
        self.listener = socket.socket(socket.AF_UNIX)
        self.listener.bind(str(path))
        path.chmod(0o600)
        self.listener.listen(8)
        threading.Thread(target=self.serve, daemon=True).start()

    def on_main(self, q, future):
        if future.set_running_or_notify_cancel():
            try:
                future.set_result(dispatch(self.app, q))
            except Exception:
                future.set_result(FAILED)
        return False

    def handle(self, conn):
        conn.settimeout(2)
        _, uid, _ = struct.unpack('3i', conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if uid != os.geteuid():
            return
        data = bytearray()
        deadline = time.monotonic()+2
        while not data.endswith(b'\n'):
            packet = conn.recv(4096)
            if not packet or len(data)+len(packet) > 4096 or time.monotonic() > deadline:
                return
            data.extend(packet)
        q = json.loads(data)
        if not isinstance(q, dict):
            return
        if q.get('cmd') == 'devices':
            # mDNS takes about two seconds. Keep it off the GTK thread.
            try:
                fields = ('ip', 'name', 'os', 'idle', 'temporary_only', 'password', 'trusted')
                result = [{k: row[k] for k in fields if k in row}
                          for row in access_settings.helper('--nearby')]
            except Exception:
                result = FAILED
        else:
            future = Future()
            GLib.idle_add(self.on_main, q, future)
            try:
                result = future.result(8)
            except TimeoutError:
                future.cancel()
                result = error('ipc', '主窗口未响应，请检查状态后再试')
        conn.sendall(json.dumps(result, ensure_ascii=False).encode()+b'\n')

    def serve(self):
        while True:
            with self.listener.accept()[0] as conn:
                try:
                    self.handle(conn)
                except (ValueError, RecursionError, OSError):
                    pass
