"""Explicit clipboard actions. Never mirror or log the clipboard."""
from concurrent.futures import Future
import itertools
import json
import time
from typing import NamedTuple
from gi.repository import Gdk, GLib, Gtk
import desktop_files

requests = itertools.count(1)


def selection_barrier():
    # Older XFixes notifications can still be queued when the next copy
    # starts. Use the X server clock, not the local monotonic clock.
    from gi.repository import GdkX11
    widget = Gtk.Invisible()
    try:
        widget.add_events(Gdk.EventMask.PROPERTY_CHANGE_MASK)
        return GdkX11.x11_get_server_time(widget.get_window())
    finally:
        widget.destroy()


def copy_target():
    """Pin the focused X11 client before injecting Ctrl+C.

    GTK and Qt can own CLIPBOARD through an invisible helper window. Use
    the server's XID resource mask to match the connection, not window names.
    Unknown ownership only disables automatic retrieval, never the key.
    """
    import ctypes as c
    try:
        from gi.repository import GdkX11
        display = Gdk.Display.get_default()
        if not isinstance(display, GdkX11.X11Display):
            return None
        gdk = c.CDLL('libgdk-3.so.0')
        gdk.gdk_x11_get_default_xdisplay.restype = c.c_void_p
        xdisplay = c.c_void_p(gdk.gdk_x11_get_default_xdisplay())
        if not xdisplay:
            return None
        x11 = c.CDLL('libX11.so.6')
        focus, revert = c.c_ulong(), c.c_int()
        x11.XGetInputFocus(xdisplay, c.byref(focus), c.byref(revert))
        if focus.value <= 1:
            return None
        bridge = c.CDLL('libX11-xcb.so.1')
        bridge.XGetXCBConnection.restype = c.c_void_p
        connection = c.c_void_p(bridge.XGetXCBConnection(xdisplay))
        if not connection:
            return None
        # Prefix of xcb_setup_t through resource_id_mask.
        class Setup(c.Structure):
            _fields_ = [('header', c.c_uint8 * 8), ('release', c.c_uint32),
                        ('base', c.c_uint32), ('mask', c.c_uint32)]
        xcb = c.CDLL('libxcb.so.1')
        xcb.xcb_get_setup.restype = c.POINTER(Setup)
        mask = xcb.xcb_get_setup(connection).contents.mask
        if mask and focus.value & ~mask:
            return focus.value, mask
    except (ImportError, OSError, AttributeError, ValueError):
        pass
    return None


def valid(text):
    return (isinstance(text, str) and 0 < len(text.encode('utf-8')) <= 1536
            and all(c in '\r\n\t' or ord(c) >= 32 and not 127 <= ord(c) <= 159 for c in text))


def clipboard():
    return Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)


class RemoteSelection:
    """Remember where to paste, without storing any text, file list or key events."""
    def __init__(self):
        self.scope = self.handler = self.clip = self.owner = None
        self.uncertain = False

    def clear(self):
        if self.handler is not None:
            self.clip.disconnect(self.handler)
        self.scope = self.handler = self.clip = self.owner = None
        self.uncertain = False

    def remember(self, viewer, *, uncertain=False):
        self.clear()
        if viewer.closed or not viewer.clipboard_shortcuts():
            return
        # A quality-only change can advance the video epoch on the same
        # monitor. This hint never authorizes a paste or replays one.
        self.scope = (viewer.target, viewer.control['version'])
        self.uncertain = uncertain
        self.clip = clipboard()
        self.owner = Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD)
        self.handler = desktop_files.watch(self.clip, self.clear, after=selection_barrier())

    def current(self, viewer):
        if self.scope is None:
            return False
        # A local file selection can change owners before GTK dispatches
        # owner-change. Check metadata only, never request its contents.
        if (not viewer.clipboard_shortcuts() or self.scope != (viewer.target, viewer.control['version'])
                or self.owner != Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD)):
            self.clear()
            return False
        return True


def cut(viewer):
    # Ctrl+X remains a normal key chord. A late copy result must not
    # overwrite the controller clipboard or change the next paste source.
    pending = viewer.text_pending
    if pending and pending.interactive:
        viewer.paste_after_copy = False
        finish(viewer, pending.nonce, 'stale_frame')
    viewer.files.clear_copy()
    viewer.remote_selection.remember(viewer)


def paste_remote(viewer):
    if not viewer.keyboard_ready():
        return
    if viewer.text_pending:
        if viewer.text_pending.op == 'copy' and viewer.text_pending.current(viewer):
            viewer.paste_after_copy = True
        else:
            viewer.clipboard_notice('文本操作进行中，请稍后再试')
        return
    for scan, down in ((29, True), (47, True), (47, False), (29, False)):
        viewer.send_key(scan, down)


def host_request(app, child, line):
    _, token, sid, payload = line.split(' ', 3)
    op, text = json.loads(payload)
    start = time.monotonic()

    def permitted():
        return (app.child is child and sid in app.members and app.clipboard_enabled.get_active()
                and not app.stopping and not app.locked and not app.prompt
                and time.monotonic()-start < 1.8)

    def reply(ok, data=''):
        if app.child is child and not app.stopping:
            data = json.dumps([ok, data if ok else ''], ensure_ascii=False)
            try:
                child.stdin.write(f'CLIP {token} {data}\n'.encode())
            except OSError:
                pass

    if op.startswith('file_') and op != 'file_end' and not getattr(app, 'files_enabled', True):
        reply(False)
        return
    if op in ('file_watch', 'file_paste', 'file_end'):
        accepted = desktop_files.host_clip(app, clipboard(), token, op, text, permitted, reply)
        if op == 'file_paste' and accepted is not None:
            reply(bool(accepted))
    elif not permitted():
        reply(False)
    elif op == 'file_grab':
        origin = desktop_files.DropTarget(*text, physical=True)
        manager = origin.dest and desktop_files.file_manager(origin.dest)
        origin.close()
        if not manager:
            reply(False)
            return
        selection = Gtk.Clipboard.get(Gdk.Atom.intern('XdndSelection', False))
        def dragged(_, uris, *args):
            paths = desktop_files.paths_for(uris)
            reply(permitted() and 1 <= len(paths) <= 16, paths)
        selection.request_uris(dragged)
    elif op == 'pull':
        clipboard().request_text(lambda _, value, *args: reply(permitted() and valid(value), value))
    elif op in ('copy', 'copy_files'):
        # Arm before asking the input worker to press Ctrl+C. A terminal
        # interrupt or an empty selection must never return old clipboard data.
        clip = clipboard()
        before = selection_barrier()
        target = copy_target()

        def timeout():
            clip.disconnect(handler)
            reply(False)
            return False

        def changed(owner, event):
            if (event.reason != Gdk.OwnerChange.NEW_OWNER or
                    not 0 < (event.time - before) % (1 << 32) < (1 << 31)):
                return
            owner.disconnect(handler)
            GLib.source_remove(timer)
            def same_source():
                if not permitted() or not target or not event_owner or copy_target() != target:
                    return False
                current = Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD)
                return (current == event_owner and
                        (event_owner.get_xid() ^ target[0]) & ~target[1] == 0)

            event_owner = event.owner
            if not same_source():
                reply(False)
                return

            def selected(paths):
                if not same_source():
                    reply(False)
                elif paths is not None:
                    reply(op == 'copy_files' and getattr(app, 'files_enabled', True) and 1 <= len(paths) <= 16, paths)
                else:
                    owner.request_text(lambda _, value, *args: reply(same_source() and valid(value), value))
            # Do not turn a file selection into a path string when file
            # transfers are unavailable or have been disabled.
            desktop_files.request_paths(owner, selected)

        handler = timer = None
        def arm():
            nonlocal handler, timer
            if not permitted():
                reply(False)
                return False
            handler = clip.connect('owner-change', changed)
            timer = GLib.timeout_add(900, timeout)
            reply(True)
            return False

        # Ensure even a same-machine, same-millisecond copy is distinguishable.
        GLib.timeout_add(2, arm)
    elif op in ('input', 'push', 'paste') and valid(text):
        clipboard().set_text(text, -1)
        reply(True)
    else:
        reply(False)


class Pending(NamedTuple):
    nonce: int
    op: str
    epoch: int
    target: int
    version: int
    future: Future
    interactive: bool
    until: float
    owner: object

    def current(self, v):
        if (v.closed or not v.enabled or v.app.locked or not v.owns_input()
                or self.epoch != v.epoch or self.target != v.target
                or self.version != v.control['version'] or time.monotonic() >= self.until):
            return False
        if self.op != 'input' and (not v.local_clipboard or v.remote_clipboard is False):
            return False
        if self.op in ('copy', 'pull') and self.owner != Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD):
            return False
        if self.interactive:
            if self.op in ('copy', 'paste') and not v.clipboard_shortcuts():
                return False
            return ((self.op == 'copy' or v.window.is_active())
                    and not v.input_stalled and time.monotonic() - v.last < 1)
        return v.app.cli_enabled.get_active()


def cancel_interactive(viewer):
    pending = viewer.text_pending
    if pending and pending.interactive and pending.op != 'copy':
        finish(viewer, pending.nonce, 'stale_frame')
    viewer.paste_after_copy = False


def invalidate_pending(viewer):
    # A new target or video epoch invalidates replies, even if the controller
    # still owns the desktop and a new Ctrl+V would be allowed.
    viewer.paste_after_copy = False
    viewer.files.clear_copy()
    if viewer.text_pending:
        finish(viewer, viewer.text_pending.nonce, 'stale_frame')


def send(viewer, q, *, interactive=False):
    if not viewer.text_supported:
        return dict(error='unsupported', message='请升级被控端至 0.14.0')
    if viewer.text_pending:
        return dict(error='busy', message='文本操作进行中')
    op = q.get('op')
    if op not in ('input', 'push', 'pull') and not (interactive and op in ('copy', 'paste')):
        return dict(error='invalid_args', message='未知文本操作')
    if op != 'input' and (not viewer.local_clipboard or viewer.remote_clipboard is False):
        return dict(error='disabled', message='请在两端开启共享剪贴板')
    future = Future()
    nonce = next(requests)
    epoch = viewer.epoch
    owner = Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD) if op != 'input' else None
    pending = viewer.text_pending = Pending(nonce, op, epoch, viewer.target,
                                           viewer.control['version'], future, interactive,
                                           time.monotonic() + 4, owner)
    reading = op in ('push', 'paste')

    def changed():
        if op in ('copy', 'pull'):
            finish(viewer, nonce, 'stale_frame' if interactive else 'clipboard_changed')
        elif reading:
            finish(viewer, nonce, 'clipboard_changed')

    def ready():
        if viewer.text_pending is not pending:
            return False
        if reading and owner != Gdk.selection_owner_get(Gdk.SELECTION_CLIPBOARD):
            changed()
            return False
        return True

    def submit(value):
        nonlocal reading
        if not ready():
            return
        reading = False
        if not pending.current(viewer):
            finish(viewer, nonce, 'stale_frame')
        elif op not in ('pull', 'copy') and not valid(value):
            finish(viewer, nonce, 'invalid_text')
        else:
            flags = {'files': False} if op == 'copy' and not (viewer.local_files and viewer.remote_files) else {}
            viewer.send('text', epoch=epoch, id=viewer.target, request=nonce, op=op, value=value, **flags)

    GLib.timeout_add(4000, finish, viewer, nonce, 'timeout')
    if not pending.current(viewer):
        finish(viewer, nonce, 'stale_frame')
        return future
    if op != 'input':
        # Cancel stale copy replies and in-flight GTK reads. Once the paste
        # was actually sent, a later local copy cannot cancel that message.
        clip = clipboard()
        # An explicit command can be followed by a new selection within
        # the same X server millisecond, even from the same clipboard owner.
        # No clipboard write precedes a CLI request on this call stack.
        handler = desktop_files.watch(clip, changed, after=selection_barrier() if interactive else None)
        future.add_done_callback(lambda _: clip.disconnect(handler))
    if op == 'paste':
        def selected(paths):
            if not ready():
                return
            if paths is None:
                clipboard().request_text(lambda _, value, *args: submit(value))
            elif not viewer.local_files or not viewer.remote_files:
                finish(viewer, nonce, 'files_disabled')
            elif not viewer.files.supported:
                finish(viewer, nonce, 'file_unavailable')
            elif pending.current(viewer) and viewer.files.send(paths):
                finish(viewer, nonce, 'ok', files=True)
            else:
                finish(viewer, nonce, 'stale_frame')
        desktop_files.request_paths(clipboard(), selected)
    elif op == 'push':
        clipboard().request_text(lambda _, value, *args: submit(value))
    elif op == 'copy':
        submit('')
    else:
        submit(q.get('value') if op == 'input' else '')
    return future


def finish(viewer, nonce, status, value='', *, files=False):
    pending = viewer.text_pending
    if not pending or pending.nonce != nonce:
        return False
    op, future = pending.op, pending.future
    viewer.text_pending = None
    if status == 'ok' and not pending.current(viewer):
        status = 'stale_frame'
    if (op == 'copy' and status in ('stale_frame', 'timeout', 'disabled')
            and viewer.files.supported and not viewer.closed):
        viewer.send('file_cancel')
    if status == 'ok' and files and op == 'copy':
        viewer.files.arm(files)
        viewer.remote_selection.remember(viewer)
    elif status == 'ok' and op in ('pull', 'copy'):
        if valid(value):
            clipboard().set_text(value, -1)
            if op == 'copy':
                viewer.remote_selection.remember(viewer)
        else:
            status = 'invalid_text'
    paste = op == 'push' or (op == 'copy' and viewer.paste_after_copy and viewer.window.is_active())
    viewer.paste_after_copy = False
    if status == 'ok' and op == 'push' and pending.interactive:
        viewer.remote_selection.clear()
    if status == 'ok' and pending.interactive and paste:
        paste_remote(viewer)
    elif status != 'ok' and paste and op == 'copy' and not viewer.closed:
        viewer.clipboard_notice('本次复制未完成，已取消粘贴。请在输入菜单选择来源')
    if status == 'ok':
        future.set_result(dict(accepted=True))
    elif status == 'clipboard_changed':
        future.set_result(dict(error=status, message='本机剪贴板已变化，请重新粘贴'))
    elif status == 'files_disabled':
        future.set_result(dict(error=status, message='请在两端允许远控文件传输'))
    elif status == 'file_unavailable':
        future.set_result(dict(error=status, message='远控文件通道不可用，请更新两端后重新直连'))
    elif status == 'disabled':
        future.set_result(dict(error='disabled', message='请在两端开启共享剪贴板'))
    else:
        code = status if status in ('invalid_text', 'timeout', 'stale_frame', 'not_ready', 'busy') else 'failed'
        future.set_result(dict(error=code, message='文本操作未完成，请检查远端和剪贴板'))
    return False
