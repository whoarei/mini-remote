"""Current-user CLI bridge. GTK owns all session state and policy changes."""
import base64
import fcntl
import ipaddress
import json
import os
import queue
from pathlib import Path
import socket
import stat
import struct
import subprocess
import threading
import time
from concurrent.futures import Future, TimeoutError

from gi.repository import GLib, Gtk
import access_settings
import clipboard_text
import updates
import diagnostics
from host_session import host_status


def error(code, message):
    return dict(error=code, message=message)


ACCEPTED = dict(accepted=True)
BUSY = error('busy', '当前会话状态不允许此操作')
MISSING = error('not_found', '目标不存在或已结束')
INVALID = error('invalid_args', '命令或参数无效')
FAILED = error('failed', '操作失败，请检查主窗口')


def client_sessions(app):
    rows = []
    for sid, viewer in app.viewers.items():
        state = 'stopping' if viewer.closed else 'connected' if viewer.connected else 'connecting'
        rows.append(dict(id=sid, state=state, ip=viewer.ip or None, last_error=None))
    if app.pending_view:
        rows.append(dict(id=app.pending_sid, state='connecting', ip=app.pending_view['ip'], last_error=None))
    return rows


def client_status(app):
    rows = client_sessions(app)
    if len(rows) == 1:
        return rows[0]
    return dict(state='multiple' if rows else 'idle', count=len(rows), ip=None, last_error=app.viewer_error)


def route_client(app, q):
    cmd = q['cmd']
    target = q.get('target')
    rows = client_sessions(app)
    matches = [row for row in rows if target is None or target in (row['id'], row['ip'])]
    if len(matches) > 1:
        return dict(error='ambiguous_session', message='请通过 -s 指定唯一的会话编号', sessions=matches)
    if not matches:
        if target is not None or cmd == 'client.disconnect':
            return MISSING
        if cmd == 'client.status':
            return client_status(app)
        return error('not_ready', '远控会话未连接')
    row = matches[0]
    sid = row['id']
    if cmd == 'client.status':
        return row
    if cmd == 'client.disconnect':
        if sid == app.pending_sid:
            app.pending_view = app.pending_sid = None
        else:
            app.viewers[sid].close()
        return dict(accepted=True, session=sid)
    result = viewer_command(app.viewers.get(sid), q)
    if isinstance(result, dict) and 'error' not in result:
        return dict(result, session=sid)
    return result


def start_pending(app):
    # Standby must have exited before we can start the other role.
    view, invitation, sid = app.pending_view, app.pending_invite, app.pending_sid
    app.pending_view = app.pending_invite = app.pending_sid = None
    if (not app.cli_enabled.get_active() or app.locked or app.editing or app.exiting
            or app.installing or app.child or (app.viewer or app.settings.data.get('paused')) and invitation):
        if view:
            app.viewer_error = 'cancelled'
        elif invitation:
            app.host_error = 'cancelled'
        app.maintain()
        return BUSY
    if view:
        app.remote_tab.set_active(True)
        return dict(accepted=True, session=sid) if app.start_viewer(view, sid) else FAILED
    if invitation:
        app.show_window(tab=app.host_tab)
        if not app.addr.set_active_id(invitation):
            app.host_error = 'host_failed'
            app.maintain()
            return INVALID
        app.launch(invitation, False)
        return ACCEPTED if app.child else FAILED
    app.maintain()
    return MISSING


def viewer_command(v, q):
    if not v or v.closed or not v.connected:
        return error('not_ready', '远控会话未连接')
    cmd = q['cmd']
    gen = f'{v.generation:x}-{v.epoch}'
    age = round((time.monotonic()-v.last)*1000)
    ready = bool(v.enabled and v.received and not v.busy and v.frame and age < 1000)
    watch = getattr(v,'watch',False)
    if watch and cmd in ('client.select','client.input','client.text'):
        return error('read_only','仅观看，不能操作对方桌面')
    if cmd == 'client.displays':
        return dict(displays=v.displays, dual=v.dual, view=v.view, selected=v.target, input_ready=ready and not watch)
    if cmd == 'client.stats':
        return dict(view=v.view, selected=v.target, generation=gen, input_ready=ready and not watch, text_supported=v.text_supported,
                    width=getattr(v, 'w', 0), height=getattr(v, 'h', 0), frame_age_ms=age,
                    codec='h265' if v.hevc else 'h264', quality=v.quality.get_active_id(),
                    fps=v.fps, kbps=v.kbps, rtt_ms=v.rtt)
    if not ready:
        return error('not_ready', '等待首帧和选屏确认')
    if cmd == 'client.select':
        display = q.get('display')
        if display != v.view and not v.screens.set_active_id(str(display)):
            return INVALID
        return dict(accepted=True, view=display)
    if q.get('generation') != gen:
        return error('stale_frame', '视图已变化，请重新截图')
    if cmd == 'client.text':
        return clipboard_text.send(v, q)
    if cmd in ('client.snapshot', 'client.probe'):
        # Keep a reference to the immutable frame. Encode it off the GTK thread.
        return (v.frame, dict(view=v.view, width=v.w, height=v.h, generation=gen))
    if cmd != 'client.input':
        return INVALID
    events = q.get('events')
    if not isinstance(events, list) or not 1 <= len(events) <= 32:
        return INVALID
    batch = []
    sequence = v.sequence
    for ev in events:
        if not isinstance(ev, dict) or type(ev.get('down')) is not bool:
            return INVALID
        if 'scan' in ev:
            if type(ev['scan']) is not int or not 1 <= ev['scan'] <= 0x15d:
                return INVALID
            batch.append(dict(t='key', scan=ev['scan'], down=ev['down']))
        else:
            if any(type(ev.get(k)) is not int or not 0 <= ev[k] <= limit
                   for k, limit in [('x', 65535), ('y', 65535), ('button', 7)]):
                return INVALID
            sequence += 1
            batch.append(dict(t='mouse', x=ev['x'], y=ev['y'], seq=sequence,
                              button=ev['button'], down=ev['down']))
    if v.input.qsize()+len(batch) > v.input.maxsize:
        return BUSY
    v.sequence = sequence
    for event in batch:
        v.input.put_nowait(dict(event, epoch=v.epoch, id=v.target))
    return ACCEPTED


def encode_frame(frame, result, probe):
    width, height = result['width'], result['height']
    data, stride = frame.get_pixels(), frame.get_rowstride()
    if probe:
        sample = bytes(data[(y*height//36)*stride+(x*width//64)*3+c]//16
                       for y in range(36) for x in range(64) for c in range(3))
        return dict(sample=base64.b64encode(sample).decode('ascii'))
    if stride != width*3:
        data = b''.join(data[y*stride:y*stride+width*3] for y in range(height))
    result['pixels'] = base64.b64encode(data).decode('ascii')
    return result


def dispatch(app, q):
    cmd = q.get('cmd')
    if cmd == 'client.route':
        cmd = q.get('operation')
        if (cmd not in ('client.status', 'client.disconnect', 'client.stats', 'client.displays',
                        'client.select', 'client.snapshot', 'client.probe', 'client.input', 'client.text')
                or not isinstance(q.get('target'), str) or not q['target']):
            return INVALID
        q = dict(q, cmd=cmd)
    host = host_status(app)
    if cmd == 'status':
        return dict(version=updates.CURRENT, platform='linux', device=app.device_name,
                    management=app.cli_enabled.get_active(), client=client_status(app),
                    clients=client_sessions(app), host=host)
    if cmd == 'client.sessions':
        return client_sessions(app)
    if cmd in ('client.status', 'client.stats', 'client.displays'):
        return route_client(app, q)
    cfg = app.settings.data
    devices = cfg.get('devices', {})
    if cmd == 'doctor':
        try:
            addresses = sorted(app.interfaces())
        except (OSError, ValueError, subprocess.SubprocessError):
            addresses = []
        return dict(version=updates.CURRENT, platform='linux', role=q.get('role', 'both'),
                    diagnostics=diagnostics.snapshot(app),
                    management=app.cli_enabled.get_active(), addresses=addresses, lan=bool(addresses),
                    client=client_status(app)['state'], host=host['state'], paused=host['paused'],
                    helper=os.access(access_settings.HOST, os.X_OK), x11=bool(os.getenv('DISPLAY')),
                    policy_readable=not app.settings.error, unlocked=app.unlocked())
    if cmd == 'host.stats':
        return [dict(id=f's{app.session_prefix}-{sid}', stats=app.stream_stats.get(sid)) for sid in app.members]
    if cmd == 'host.access.status':
        return dict(temporary_only=False, paused=host['paused'], confirm=False, clipboard=app.clipboard_enabled.get_active(),
                    password=bool(cfg.get('password')), trusted_devices=len(devices),
                    trust_enabled=bool(cfg.get('trust')), policy_readable=not app.settings.error)
    if cmd == 'host.password.status':
        return dict(supported=True, enabled=bool(cfg.get('password')))
    if cmd == 'host.trust.list':
        return [dict(id=access_settings.fingerprint(key), name=name, suspended=key in cfg.get('blocked', []))
                for key, name in devices.items()]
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
    if cmd in ('client.select', 'client.snapshot', 'client.probe', 'client.input', 'client.text', 'client.disconnect'):
        if app.locked and cmd != 'client.disconnect':
            return BUSY
        return route_client(app, q)
    if cmd == 'client.disconnect_all':
        if not app.pending_view and not app.viewers:
            return MISSING
        app.pending_view = app.pending_sid = None
        app.close_viewers()
        return ACCEPTED
    if cmd == 'host.invite.cancel' and app.pending_invite:
        app.pending_invite = None
        return ACCEPTED
    if app.stopping:
        return BUSY
    if cmd in ('host.stop', 'host.pause', 'host.resume'):
        if cmd != 'host.resume':
            app.chat.dismiss_control()
        if cmd == 'host.stop':
            app.cli_stopped = True
            app.listener_recovered()
            app.stop()
        elif app.settings.error:
            return FAILED
        else:
            paused = cmd == 'host.pause'
            if not paused and app.locked:
                return BUSY
            app.cli_stopped = False
            if bool(cfg.get('paused')) != paused:
                app.pause_access()
            elif not paused:
                app.maintain()
            if app.settings.error:
                return FAILED
        return ACCEPTED
    if cmd in ('host.trust.suspend', 'host.trust.revoke', 'host.access.settings'):
        if app.viewer or app.members or app.prompt or app.until or app.locked or app.after_stop:
            return BUSY
        if cmd == 'host.access.settings':
            app.configure()
            return ACCEPTED
        matches = [key for key in devices if access_settings.fingerprint(key) == q.get('id')]
        if len(matches) != 1 or app.settings.error:
            return MISSING
        action = 'pause' if cmd == 'host.trust.suspend' else 'remove'
        app.settings.edit(dict(op='device', id=q['id'], action=action))
        app.retry = None
        app.stop()
        app.sync_access()
        app.maintain()
        return ACCEPTED
    if cmd in ('host.review', 'host.reject'):
        if app.chat.control_dialog and 'r-'+app.chat.incoming['sid'] == q.get('id'):
            if cmd == 'host.review':
                app.chat.control_dialog.present()
            else:
                app.chat.dismiss_control()
            return ACCEPTED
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
    if app.locked or app.prompt or app.until or app.after_stop or app.pending_view:
        return BUSY
    if cmd == 'client.connect':
        if app.members or (app.child and not app.standby):
            return BUSY
        mode, code = q.get('mode'), q.get('code')
        ip = str(ipaddress.IPv4Address(q.get('ip')))
        if app.find_control(dict(ip=ip, id=q.get('_resolved'))):
            return error('busy', '已有该设备的远控会话，请用 client sessions 查看')
        if mode == 'trusted' and not q.get('_resolved'):
            return error('not_found', '找不到唯一的已绑定在线设备')
        if mode not in ('code', 'password', 'trusted') or not isinstance(code or '', str):
            return INVALID
        code = code or ''
        if mode == 'code' and not (len(code) == 8 and code.isascii() and code.isdigit()):
            return INVALID
        if mode == 'password' and (not 6 <= len(code) <= 128 or not code.strip()):
            return INVALID
        app.pending_view = dict(ip=ip, mode=mode, code=code)
        if mode=='trusted':
            app.pending_view['id']=q['_resolved']
            if q.get('_identity'):
                app.pending_view['identity']=True
        app.pending_sid = app.new_client_id()
    elif cmd == 'host.invite':
        if app.viewers or host['paused']:
            return BUSY
        if app.members:
            if len(app.members) >= 16 or q.get('ip', app.listen_ip) != app.listen_ip:
                return BUSY
            app.show_window(tab=app.host_tab)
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
        return dict(accepted=True, session=app.pending_sid) if app.pending_view else ACCEPTED
    return start_pending(app)


class Server:
    def __init__(self, app):
        self.app = app
        self.listeners = []
        app.cli_enabled.connect('notify::active', lambda *_: self.publish())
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

    def snapshot(self):
        return (json.dumps(dispatch(self.app, dict(cmd='status')), ensure_ascii=False)+'\n').encode()

    def publish(self):
        if not self.listeners:
            return
        data = self.snapshot()
        for stream in list(self.listeners):
            try:
                stream.put_nowait(data)
            except queue.Full:
                self.listeners.remove(stream)

    def subscribe(self, conn):
        if len(self.listeners) >= 8:
            try:
                conn.sendall(b'{"error":"busy","message":"too many subscribers"}\n')
            except OSError:
                pass
            conn.close()
            return False
        stream = queue.Queue(64)
        stream.put_nowait(self.snapshot())
        self.listeners.append(stream)
        def remove():
            if stream in self.listeners:
                self.listeners.remove(stream)
            return False
        def write():
            try:
                with conn:
                    while stream in self.listeners:
                        try:
                            line = stream.get(timeout=3)
                        except queue.Empty:
                            line = b'\n'
                        conn.sendall(line)
            except OSError:
                pass
            finally:
                GLib.idle_add(remove)
        threading.Thread(target=write, daemon=True).start()
        return False

    def on_main(self, q, future):
        if future.set_running_or_notify_cancel():
            try:
                result = dispatch(self.app, q)
                if isinstance(result, dict) and result.get('accepted') and q.get('operation', q.get('cmd')) not in ('client.input','client.select'):
                    self.publish()
                if isinstance(result, Future):
                    result.add_done_callback(lambda inner: future.set_result(inner.result()))
                else:
                    future.set_result(result)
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
        if q.get('cmd') == 'subscribe':
            GLib.idle_add(self.subscribe, conn.dup())
            return
        if q.get('cmd') in ('host.displays', 'host.audio.devices', 'host.capabilities'):
            try:
                info = access_settings.helper('--audio-settings')
                if q['cmd'] == 'host.displays':
                    result = info['displays']
                elif q['cmd'] == 'host.audio.devices':
                    result = [dict(id=d['id'], name=d['name']) for d in info['devices']]
                else:
                    result = dict(displays=len(info['displays']), codecs=['h264', 'h265'],
                                  max_sessions=16, temporary_only=False,
                                  audio_enabled=info['config']['enabled'], audio_devices=len(info['devices']))
            except Exception:
                result = FAILED
        elif q.get('cmd') == 'devices':
            # mDNS takes about two seconds. Keep it off the GTK thread.
            try:
                fields = ('ip', 'name', 'os', 'idle', 'temporary_only', 'password', 'trust_paused',
                          'chat_reachable', 'control_reachable')
                known = set(access_settings.helper('--known'))
                result = []
                for row in access_settings.helper('--nearby'):
                    saved = row.get('id') in known
                    trusted = bool(saved and (row.get('trust_status') or row.get('trusted'))
                                   and not row.get('trust_paused'))
                    result.append({k: row[k] for k in fields if k in row} | dict(saved=saved, trusted=trusted))
            except Exception:
                result = FAILED
        else:
            q.pop('_resolved',None)
            q.pop('_identity',None)
            if q.get('cmd')=='client.connect' and q.get('mode')=='trusted':
                try:
                    known=set(access_settings.helper('--known'))
                    matches=[d for d in access_settings.helper('--nearby')
                             if d.get('ip')==q.get('ip') and (d.get('trust_status') or d.get('trusted')) and d.get('id') in known]
                    if len(matches)==1:
                        q['_resolved']=matches[0]['id']
                        q['_identity']=matches[0].get('identity',False)
                except (ValueError, OSError,subprocess.SubprocessError):
                    pass
            future = Future()
            GLib.idle_add(self.on_main, q, future)
            try:
                result = future.result(8)
            except TimeoutError:
                future.cancel()
                result = error('ipc', '主窗口未响应，请检查状态后再试')
        if q.get('cmd') == 'doctor' and isinstance(result, dict) and 'diagnostics' in result:
            result['diagnostics'] = diagnostics.collect(result['diagnostics'])
        if isinstance(result, tuple):
            result = encode_frame(*result, q.get('operation', q['cmd']) == 'client.probe')
        conn.sendall(json.dumps(result, ensure_ascii=False).encode()+b'\n')

    def serve(self):
        while True:
            with self.listener.accept()[0] as conn:
                try:
                    self.handle(conn)
                except (ValueError, RecursionError, OSError):
                    pass
