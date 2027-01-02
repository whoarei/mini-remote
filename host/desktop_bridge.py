"""Linux platform adapters for the Tauri launcher, over private stdio pipes.

No application pages or network listeners here. Only the native viewer,
session indicator, desktop notifications and fixed system integrations.
"""
from concurrent.futures import Future
import json
from pathlib import Path
import os
import subprocess
import sys
import threading
import time

import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
from gi.repository import Gio, GLib

ROOT = Path(__file__).resolve().parent
HOST = ROOT / 'mini-host'
sys.path.insert(0, str(ROOT))


def output(value):
    print(json.dumps(value, ensure_ascii=False), flush=True)


def prop(proxy, name):
    if proxy and proxy.get_name_owner():
        value = proxy.get_cached_property(name)
        if value is not None:
            return value.unpack()


def warm_media():
    """Populate the per-user plugin registry before the first frame deadline."""
    cache = Path(GLib.get_user_cache_dir())/'gstreamer-1.0'
    if not os.getuid() or any(cache.glob('registry.*.bin')):
        return

    def scan():
        # Isolate plugin discovery from the lock monitor. Do not create a
        # pipeline or open the display, microphone, or any capture device.
        try:
            subprocess.run([sys.executable, '-I', '-c',
                            'import gi; gi.require_version("Gst","1.0"); '
                            'from gi.repository import Gst; Gst.init(None)'],
                           stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                           timeout=20, check=False)
        except (OSError, subprocess.SubprocessError):
            pass  # The actual viewer/encoder will still try normally.
    threading.Thread(target=scan, daemon=True).start()


def monitor():
    """Pin the logind session, and also observe Deepin's independent lock."""
    from service_router import greeter_account
    greeter = greeter_account() is not None
    flags = Gio.DBusProxyFlags.GET_INVALIDATED_PROPERTIES
    service, iface = 'org.freedesktop.login1', 'org.freedesktop.login1.Session'
    loop = GLib.MainLoop()
    session = dde = None
    try:
        session = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM, flags, None,
                   service, '/org/freedesktop/login1/session/auto', iface, None)
        if prop(session, 'Id'):
            path, = session.get_connection().call_sync(service, '/org/freedesktop/login1',
                service+'.Manager', 'GetSession', GLib.Variant('(s)', (prop(session, 'Id'),)),
                GLib.VariantType.new('(o)'), Gio.DBusCallFlags.NONE, 2000, None).unpack()
            session = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM, flags, None,
                       service, path, iface, None)
    except GLib.Error:
        session = None
    try:
        dde = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SESSION,
              flags | Gio.DBusProxyFlags.DO_NOT_AUTO_START, None, 'org.deepin.dde.SessionManager1',
              '/org/deepin/dde/SessionManager1', 'org.deepin.dde.SessionManager1', None)
    except GLib.Error:
        pass
    managed = bool(prop(session, 'Id'))
    pending = False

    def notify(*_):
        sid = prop(session, 'Id')
        locked = prop(session, 'LockedHint')
        if not managed:
            state = 'INACTIVE' if prop(dde, 'Locked') or pending else 'UNMANAGED'
        elif not sid or prop(session, 'Active') is not True or locked is None:
            state = 'INACTIVE'
        elif locked or prop(dde, 'Locked'):
            state = 'LOCKED'
        else:
            state = 'LOCKING' if pending else 'OPEN'
        # Xwayland may provide DISPLAY, but does not own the user's desktop.
        # Viewing and chat do not require the local X11 capture capability.
        x11 = (prop(session, 'Type') == 'x11' and prop(session, 'Remote') is False
               and (prop(session, 'Seat') or ('',))[0] == 'seat0'
               and (prop(session, 'User') or (None,))[0] == os.getuid())
        output(dict(state=state, session=sid, x11=x11, greeter=greeter))

    def signal(proxy, sender, name, args):
        nonlocal pending
        if proxy is session and name in ('Lock', 'Unlock'):
            pending = name == 'Lock' and not (prop(session, 'LockedHint') or prop(dde, 'Locked'))
        elif proxy is dde and name == 'LockedChanged':
            proxy.set_cached_property('Locked', args.get_child_value(0))
            pending = False
        else:
            return
        notify()

    def changed(proxy, values, invalidated):
        nonlocal pending
        if ('LockedHint' if proxy is session else 'Locked') in values.unpack():
            pending = False
        notify()

    for proxy in (session, dde):
        if proxy:
            proxy.connect('g-signal', signal)
            proxy.connect('g-properties-changed', changed)
            proxy.connect('notify::g-name-owner', notify)
    GLib.io_add_watch(sys.stdin, GLib.IO_HUP | GLib.IO_ERR, lambda *_: loop.quit())
    notify()
    if managed and prop(session, 'Type') == 'x11' and prop(session, 'Active'):
        warm_media()
    loop.run()


def lines(stream):
    # Avoid holding Python's buffered stdin lock when the window is closed
    # while the parent still has its command pipe open.
    pending = b''
    while block := os.read(stream.fileno(), 16384):
        *complete, pending = (pending + block).split(b'\n')
        for line in complete:
            yield line.decode('utf-8')
    if pending:
        yield pending.decode('utf-8')


def reader(stream, callback, ended):
    def run():
        try:
            for line in stream:
                GLib.idle_add(callback, line)
        finally:
            GLib.idle_add(ended)
    threading.Thread(target=run, daemon=True).start()


class Flag:
    def __init__(self, enabled):
        self.enabled = enabled

    def get_active(self):
        return self.enabled


class Label:
    def __init__(self, change):
        self.set_text = change


def application():
    from gi.repository import Gtk
    app = Gtk.Application(flags=Gio.ApplicationFlags.NON_UNIQUE)
    if not app.register():
        raise RuntimeError()
    return app


def viewer(request):
    from remote_view import Viewer
    from viewer_commands import viewer_command, encode_frame
    app = application()
    loop = GLib.MainLoop()
    app.cli_enabled = Flag(True)
    app.locked = False
    # A screenshot can be many MiB. An unbuffered pipe write releases the
    # GIL and can interleave with the GTK stats timer, corrupting both lines.
    write_lock = threading.Lock()

    def emit(*parts):
        with write_lock:
            print(*parts, flush=True)

    app.remote_hint = Label(lambda _: emit('ACCESS_ONCE'))
    app.session_info = Label(lambda _: emit('STATS', app.viewer.fps, app.viewer.rtt))
    app.refresh_viewers = lambda: emit('CONNECTED', app.viewer.ip)
    app.refresh_binding_state = lambda: None
    app.result = 0

    def done(v, message):
        if not v.connected or message not in (None, '远程会话已结束'):
            app.result = 1
            emit((message or '无法连接').replace('\n', ' '))
        loop.quit()

    app.viewer_done = done
    sid = request.pop('clientId')
    request['utf8_name'] = request.pop('utf8Name', False)
    v = app.viewer = Viewer(app, request)
    # The launcher sends the actual user policy on this pipe after startup.
    v.set_clipboard(False, local=True)
    app.viewers = {sid: v}

    def handle(line):
        if line == 'FOCUS':
            v.window.present()
        elif line.startswith('CLIPBOARD '):
            v.set_clipboard(line in ('CLIPBOARD ON', 'CLIPBOARD TEXT', 'CLIPBOARD AUTO'), local=True,
                            files=line in ('CLIPBOARD ON', 'CLIPBOARD AUTO'), auto=line == 'CLIPBOARD AUTO')
        elif line == 'STOP':
            v.close()
        elif line.startswith('CLI '):
            _, token, payload = line.split(' ', 2)
            q = json.loads(payload)

            def respond(value):
                emit('CLI', token, json.dumps(value, separators=(',', ':')))

            try:
                reply = viewer_command(v, q)
                if isinstance(reply, Future):
                    reply.add_done_callback(lambda f: respond(f.result()))
                elif isinstance(reply, tuple):
                    def encode():
                        respond(encode_frame(*reply, q['cmd'] == 'client.probe'))
                    threading.Thread(target=encode, daemon=True).start()
                else:
                    respond(reply)
            except (KeyError, TypeError, ValueError):
                respond(dict(error='invalid_args', message='无效的操作'))
        return False

    reader(commands, handle, lambda: (v.close(), False)[1])
    loop.run()
    return app.result


def host(policy):
    from gi.repository import Gdk, Gtk
    import clipboard_text
    import session_bar
    app = application()
    loop = GLib.MainLoop()
    provider = Gtk.CssProvider()
    provider.load_from_data(session_bar.CSS)
    Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, 600)
    app.members = {}
    app.clipboard_enabled = Flag(False)
    app.locked = bool(policy.get('locked'))
    app.stopping = app.prompt = False
    child = app.child = subprocess.Popen([HOST, *sys.argv[2:]], stdin=subprocess.PIPE,
                                          stdout=subprocess.PIPE, bufsize=0)

    def command(line):
        if line.startswith('DESKTOP '):
            app.locked = line != 'DESKTOP OPEN'
        elif line.startswith('CLIPBOARD '):
            app.clipboard_enabled.enabled = line in ('CLIPBOARD ON', 'CLIPBOARD TEXT')
            app.files_enabled = line == 'CLIPBOARD ON'
        if line in ('STOP', 'DISCONNECT_ALL', 'UPDATE_STOP'):
            app.stopping = True
            GLib.timeout_add(2000, terminate)
        try:
            child.stdin.write((line+'\n').encode())
        except OSError:
            terminate()
        return False

    def terminate():
        if child.poll() is None:
            child.kill()
        return False

    app.disconnect = lambda *_: command('DISCONNECT_ALL')
    app.disconnect_peer = lambda _, sid: command('DISCONNECT '+sid)
    app.input_action = lambda action: command('INPUT ' + action)
    bar = session_bar.SessionBar(app)

    def event(line):
        if line.startswith('CLIPBOARD ') and '--background' in sys.argv:
            # The resident worker tracks the logged-in user's saved choice.
            app.clipboard_enabled.enabled = line in ('CLIPBOARD ON', 'CLIPBOARD TEXT')
            app.files_enabled = line == 'CLIPBOARD ON'
            return False
        if line.startswith('CLIP '):
            clipboard_text.host_request(app, child, line)
            return False
        fields = line.split()
        if not fields:
            return False
        kind = fields[0]
        if kind == 'INPUT':
            bar.input_status(int(fields[1]), fields[2], int(fields[3]))
            if app.members:
                bar.update(app.members)
            return False
        if kind == 'APPROVE':
            app.prompt = True
        elif kind in ('REJECTED', 'ADMITTED'):
            app.prompt = False
        if kind == 'ADMITTED':
            label = '中继 · #' + fields[2] if fields[1].startswith('中继·') else fields[1]
            app.members[fields[2]] = (label, fields[3], None)
        elif kind == 'CONNECTED' and fields[1] in app.members:
            address, method, _ = app.members[fields[1]]
            app.members[fields[1]] = (address, method, time.monotonic())
        elif kind == 'LEFT':
            app.members.pop(fields[1], None)
            if not app.members:
                bar.clear()
        if kind in ('ADMITTED', 'CONNECTED', 'LEFT') and app.members:
            bar.update(app.members)
        print(line)
        return False

    def timer():
        if app.members:
            bar.update_elapsed(app.members)
        return True

    try:
        command(json.dumps(policy))
        reader(commands, command, lambda: command('STOP'))
        reader(lines(child.stdout), event, loop.quit)
        GLib.timeout_add(500, timer)
        loop.run()
        return child.wait(timeout=2)
    finally:
        terminate()
        bar.clear()


def file_dialog(save, request):
    from gi.repository import Gtk
    dialog = Gtk.FileChooserNative.new('另存为' if save else '选择文件', None,
        Gtk.FileChooserAction.SAVE if save else Gtk.FileChooserAction.OPEN,
        '保存' if save else '选择', '取消')
    if save:
        dialog.set_current_name(request['name'])
        dialog.set_do_overwrite_confirmation(True)
    else:
        dialog.set_select_multiple(True)
        if request['images']:
            images = Gtk.FileFilter()
            images.set_name('图片')
            images.add_mime_type('image/*')
            dialog.add_filter(images)
    if dialog.run() != Gtk.ResponseType.ACCEPT:
        return None if save else []
    if save:
        dest = Path(dialog.get_filename())
        return [str(dest.parent), dest.name]
    return dialog.get_filenames()


def rpc(op, value):
    if op == '--autostart':
        import autostart
        if type(value) is bool:
            autostart.save(value)
        return autostart.enabled()
    if op == '--login-status':
        from login_status import status
        return status()
    if op == '--login-configure':
        result = subprocess.run(['/usr/bin/pkexec', '--disable-internal-agent',
            '/usr/lib/mini-remote/login_service.py', 'configure'],
            input=json.dumps(value).encode(), stdout=subprocess.DEVNULL, timeout=120)
        if result.returncode:
            return dict(error='未获得管理员授权' if result.returncode in (126,127) else '请检查登录服务和网卡')
        subprocess.run(['/usr/bin/systemctl','--user','daemon-reload'], timeout=10, stdout=subprocess.DEVNULL)
        verb = 'stop' if value['action']=='disable' else 'restart'
        result = subprocess.run(['/usr/bin/systemctl','--user',verb,'mini-remote-desktop.service'],
                                timeout=15, stdout=subprocess.DEVNULL)
        if result.returncode and verb != 'stop':
            return dict(error='已配置服务，后台桌面代理未启动，请重新登录后检查')
        return True
    if op == '--audio-settings':
        info = json.loads(subprocess.check_output([HOST,op], timeout=8))
        return [dict(config=info['config'], devices=info['devices'], codecs=info.get('codecs', ['h264'])),
                info['displays']]
    if op == '--audio-save':
        subprocess.run([HOST,op], input=json.dumps(value).encode(), check=True, timeout=8)
        return True
    if op in ('--choose','--save-as'):
        return file_dialog(op == '--save-as', value)
    if op == '--paste-files':
        from gi.repository import Gtk, Gdk
        uris = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_uris() or []
        return [p for uri in uris if uri.startswith('file:///')
                and (p := Gio.File.new_for_uri(uri).get_path()) and Path(p).is_file()]
    if op == '--confirm-exit':
        from gi.repository import Gtk
        dlg = Gtk.MessageDialog(modal=True, text='退出并断开所有连接？', message_type=Gtk.MessageType.QUESTION)
        dlg.add_buttons('取消',Gtk.ResponseType.CANCEL,'退出',Gtk.ResponseType.OK)
        dlg.set_default_response(Gtk.ResponseType.CANCEL)
        return dlg.run() == Gtk.ResponseType.OK
    if op.endswith('-update'):
        import updates
        if op == '--check-update':
            release = updates.check()
            return vars(release) if release else None
        release = updates.Release(**value['release'])
        directory = Path(value['directory'])
        if op == '--download-update':
            updates.download(release, directory, threading.Event())
            try:
                previous = updates.check(rollback=True)
                updates.download(previous, directory, threading.Event())
                return vars(previous)
            except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError):
                return dict(error='未能获取并校验当前版本的恢复包，已保留连接')
        return True
    raise ValueError()


if __name__ == '__main__':
    op = sys.argv[1]
    if op == '--resident':
        import resident
        resident.run()
    elif op == '--monitor':
        monitor()
    else:
        commands = lines(sys.stdin)
        value = json.loads(next(commands))
        if op == '--host':
            sys.exit(host(value))
        if op == '--worker':
            sys.exit(viewer(value))
        try:
            output(rpc(op, value))
        except (OSError, ValueError, subprocess.SubprocessError):
            output(dict(error='无法完成操作，请检查网络和系统组件'))
