"""Explicit short text transfers. Never mirror or log the clipboard."""
from concurrent.futures import Future
import itertools
import json
import time
from typing import NamedTuple
from gi.repository import Gdk, GLib, Gtk

requests = itertools.count(1)


def valid(text):
    return (isinstance(text, str) and 0 < len(text.encode('utf-8')) <= 1536
            and all(c in '\r\n\t' or ord(c) >= 32 and not 127 <= ord(c) <= 159 for c in text))


def clipboard():
    return Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)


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

    if not permitted():
        reply(False)
    elif op == 'pull':
        clipboard().request_text(lambda _, value, *args: reply(permitted() and valid(value), value))
    elif op == 'copy':
        # Arm before asking the input worker to press Ctrl+C. A terminal
        # interrupt or an empty selection must never return old clipboard data.
        clip = clipboard()

        def timeout():
            clip.disconnect(handler)
            reply(False)
            return False

        def changed(owner, event):
            if event.reason != Gdk.OwnerChange.NEW_OWNER:
                return
            owner.disconnect(handler)
            GLib.source_remove(timer)
            if permitted():
                owner.request_text(lambda _, value, *args: reply(permitted() and valid(value), value))
            else:
                reply(False)

        handler = clip.connect('owner-change', changed)
        timer = GLib.timeout_add(900, timeout)
        reply(True)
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

    def current(self, v):
        if (v.closed or not v.enabled or v.app.locked or not v.owns_input()
                or self.epoch != v.epoch or self.target != v.target
                or self.version != v.control['version'] or time.monotonic() >= self.until):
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


def send(viewer, q, *, interactive=False):
    if not viewer.text_supported:
        return dict(error='unsupported', message='请升级被控端至 0.14.0')
    if viewer.text_pending:
        return dict(error='busy', message='文本操作进行中')
    op = q.get('op')
    if op not in ('input', 'push', 'pull') and not (interactive and op in ('copy', 'paste')):
        return dict(error='invalid_args', message='未知文本操作')
    future = Future()
    nonce = next(requests)
    epoch = viewer.epoch
    pending = viewer.text_pending = Pending(nonce, op, epoch, viewer.target,
                                           viewer.control['version'], future, interactive,
                                           time.monotonic() + 4)

    def submit(value):
        if viewer.text_pending is not pending:
            return
        if not pending.current(viewer):
            finish(viewer, nonce, 'stale_frame')
        elif op not in ('pull', 'copy') and not valid(value):
            finish(viewer, nonce, 'invalid_text')
        else:
            viewer.send('text', epoch=epoch, id=viewer.target, request=nonce, op=op, value=value)

    GLib.timeout_add(4000, finish, viewer, nonce, 'timeout')
    if not pending.current(viewer):
        finish(viewer, nonce, 'stale_frame')
    elif op in ('push', 'paste'):
        clipboard().request_text(lambda _, value, *args: submit(value))
    elif op == 'copy':
        # The user can switch back to a local editor before the reply. An
        # intervening local copy takes precedence, even in another window.
        clip = clipboard()
        handler = clip.connect('owner-change', lambda *_: finish(viewer, nonce, 'stale_frame'))
        future.add_done_callback(lambda _: clip.disconnect(handler))
        submit('')
    else:
        submit(q.get('value') if op == 'input' else '')
    return future


def finish(viewer, nonce, status, value=''):
    pending = viewer.text_pending
    if not pending or pending.nonce != nonce:
        return False
    op, future = pending.op, pending.future
    viewer.text_pending = None
    if status == 'ok' and not pending.current(viewer):
        status = 'stale_frame'
    if status == 'ok' and op in ('pull', 'copy'):
        if valid(value):
            clipboard().set_text(value, -1)
        else:
            status = 'invalid_text'
    paste = op == 'push' or (op == 'copy' and viewer.paste_after_copy and viewer.window.is_active())
    viewer.paste_after_copy = False
    if status == 'ok' and pending.interactive and paste:
        for scan, down in ((29, True), (47, True), (47, False), (29, False)):
            viewer.send_key(scan, down)
    if status == 'ok':
        future.set_result(dict(accepted=True))
    elif status == 'disabled':
        future.set_result(dict(error='disabled', message='请在被控端开启共享文本剪贴板'))
    else:
        code = status if status in ('invalid_text', 'timeout', 'stale_frame', 'not_ready', 'busy') else 'failed'
        future.set_result(dict(error=code, message='文本操作未完成，请检查远端和剪贴板'))
    return False
