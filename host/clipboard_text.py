"""Explicit short text transfers. Never mirror or log the clipboard."""
from concurrent.futures import Future
import itertools
import json
import time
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
    elif op in ('input', 'push') and valid(text):
        clipboard().set_text(text, -1)
        reply(True)
    else:
        reply(False)


def send(viewer, q):
    if not viewer.text_supported:
        return dict(error='unsupported', message='请升级被控端至 0.14.0')
    if viewer.text_pending:
        return dict(error='busy', message='文本操作进行中')
    op = q.get('op')
    if op not in ('input', 'push', 'pull'):
        return dict(error='invalid_args', message='未知文本操作')
    future = Future()
    nonce = next(requests)
    epoch = viewer.epoch
    viewer.text_pending = (nonce, op, epoch, future)

    def submit(value):
        if not viewer.text_pending or viewer.text_pending[0] != nonce:
            return
        if viewer.closed or not viewer.enabled or epoch != viewer.epoch or not viewer.app.cli_enabled.get_active():
            finish(viewer, nonce, 'failed')
        elif op != 'pull' and not valid(value):
            finish(viewer, nonce, 'invalid_text')
        else:
            viewer.send('text', epoch=epoch, id=viewer.target, request=nonce, op=op, value=value)

    GLib.timeout_add(4000, finish, viewer, nonce, 'timeout')
    if op == 'push':
        clipboard().request_text(lambda _, value, *args: submit(value))
    else:
        submit(q.get('value') if op == 'input' else '')
    return future


def finish(viewer, nonce, status, value=''):
    pending = viewer.text_pending
    if not pending or pending[0] != nonce:
        return False
    _, op, epoch, future = pending
    viewer.text_pending = None
    if status == 'ok' and (viewer.closed or not viewer.enabled or epoch != viewer.epoch
                           or not viewer.app.cli_enabled.get_active() or viewer.app.locked):
        status = 'stale_frame'
    if status == 'ok' and op == 'pull':
        if valid(value):
            clipboard().set_text(value, -1)
        else:
            status = 'invalid_text'
    if status == 'ok':
        future.set_result(dict(accepted=True))
    elif status == 'disabled':
        future.set_result(dict(error='disabled', message='被控端未开启文本剪贴板'))
    else:
        code = status if status in ('invalid_text', 'timeout', 'stale_frame', 'not_ready', 'busy') else 'failed'
        future.set_result(dict(error=code, message='文本操作未完成，请检查远端和剪贴板'))
    return False
