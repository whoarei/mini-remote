"""Two independent GTK/Xvfb desktops, real encrypted RTC, temporary clipboards."""
import json
import os
from pathlib import Path
import runpy
import secrets
import socket
import sys
import time
from desktop_test import Desktop

assert os.environ['DISPLAY'] != ':0' and os.environ['LAB_IP'] == '192.168.88.1'
assert os.environ['LAB_INPUT'] == 'xvfb' and os.geteuid() == 0
if __name__ != 'text_host':
    # The two desktops need distinct identities even though the harness
    # shares temporary files to coordinate the clipboard checks.
    os.environ['XDG_CONFIG_HOME'] = str(Path.home()/'controller-config')
    os.environ['XDG_DATA_HOME'] = str(Path.home()/'controller-data')
sys.path.insert(0, str(Path(__file__).resolve().parent / 'fixtures/gtk'))
sys.path.insert(0,str(Path('host').resolve()))
m = runpy.run_path('build/fixtures/gtk/mini-remote.py', run_name='text_test')
m['access_settings'].HOST = m['remote_view'].HOST = Path(os.environ['LAB_BIN'])
m['user_store'].HOST = m['access_settings'].HOST
gtk, glib = m['Gtk'], m['GLib']
app = m['RemoteApp']()
app.set_application_id('com.mini.Remote.TextTest')
assert app.register()
app.activate()
desktop = Desktop(app)
context = glib.MainContext.default()
clip = gtk.Clipboard.get(m['Gdk'].SELECTION_CLIPBOARD)
root = Path.home()


def wait(condition, timeout=12):
    start = time.monotonic()
    while not condition():
        if time.monotonic()-start > timeout:
            raise AssertionError('Timed out waiting for isolated text test')
        context.iteration(False)
        time.sleep(.003)


def login_host():
    """An isolated local X server stands in for the LightDM greeter."""
    import login_service as service
    import threading
    from types import SimpleNamespace
    from unittest.mock import patch
    password = secrets.token_urlsafe(24)
    record = m['access_settings'].helper('--password', password)
    service.HOST = os.environ['LAB_BIN']
    target = ('lab-seat', os.environ['DISPLAY'])
    account = SimpleNamespace(pw_uid=120, pw_dir=root)
    launch = service.launch
    changed = threading.Event()
    ended = threading.Event()
    workers = []

    def virtual_seat(*_):
        if ended.is_set():
            raise StopIteration()
        return None if changed.is_set() else target

    def virtual_host(info, record, _auth):
        child = launch(info, record, os.environ['XAUTHORITY'])
        workers.append(child)
        return child

    def run():
        with patch.object(service, 'greeter', virtual_seat), patch.object(service, 'launch', virtual_host):
            try:
                service.supervise(None, account, dict(interface='mr1', password=record))
            except StopIteration:
                pass

    win = gtk.Window()
    entry = gtk.Entry()
    win.add(entry)
    win.show_all()
    win.present()
    entry.grab_focus()
    win.get_window().focus(0)
    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    try:
        import subprocess
        def listening():
            return bool(subprocess.check_output(['ss', '-Hlnt', 'sport = :47321']).strip())
        wait(lambda: entry.has_focus() and workers and listening())
        print('login-test ' + password, flush=True)
        wait(lambda: entry.get_text() == 'g')
        assert len(workers) == 1 and (root/'locked-capture').exists()
        wait(lambda: not listening())
        changed.set()
        wait(lambda: workers[0].poll() is not None, 2)
        assert not listening()
        (root/'greeter-stopped').touch()
    finally:
        ended.set()
        thread.join(3)
        win.destroy()


def handoff_host(policy):
    """Use the new user's GTK selection and file manager on the existing peer."""
    import sqlite3
    import subprocess
    import clipboard_text
    import desktop_bridge
    from types import SimpleNamespace
    worker = [os.environ['LAB_BIN'], os.environ['LAB_IP'], '--access', '--routed']
    background = os.getenv('LAB_RESIDENT') == '1'
    if background:
        worker.append('--background')
    with subprocess.Popen(worker, stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0) as child:
        agent = SimpleNamespace(child=child, members=set(), stopping=False, locked=False,
                                prompt=False, clipboard_enabled=desktop_bridge.Flag(not background))

        def share(on):
            if background:
                # Simulate a tray setting change in the isolated XDG profile.
                path = Path(os.environ['XDG_DATA_HOME'])/'mini-remote/data/mini-remote.db'
                assert path.is_relative_to(root) and path.is_file()
                with sqlite3.connect(path) as db:
                    db.execute("INSERT OR REPLACE INTO settings VALUES ('clipboard_sharing', ?, 1)",
                               (json.dumps(on),))
            else:
                agent.clipboard_enabled.enabled = on
                child.stdin.write(b'CLIPBOARD ON\n' if on else b'CLIPBOARD OFF\n')

        def event(line):
            if line.startswith('CONNECTED '):
                agent.members.add(line.split()[1])
            elif line.startswith('CLIPBOARD ') and background:
                agent.clipboard_enabled.enabled = line == 'CLIPBOARD ON'
            elif line.startswith('CLIP '):
                clipboard_text.host_request(agent, child, line)
        desktop_bridge.reader(desktop_bridge.lines(child.stdout), event, agent.members.clear)
        child.stdin.write(json.dumps(policy).encode() + b'\n')
        if not background:
            share(True)
        try:
            wait(lambda: agent.members and agent.clipboard_enabled.get_active())
            app.window.hide()
            win, entry = gtk.Window(), gtk.Entry()
            win.add(entry)
            win.show_all()
            win.present()
            entry.grab_focus()
            win.get_window().focus(0)
            wait(entry.has_focus, 3)
            (root/'focus-ready').touch()
            wait(lambda: entry.get_text() == '登录后粘贴 ✓')
            entry.set_text('接续后复制 🌟')
            entry.select_region(0, -1)
            (root/'selection-ready').touch()
            file_host(entry, win)
            share(False)
            wait(lambda: (root/'off-checked').exists())
            child.stdin.write(b'DESKTOP LOCKED\n')
            share(True)
            (root/'locked').touch()
            wait(lambda: (root/'lock-checked').exists())
            child.stdin.write(b'DESKTOP OPEN\n')
            wait(lambda: (root/'done').exists())
            win.destroy()
        finally:
            agent.stopping = True
            child.stdin.close()
            child.wait(timeout=5)


def host():
    assert not app.clipboard_enabled.get_active()
    wait(lambda: app.chat.receiver == 'ready')
    print('request-test', flush=True)
    wait(lambda: app.chat.control_dialog)
    assert not app.child and app.chat.incoming['ip']=='192.168.88.2'
    app.chat.control_dialog.response(gtk.ResponseType.OK)
    wait(lambda: app.connected_at)
    assert app.method == 'request' and not app.prompt and not app.settings.data.get('devices')
    wait(lambda: not app.child)
    app.clipboard_enabled.set_active(True)
    password = secrets.token_urlsafe(24)
    app.settings.save(dict(app.settings.data, interface='mr1', password=m['access_settings'].helper('--password', password)))
    app.maintain()
    wait(lambda: app.standby and app.host_detail.get_text() == '等待连接')
    print('desktop-test ' + password, flush=True)
    wait(lambda: app.connected_at)
    assert not app.prompt
    win = gtk.Window()
    entry = gtk.Entry()
    win.add(entry)
    win.show_all()
    win.present()
    entry.grab_focus()
    win.get_window().focus(0)
    wait(lambda: entry.has_focus())
    (root/'focus-ready').touch()
    wait(lambda: entry.get_text() == '远程输入 ✓🌍')
    worker = app.child
    app.lock(app.proxy, None, 'Lock', None)
    # On the RK3588, LockedHint stays false throughout an actual DDE lock.
    desktop.change(Locked=True)
    wait(lambda: app.locked and not app.chat.child)
    assert app.child is worker and not app.stopping
    entry.set_text('')
    (root/'locked').touch()
    wait(lambda: entry.get_text() == 'a')
    desktop.change(Locked=False)  # no Unlock signal
    wait(lambda: app.chat.receiver == 'ready')
    assert app.unlocked() and app.child is worker and not app.stopping
    (root/'typed').touch()
    wait(lambda: clip.wait_for_text() == '发送给远端')
    clip.set_text('来自远端 🎯', -1)
    (root/'pushed').touch()
    # A menu push must wait for the host clipboard before the paste chord.
    wait(lambda: entry.get_text() == 'a本机粘贴 🌏')
    assert clip.wait_for_text() == '本机粘贴 🌏'
    clip.set_text('从菜单取回 ✓', -1)
    (root/'menu-pasted').touch()
    wait(lambda: entry.get_text() == 'a本机粘贴 🌏快捷键粘贴 ✓')
    entry.set_text('远端选区 🌟')
    entry.select_region(0, -1)
    (root/'selection-ready').touch()
    wait(lambda: (root/'selection-copied').exists())
    entry.select_region(0, 0)
    clip.set_text('不能回传的旧内容', -1)
    (root/'empty-selection').touch()
    wait(lambda: (root/'cut-start').exists())
    entry.set_text('甲乙丙')
    entry.select_region(1, 2)
    (root/'cut-ready').touch()
    wait(lambda: entry.get_text() == '甲丙')
    assert clip.wait_for_text() == '乙'
    entry.set_position(-1)
    (root/'cut-done').touch()
    wait(lambda: entry.get_text() == '甲丙乙乙')
    assert clip.wait_for_text() == '乙'
    (root/'remote-pasted').touch()
    wait(lambda: entry.get_text() == '甲丙乙乙新内容')
    clip.set_text('远端菜单', -1)
    (root/'local-pasted').touch()
    wait(lambda: entry.get_text() == '甲丙乙乙新内容远端菜单')
    (root/'explicit-pasted').touch()
    clipboard_host_checks(entry)
    file_host(entry, win)
    wait(lambda: (root/'revoke').exists())
    app.clipboard_enabled.set_active(False)
    app.settings.save(dict(app.settings.data, password=None))
    (root/'revoked').touch()
    wait(lambda: not app.child)
    # Start a new, initially locked worker. Only the isolated test FIFO
    # carries the generated test password; it never enters argv or logs.
    password = secrets.token_urlsafe(18)
    helper = m['access_settings'].helper
    app.settings.save(dict(app.settings.data, interface='mr1', confirm=False,
                           password=helper('--password', password)))
    app.clipboard_enabled.set_active(True)
    desktop.change(LockedHint=True)
    wait(lambda: app.standby and app.host_detail.get_text() == '等待连接')
    assert app.locked and not app.chat.child and not app.prompt
    entry.set_text('')
    win.present()
    entry.grab_focus()
    win.get_window().focus(0)
    print('password-test ' + password, flush=True)
    wait(lambda: app.connected_at and entry.get_text() == 'b')
    assert app.method == 'password' and (root/'locked-capture').exists() and not app.prompt
    assert not app.settings.data.get('devices') and app.locked
    desktop.change(LockedHint=False)
    wait(lambda: app.chat.receiver == 'ready')
    (root/'password-unlocked').touch()
    wait(lambda: not app.members)
    win.destroy()


def clipboard_host_checks(entry):
    import subprocess
    entry.set_text('overlap')
    entry.set_position(-1)
    (root/'overlap-ready').touch()
    wait(lambda: (root/'overlap-sent').exists() and not entry.get_text())
    assert clip.wait_for_text() == 'overlap'
    (root/'overlap-cut').touch()
    wait(lambda: entry.get_text() == 'overlap')
    # An independently connected GTK process takes selection ownership
    # while the focused entry declines Ctrl+C. No user clipboard is involved.
    entry.set_text('')
    def ignore(widget):
        widget.stop_emission_by_name('copy-clipboard')
        (root/'ignored-copy').touch()
    hook = entry.connect('copy-clipboard', ignore)
    writer = """
import sys, os, time, gi
from pathlib import Path
assert os.environ['LAB_INPUT'] == 'xvfb' and os.environ['DISPLAY'] != ':0'
gi.require_version('Gtk', '3.0')
from gi.repository import Gdk, Gtk, GLib
root = Path.home()
(root/'writer-ready').touch()
deadline = time.monotonic()+8
while not (root/'ignored-copy').exists():
    assert time.monotonic() < deadline
    time.sleep(.01)
time.sleep(.1)
Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text('unrelated', -1)
(root/'writer-done').touch()
def stop():
    if (root/'writer-checked').exists() or time.monotonic() > deadline:
        Gtk.main_quit()
        return False
    return True
GLib.timeout_add(20, stop)
Gtk.main()
"""
    with subprocess.Popen([sys.executable, '-c', writer]) as process:
        wait(lambda: process.poll() is not None)
        assert process.returncode == 0
    entry.disconnect(hook)
    assert entry.get_text() == ''
    for n in (512, 513):
        entry.set_text('测'*n)
        entry.select_region(0, -1)
        (root/f'size-{n}').touch()
        wait(lambda: (root/f'copied-{n}').exists())
        assert clip.wait_for_text() == '测'*n
    entry.set_text('')
    (root/'too-long-ready').touch()
    wait(lambda: (root/'too-long-done').exists())
    assert entry.get_text() == '' and clip.wait_for_text() == '测'*513
    # Disable files at the host while keeping text operations live.
    app.child.stdin.write(b'CLIPBOARD TEXT\n')
    wait(lambda: (root/'text-only-checked').exists())
    assert clip.wait_for_text() == 'text-only'
    app.child.stdin.write(b'CLIPBOARD ON\n')


def clipboard_viewer_checks(v, shortcut, cli):
    from types import SimpleNamespace
    from unittest.mock import patch
    import desktop_files
    wait(lambda: (root/'overlap-ready').exists())
    clip.set_text('old-local', -1)
    wait(lambda: not v.remote_selection.current(v))
    for symbol, code, down in [(m['Gdk'].KEY_Control_L,37,True),(ord('a'),38,True),
                               (ord('x'),53,True),(ord('a'),38,False),(ord('x'),53,False),
                               (m['Gdk'].KEY_Control_L,37,False)]:
        v.key(None, SimpleNamespace(keyval=symbol, hardware_keycode=code, state=0), down)
    (root/'overlap-sent').touch()
    wait(lambda: (root/'overlap-cut').exists())
    assert v.remote_selection.current(v)
    shortcut('v', 55)
    wait(lambda: (root/'writer-ready').exists())
    shortcut('c', 54)
    wait(lambda: (root/'writer-done').exists() and not v.text_pending)
    assert clip.wait_for_text() == 'old-local' and v.remote_selection.uncertain
    shortcut('v', 55)
    assert not v.text_pending and '选择' in v.clipboard_note.get_text()
    (root/'writer-checked').touch()
    wait(lambda: (root/'size-512').exists())
    shortcut('c', 54)
    wait(lambda: not v.text_pending)
    assert clip.wait_for_text() == '测'*512 and not v.remote_selection.uncertain
    (root/'copied-512').touch()
    wait(lambda: (root/'size-513').exists())
    old = root/'never-upload.bin'
    old.write_bytes(b'isolated-fixture')
    assert desktop_files.set_paths([str(old)])
    wait(lambda: not v.remote_selection.current(v))
    shortcut('c', 54)
    wait(lambda: not v.text_pending)
    assert v.remote_selection.uncertain
    (root/'copied-513').touch()
    wait(lambda: (root/'too-long-ready').exists())
    with patch.object(v, 'send', wraps=v.send) as send:
        shortcut('v', 55)
        assert not v.text_pending and not v.files.running
        assert not any(args[0] in ('file_send','text','key') for args, _ in send.call_args_list)
    assert desktop_files.paths_for(clip.wait_for_uris()) == [str(old)]
    (root/'too-long-done').touch()
    wait(lambda: not v.remote_files)
    assert v.clipboard_shortcuts() and not v.files.valid()
    app.cli_enabled.set_active(True)
    v.set_clipboard(False, local=True)
    for op in ('push','pull'):
        assert cli('clipboard',op,expected=1)['error']=='disabled'
    v.set_clipboard(True, local=True)
    clip.set_text('text-only', -1)
    assert cli('clipboard','push')['accepted']
    submit = v.send
    def replace(kind, **args):
        submit(kind, **args)
        if kind == 'text' and args.get('op') == 'pull':
            clip.set_text('new-local', -1)
    with patch.object(v, 'send', side_effect=replace):
        assert cli('clipboard','pull',expected=1)['error'] == 'clipboard_changed'
    assert clip.wait_for_text() == 'new-local'
    app.cli_enabled.set_active(False)
    (root/'text-only-checked').touch()
    wait(lambda: v.files.valid())
    print('Shortcut overlap, unrelated writer, 1536-byte boundary, stale file and CLI permissions passed', flush=True)


def folder_window(x, y, width, height, received):
    """A real Xdnd endpoint on the private Xvfb display."""
    import desktop_files
    folder = gtk.Window()
    folder.set_wmclass('nautilus', 'org.gnome.Nautilus')
    folder.set_accept_focus(False)
    folder.move(x, y)
    folder.set_default_size(width, height)
    folder.drag_dest_set(gtk.DestDefaults.ALL, [], m['Gdk'].DragAction.COPY)
    folder.drag_dest_add_uri_targets()
    folder.connect('drag-data-received', lambda w, ctx, x, y, data, i, t:
                   received.append((x, y, desktop_files.paths_for(data.get_uris()))))
    folder.show_all()
    return folder


def file_host(entry, win):
    # Xvfb has no window manager to publish _NET_ACTIVE_WINDOW.
    from unittest.mock import patch
    import desktop_files
    source = root/'远端 测试.dat'
    source.write_bytes(bytes(range(256)) * (12289 if os.getenv('LAB_HANDOFF') else 1511))
    pasted = []

    def copy(widget):
        widget.stop_emission_by_name('copy-clipboard')
        assert desktop_files.set_paths([str(source)])

    def paste(widget):
        widget.stop_emission_by_name('paste-clipboard')
        pasted.extend(desktop_files.paths_for(clip.wait_for_uris()))

    with patch.object(desktop_files, 'active_window', return_value=win.get_window()):
        wait(lambda: (root/'files-start').exists())
        c = entry.connect('copy-clipboard', copy)
        p = entry.connect('paste-clipboard', paste)
        (root/'files-ready').touch()
        wait(lambda: len(pasted) == 2)
        assert Path(pasted[0]).read_bytes() == (root/'本机测试.bin').read_bytes()
        assert Path(pasted[1]).read_bytes() == b''
        dropped = []
        folder = folder_window(120, 110, 400, 260, dropped)
        wait(lambda: folder.get_mapped())
        (root/'files-pasted').touch()
        wait(lambda: dropped)
        x, y, incoming = dropped[0]
        assert abs(x-200) <= 2 and abs(y-130) <= 2, (x, y)
        assert Path(incoming[0]).read_bytes() == (root/'本机测试.bin').read_bytes()
        folder.drag_source_set(m['Gdk'].ModifierType.BUTTON1_MASK, [], m['Gdk'].DragAction.COPY)
        folder.drag_source_add_uri_targets()
        folder.connect('drag-data-get', lambda w, ctx, data, i, t: data.set_uris([source.as_uri()]))
        folder.connect('drag-begin', lambda *_: (root/'drag-begun').touch())
        (root/'drag-ready').touch()
        wait(lambda: (root/'drag-done').exists())
        assert len(dropped) == 1 and source.is_file()
        folder.destroy()
        wait(lambda: len(pasted) == 3)
        assert Path(pasted[-1]) == source
        (root/'original-file-pasted').touch()
        wait(lambda: (root/'files-done').exists())
        clip.set_text('解锁后可取回的文字', -1)
        entry.disconnect(c)
        entry.disconnect(p)


def file_viewer(viewer, shortcut):
    import desktop_files
    from types import SimpleNamespace
    (root/'files-start').touch()
    wait(lambda: (root/'files-ready').exists())
    assert viewer.files.supported and viewer.files.positioned
    source = root/'本机测试.bin'
    source.write_bytes(os.urandom(3145759 if os.getenv('LAB_HANDOFF') else 384017))
    empty = root/'empty.txt'
    empty.touch()
    assert desktop_files.set_paths([str(source), str(empty)])
    shortcut('v', 55)
    wait(lambda: (root/'files-pasted').exists() and not viewer.files.running)
    assert viewer.files.bar.get_fraction() == 1 and viewer.files.box.get_visible()
    assert '粘贴' in viewer.files.detail.get_text()
    wait(lambda: viewer.layout)
    left, top, w, h = viewer.layout
    viewer.files.dropped(viewer.area, None, left+w//2, top+h//2,
                         SimpleNamespace(get_uris=lambda: [source.as_uri()]), 0, 0)
    wait(lambda: viewer.files.running)
    wait(lambda: not viewer.files.running)
    assert viewer.files.bar.get_fraction() == 1 and '拖放位置' in viewer.files.detail.get_text(), viewer.files.detail.get_text()
    received = root/'Documents'/'mini-remote'/'received'
    assert (received/'本机测试 (1).bin').read_bytes() == source.read_bytes()
    wait(lambda: (root/'drag-ready').exists())
    viewer.window.move(0, 0)
    dropped = []
    folder = folder_window(1050, 790, 170, 140, dropped)
    wait(lambda: folder.get_mapped())
    gdk = m['Gdk']
    def mouse(kind, x, y, **kwargs):
        viewer.mouse(viewer.area, SimpleNamespace(type=kind, button=1, x=x, y=y, **kwargs))
    mouse(gdk.EventType.BUTTON_PRESS, left+w*.38, top+h*.4)
    mouse(gdk.EventType.MOTION_NOTIFY, left+w*.55, top+h*.53)
    wait(lambda: (root/'drag-begun').exists())
    # The first motion starts GTK's drag icon at the press point. Move it
    # away so the source check sees the file manager, as in a real drag.
    mouse(gdk.EventType.MOTION_NOTIFY, left+w*.81, top+h*.6)
    mouse(gdk.EventType.BUTTON_RELEASE, left+w+180, top+h+80, x_root=1110, y_root=840)
    wait(lambda: dropped)
    x, y, paths = dropped[0]
    assert (x,y) == (60,50) and Path(paths[0]).read_bytes() == (root/'远端 测试.dat').read_bytes()
    assert desktop_files.paths_for(clip.wait_for_uris()) == [str(source), str(empty)]
    folder.destroy()
    (root/'drag-done').touch()
    print('Positioned Xdnd and reverse file drag passed without changing the clipboard', flush=True)
    shortcut('c', 54)
    wait(lambda: viewer.files.copy_scope is not None and not viewer.text_pending)
    assert not viewer.files.running and viewer.retrieve_files.get_sensitive()
    # Neither preparing the clipboard nor pasting back on the remote desktop
    # is permission to write a second local copy.
    saved = received/'远端 测试 (1).dat'
    assert not saved.exists()
    shortcut('v', 55)
    wait(lambda: (root/'original-file-pasted').exists())
    assert not viewer.files.running and not viewer.text_pending and not saved.exists()
    if viewer.files.virtual_owner:
        paths = desktop_files.paths_for(clip.wait_for_uris())
        assert len(paths) == 1
        virtual = Path(paths[0])
        original = root/'远端 测试.dat'
        assert virtual.name == original.name and virtual.stat().st_size == original.stat().st_size
        assert not saved.exists()
        with virtual.open('rb', buffering=0) as handle:
            handle.seek(-17, 2)
            assert handle.read(17) == original.read_bytes()[-17:]
        assert virtual.read_bytes() == virtual.read_bytes() == original.read_bytes()
        assert not saved.exists()
        print('Deferred FUSE reads, seek and repeated paste passed', flush=True)
    else:
        assert not os.getenv('LAB_REQUIRE_FUSE'), 'No FUSE provider'
        print('Manual file retrieval fallback without FUSE', flush=True)
    viewer.retrieve_files.clicked()
    wait(lambda: saved.exists() and not viewer.files.running and not viewer.files.copy_scope)
    assert desktop_files.paths_for(clip.wait_for_uris()) == [str(saved)]
    assert saved.read_bytes() == (root/'远端 测试.dat').read_bytes()
    shortcut('c', 54)
    wait(lambda: viewer.files.copy_scope is not None)
    viewer.files.button.clicked()
    wait(lambda: viewer.files.running)
    clip.set_text('保留较新的本机剪贴板', -1)
    wait(lambda: not viewer.files.running)
    assert clip.wait_for_text() == '保留较新的本机剪贴板'
    # Automatic download is a separate, explicit controller preference.
    viewer.set_clipboard(True, local=True, files=True, auto=True)
    shortcut('c', 54)
    wait(lambda: viewer.files.running)
    wait(lambda: not viewer.files.running and not viewer.text_pending)
    downloaded = desktop_files.paths_for(clip.wait_for_uris())
    assert len(downloaded) == 1 and Path(downloaded[0]).parent == received
    assert Path(downloaded[0]).read_bytes() == (root/'远端 测试.dat').read_bytes()
    viewer.set_clipboard(True, local=True)
    cancelled = root/'cancel.bin'
    with cancelled.open('wb') as f:
        f.truncate(16 << 20)
    assert viewer.files.send([str(cancelled)], True)
    wait(lambda: viewer.files.running and 0 < viewer.files.bar.get_fraction() < 1)
    assert '/s' in viewer.files.detail.get_text()
    viewer.files.button.clicked()
    wait(lambda: not viewer.files.running)
    assert '取消' in viewer.files.title.get_text()
    wait(lambda: not list(received.glob('.mini-*')))
    assert not (received/cancelled.name).exists()
    assert viewer.files.send([str(cancelled)], True)
    wait(lambda: viewer.files.running and 0 < viewer.files.bar.get_fraction() < 1)
    viewer.set_clipboard(False, local=True)
    wait(lambda: not viewer.files.running and not list(received.glob('.mini-*')))
    assert not (received/cancelled.name).exists()
    viewer.set_clipboard(True, local=True)
    (root/'files-done').touch()
    print('RTC drop, multi-file paste, fresh file copy, newer clipboard and cancellation passed', flush=True)


def shortcuts(v):
    from types import SimpleNamespace
    def shortcut(letter, hardware):
        for key, code, down in [(m['Gdk'].KEY_Control_L, 37, True), (ord(letter), hardware, True),
                                (ord(letter), hardware, False), (m['Gdk'].KEY_Control_L, 37, False)]:
            v.key(None, SimpleNamespace(keyval=key, hardware_keycode=code, state=0), down)
    return shortcut


def handoff_client(cli):
    password = next(line.split()[1] for line in sys.stdin if line.startswith('READY '))
    assert len(password) == 32
    # Request the identity-aware password exchange required for file TCP.
    assert app.start_viewer(dict(mode='password', ip=os.environ['LAB_IP'], identity=True, secret=password))
    wait(lambda: app.viewer and app.viewer.enabled)
    v = app.viewer
    assert not v.clipboard_shortcuts() and v.files.supported
    assert cli('clipboard', 'pull', expected=1)['error'] == 'disabled'
    (root/'signin').touch()
    wait(lambda: (root/'focus-ready').exists())
    wait(lambda: v.enabled and v.clipboard_shortcuts())
    assert v is app.viewer
    v.window.present()
    v.window.get_window().focus(0)
    wait(v.window.is_active)
    shortcut = shortcuts(v)
    clip.set_text('登录后粘贴 ✓', -1)
    shortcut('v', 55)
    wait(lambda: not v.text_pending and (root/'selection-ready').exists())
    shortcut('c', 54)
    wait(lambda: clip.wait_for_text() == '接续后复制 🌟')
    file_viewer(v, shortcut)
    wait(lambda: not v.clipboard_shortcuts())
    assert cli('clipboard', 'pull', expected=1)['error'] == 'disabled'
    (root/'off-checked').touch()
    wait(lambda: (root/'locked').exists())
    assert cli('clipboard', 'pull', expected=1)['error'] == 'disabled'
    (root/'lock-checked').touch()
    wait(v.clipboard_shortcuts)
    assert cli('clipboard', 'pull')['accepted']
    assert clip.wait_for_text() == '解锁后可取回的文字'
    assert cli('client', 'disconnect')['accepted']
    wait(lambda: not app.viewers)
    (root/'done').touch()
    print('Login handoff restored clipboard, lock and opt-out suspended it, unlock restored it')


def client():
    from cli_test import attach
    cli = attach(m, app, wait)
    if os.getenv('LAB_HANDOFF') == '1':
        return handoff_client(cli)
    if os.getenv('LAB_LOGIN') == '1':
        password = next(line.split()[1] for line in sys.stdin if line.startswith('login-test '))
        assert cli('client', 'connect', os.environ['LAB_IP'], '--password-stdin', secret=password)['accepted']
        wait(lambda: app.viewer and app.viewer.enabled)
        assert cli('clipboard', 'pull', expected=1)['error'] == 'disabled'
        assert cli('key', 'g')['accepted']
        wait(lambda: (root/'greeter-stopped').exists() and not app.viewers)
        print('Greeter OPAQUE, RTC, first frame, input, clipboard rejection, single peer and login cutover passed')
        return
    next(line for line in sys.stdin if line.startswith('request-test'))
    app.choose_peer(None,dict(ip=os.environ['LAB_IP'],idle=True))
    app.start_remote.clicked()
    wait(lambda: app.viewer and app.viewer.enabled)
    assert cli('client','disconnect')['accepted']
    wait(lambda: not app.viewers)
    print('IP-only control from idle GTK to first frame and input permission passed')
    password = next(line.split()[1] for line in sys.stdin if line.startswith('desktop-test '))
    assert app.start_viewer(dict(mode='password', ip=os.environ['LAB_IP'], identity=True, secret=password))
    wait(lambda: app.viewer and app.viewer.enabled and (root/'focus-ready').exists())
    assert cli('client','stats')['text_supported']
    log = root/'activity.jsonl'
    batch = root/'actions.json'
    image = root/'result.png'
    steps = [['wait','stable','--stable-ms','240'],['screenshot','--width','320','-o',str(image)],
             ['type','远程输入 ✓🌍','--frame','@last']]
    batch.write_text(json.dumps(steps))
    result = cli('run',str(batch),'--record',str(log))
    assert result['completed']==3 and image.exists() and result['results'][0]['stable']
    wait(lambda: (root/'locked').exists())
    assert cli('clipboard','pull',expected=1)['error']=='disabled'
    assert cli('key','a')['accepted']
    wait(lambda: (root/'typed').exists())
    assert '远程输入' not in log.read_text() and len(log.read_text().splitlines()) == 3
    clip.set_text('发送给远端',-1)
    assert cli('clipboard','push')['accepted']
    wait(lambda: (root/'pushed').exists())
    assert cli('client','clipboard','pull')['accepted']
    assert clip.wait_for_text() == '来自远端 🎯'
    v = app.viewer
    v.window.present()
    v.window.get_window().focus(0)
    wait(lambda: v.window.is_active())
    app.cli_enabled.set_active(False)
    clip.set_text('本机粘贴 🌏', -1)
    v.clipboard_buttons[1].clicked()
    wait(lambda: (root/'menu-pasted').exists())
    v.clipboard_buttons[0].clicked()
    wait(lambda: clip.wait_for_text() == '从菜单取回 ✓')
    shortcut = shortcuts(v)
    wait(v.clipboard_shortcuts)
    clip.set_text('快捷键粘贴 ✓', -1)
    shortcut('v', 55)
    wait(lambda: not v.text_pending and (root/'selection-ready').exists())
    shortcut('c', 54)
    wait(lambda: clip.wait_for_text() == '远端选区 🌟')
    (root/'selection-copied').touch()
    wait(lambda: (root/'empty-selection').exists())
    shortcut('c', 54)
    wait(lambda: not v.text_pending)
    assert clip.wait_for_text() == '远端选区 🌟'
    print('Ctrl+V pasted once, Ctrl+C copied the selection and ignored stale clipboard data', flush=True)
    clip.set_text('不可覆盖剪切的本机旧内容', -1)
    (root/'cut-start').touch()
    wait(lambda: (root/'cut-ready').exists())
    shortcut('x', 53)
    wait(lambda: (root/'cut-done').exists())
    assert clip.wait_for_text() == '不可覆盖剪切的本机旧内容'
    shortcut('v', 55)
    shortcut('v', 55)
    wait(lambda: (root/'remote-pasted').exists())
    assert clip.wait_for_text() == '不可覆盖剪切的本机旧内容'
    clip.set_text('新内容', -1)
    wait(lambda: not v.remote_selection.current(v))
    shortcut('v', 55)
    wait(lambda: (root/'local-pasted').exists() and not v.text_pending)
    v.remote_paste.clicked()
    wait(lambda: (root/'explicit-pasted').exists())
    assert clip.wait_for_text() == '新内容'
    print('Remote cut, repeated paste, newer local selection and explicit remote paste passed', flush=True)
    clipboard_viewer_checks(v, shortcut, cli)
    file_viewer(v, shortcut)
    app.cli_enabled.set_active(True)
    print('Viewer menu pasted and retrieved Unicode text with CLI disabled', flush=True)
    (root/'revoke').touch()
    wait(lambda: (root/'revoked').exists())
    wait(lambda: not v.clipboard_shortcuts())
    assert cli('clipboard','pull',expected=1)['error']=='disabled'
    batch.write_text(json.dumps([['wait','stable','--stable-ms','120'],['clipboard','push'],['type','unreachable']]))
    failed=cli('run',str(batch),expected=1)
    assert failed['failed_step']==2 and failed['completed']==1 and failed['error']=='disabled'
    assert cli('client','disconnect')['accepted']
    wait(lambda: not app.viewers)
    password = next(line.split()[1] for line in sys.stdin if line.startswith('password-test '))
    assert cli('client','connect',os.environ['LAB_IP'],'--password-stdin',secret=password)['accepted']
    wait(lambda: app.viewer and app.viewer.enabled)
    assert cli('clipboard','pull',expected=1)['error']=='disabled'
    assert cli('key','b')['accepted']
    wait(lambda: (root/'password-unlocked').exists())
    assert cli('clipboard','pull')['accepted']
    assert cli('client','disconnect')['accepted']
    wait(lambda: not app.viewers)
    print('Unicode entry, lock-screen keys, fresh locked password login, clipboard suspension and recovery, batch and redacted log passed')


try:
    if __name__ == 'text_host':
        if os.getenv('LAB_HANDOFF') == '1':
            handoff_host(handoff_policy)
        elif os.getenv('LAB_LOGIN') == '1':
            login_host()
        else:
            host()
    else:
        client()
finally:
    app.exit_app()
