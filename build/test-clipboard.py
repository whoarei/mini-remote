"""Exercise the GTK toolbar and key path without a peer or system clipboard."""
import sys
import time
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
from gi.repository import Gdk, Gtk
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
import clipboard_text
import remote_view


def check(v, clip):
    v.input.get_nowait()  # Worker startup, intercepted before going on the wire.
    v.event(dict(t='text_capability', supported=True, input_control=True))
    v.event(dict(t='input_state', status=dict(mode='owner', version=7, owner=1)))
    v.epoch, v.target, v.enabled, v.last = 4, 2, True, time.monotonic()
    v.refresh_control()
    assert all(b.get_sensitive() for b in v.clipboard_buttons)

    def key(symbol, code, down):
        v.key(None, SimpleNamespace(keyval=symbol, hardware_keycode=code, state=0), down)

    def shortcut(symbol, code):
        key(Gdk.KEY_Control_L, 37, True)
        key(symbol, code, True)
        key(symbol, code, True)  # auto-repeat must not duplicate the request
        key(symbol, code, False)
        key(Gdk.KEY_Control_L, 37, False)

    def result(request, status, text=''):
        v.event(dict(t='text_result', request=request, status=status, value=text))

    def take(op):
        event = v.input.get_nowait()
        assert event['t'] == 'text' and event['op'] == op
        assert (event['id'], event['epoch'], event['lease']) == (2, 4, 7)
        assert v.input.empty()
        return event['request']

    # No CLI permission is needed for the user's own menu or keyboard actions.
    clip.request_text.side_effect = lambda callback: callback(clip, '本机文字')
    v.event(dict(t='clipboard_state', enabled=True))
    # Cut belongs to the application on the other desktop. A stale local
    # selection (even files) must not be read on the following Ctrl+V.
    def chord(scan):
        for code, down in ((29, True), (scan, True), (scan, False), (29, False)):
            assert v.input.get_nowait() == dict(t='key', epoch=v.epoch, id=v.target, lease=7,
                                                 scan=code, down=down)
        assert v.input.empty() and not v.keys_down

    def cut():
        key(Gdk.KEY_Control_L, 37, True)
        key(Gdk.KEY_x, 53, True)
        key(Gdk.KEY_x, 53, False)
        key(Gdk.KEY_Control_L, 37, False)
        chord(45)

    cut()
    for _ in range(2):
        shortcut(Gdk.KEY_v, 55)
        clip.request_uris.assert_not_called()
        clip.request_text.assert_not_called()
        chord(47)
    clip.connect.call_args.args[1](clip, None)  # A new copy on the controller.
    # Do not send file URIs as clipboard text when TCP files are unavailable.
    clip.request_uris.side_effect = lambda callback: callback(clip, ['file:///tmp/local-only'])
    shortcut(Gdk.KEY_v, 55)
    assert v.input.empty() and '文件通道不可用' in v.clipboard_note.get_text()
    clip.request_text.assert_not_called()
    v.event(dict(t='text_capability', supported=True, input_control=True, files=True, file_drops=True))
    v.event(dict(t='file_unavailable'))
    assert not v.files.supported and not v.files.positioned
    clip.request_uris.side_effect = lambda callback: callback(clip, ['https://example.org/'])
    # Clipboard ownership changes while GTK is still reading. Neither
    # the file list nor the text supplied by a late callback may be sent.
    later = []
    with patch.object(clip, 'request_text', side_effect=later.append):
        shortcut(Gdk.KEY_v, 55)
        assert v.text_pending and v.input.empty()
        clip.connect.call_args.args[1](clip, None)
        later.pop()(clip, '不应发送的文字')
        assert not v.text_pending and v.input.empty() and '已变化' in v.clipboard_note.get_text()
    with patch.object(clip, 'request_uris', side_effect=later.append):
        shortcut(Gdk.KEY_v, 55)
        clip.connect.call_args.args[1](clip, None)
        later.pop()(clip, ['file:///tmp/not-selected'])
        assert not v.text_pending and v.input.empty() and '已变化' in v.clipboard_note.get_text()
    shortcut(Gdk.KEY_v, 55)
    first = take('paste')
    result(first, 'disabled')
    assert v.input.empty() and '开启共享' in v.clipboard_note.get_text()
    v.clipboard_buttons[1].clicked()
    second = take('push')
    result(first, 'ok')
    assert v.input.empty()
    result(second, 'ok')
    for scan, down in ((29, True), (47, True), (47, False), (29, False)):
        assert v.input.get_nowait() == dict(t='key', epoch=4, id=2, lease=7, scan=scan, down=down)
    assert v.input.empty() and not v.keys_down
    shortcut(Gdk.KEY_c, 54)
    result(take('copy'), 'ok', '取回的文字')
    clip.set_text.assert_called_once_with('取回的文字', -1)
    # Reuse the original selection, including remote formatting. The local
    # text export need not be uploaded over it, even after a click or zoom.
    clip.request_uris.reset_mock()
    clip.request_text.reset_mock()
    v.release()
    assert v.input.get_nowait() == {'t': 'release'}
    shortcut(Gdk.KEY_v, 55)
    chord(47)
    clip.request_uris.assert_not_called()
    clip.request_text.assert_not_called()
    clip.connect.call_args.args[1](clip, None)
    shortcut(Gdk.KEY_v, 55)
    result(take('paste'), 'ok')
    clip.set_text.reset_mock()
    for attr in ('target', 'epoch'):
        v.clipboard_buttons[0].clicked()
        request = take('pull')
        with patch.object(v, attr, 78):
            result(request, 'ok', '过期的文字')
        clip.set_text.assert_not_called()
    v.clipboard_buttons[1].clicked()
    pending = take('push')
    v.release()
    assert v.input.get_nowait() == {'t': 'release'}
    result(pending, 'ok')
    assert v.input.empty()
    # A CLI push updates the clipboard without pasting.
    v.app.cli_enabled.set_active(True)
    future = clipboard_text.send(v, {'op': 'push'})
    result(take('push'), 'ok')
    assert future.result()['accepted'] and v.input.empty()
    # A quick Ctrl+V must not send our previous clipboard back over the copy.
    shortcut(Gdk.KEY_c, 54)
    request = take('copy')
    shortcut(Gdk.KEY_v, 55)
    assert v.input.empty()
    result(request, 'ok', '快速复制')
    assert [v.input.get_nowait()['scan'] for _ in range(4)] == [29, 47, 47, 29]
    clip.set_text.reset_mock()
    # Once a new cut is sent, an earlier copy reply can neither write to
    # the controller clipboard nor paste into the new selection.
    shortcut(Gdk.KEY_c, 54)
    old = take('copy')
    shortcut(Gdk.KEY_v, 55)
    assert v.paste_after_copy
    cut()
    result(old, 'ok', '复制结果已过期')
    clip.set_text.assert_not_called()
    assert not v.paste_after_copy and v.input.empty()
    shortcut(Gdk.KEY_v, 55)
    chord(47)
    # Ctrl+X must not arm a previous transfer's file list for later installation.
    v.files.copy_token = 111
    cut()
    assert v.files.copy_token is None
    # A failed copy followed immediately by paste cannot fall through to
    # either clipboard. This does not warn on a standalone terminal Ctrl+C.
    shortcut(Gdk.KEY_c, 54)
    old = take('copy')
    shortcut(Gdk.KEY_v, 55)
    result(old, 'failed')
    assert v.input.empty() and '取消粘贴' in v.clipboard_note.get_text()
    # A V after the failed reply is a separate action. It must still
    # require a choice, even if the old local clipboard contains a file.
    clip.request_uris.reset_mock()
    clip.request_text.reset_mock()
    for _ in range(2):
        shortcut(Gdk.KEY_v, 55)
        assert v.input.empty() and '选择' in v.clipboard_note.get_text()
    v.refresh_paste_hint()
    assert '选择' in v.paste_hint.get_text()
    clip.request_uris.assert_not_called()
    clip.request_text.assert_not_called()
    v.remote_paste.clicked()
    chord(47)
    v.refresh_paste_hint()
    assert '远端' in v.paste_hint.get_text()
    shortcut(Gdk.KEY_c, 54)
    result(take('copy'), 'timeout')
    shortcut(Gdk.KEY_v, 55)
    assert v.input.empty()
    # The copy watcher has disconnected. Notify the preceding, persistent
    # paste-source watcher of a new local selection.
    clip.connect.call_args_list[-2].args[1](clip, None)
    shortcut(Gdk.KEY_v, 55)
    result(take('paste'), 'ok')
    # Giving up focus cancels the queued V but still permits the fresh copy.
    shortcut(Gdk.KEY_c, 54)
    old = take('copy')
    shortcut(Gdk.KEY_v, 55)
    v.release()
    assert v.input.get_nowait() == {'t': 'release'}
    result(old, 'ok', '只取回不粘贴')
    assert v.input.empty()
    clip.set_text.assert_called_once_with('只取回不粘贴', -1)
    clip.set_text.reset_mock()
    shortcut(Gdk.KEY_c, 54)
    request = take('copy')
    clip.connect.call_args.args[1](clip, None)
    result(request, 'ok', '迟到的回复')
    clip.set_text.assert_not_called()
    # Switching back to a local application is the normal next step after Ctrl+C.
    shortcut(Gdk.KEY_c, 54)
    request = take('copy')
    v.release()
    assert v.input.get_nowait() == {'t': 'release'}
    with patch.object(v.window, 'is_active', return_value=False):
        result(request, 'ok', '切换到本机编辑器')
    clip.set_text.assert_called_once_with('切换到本机编辑器', -1)
    clip.set_text.reset_mock()
    shortcut(Gdk.KEY_c, 54)
    request = take('copy')
    v.event(dict(t='clipboard_state', enabled=False))
    result(request, 'ok', '关闭共享后到达的回复')
    clip.set_text.assert_not_called()
    v.event(dict(t='clipboard_state', enabled=True))
    # Ctrl+Shift+V is an application shortcut, not an automatic transfer.
    key(Gdk.KEY_Control_L, 37, True)
    key(Gdk.KEY_Shift_L, 50, True)
    key(Gdk.KEY_v, 55, True)
    key(Gdk.KEY_v, 55, False)
    key(Gdk.KEY_Shift_L, 50, False)
    key(Gdk.KEY_Control_L, 37, False)
    assert [v.input.get_nowait()['scan'] for _ in range(6)] == [29, 42, 47, 47, 42, 29]
    # A regular shortcut is sent as keys when either side disables sharing.
    v.event(dict(t='clipboard_state', enabled=False))
    assert not v.remote_selection.current(v)
    # A remote-only menu paste is a key action even when sharing is off.
    assert v.remote_paste.get_sensitive()
    v.remote_paste.clicked()
    chord(47)
    key(Gdk.KEY_Control_L, 37, True)
    key(Gdk.KEY_c, 54, True)
    key(Gdk.KEY_c, 54, False)
    key(Gdk.KEY_Control_L, 37, False)
    assert [v.input.get_nowait()['scan'] for _ in range(4)] == [29, 46, 46, 29]
    v.event(dict(t='clipboard_state', enabled=True))
    v.set_clipboard(False, local=True)
    key(Gdk.KEY_Control_L, 37, True)
    key(Gdk.KEY_v, 55, True)
    key(Gdk.KEY_v, 55, False)
    key(Gdk.KEY_Control_L, 37, False)
    assert [v.input.get_nowait()['scan'] for _ in range(4)] == [29, 47, 47, 29]
    for local in (True, False):
        v.set_clipboard(False, local=local)
        clip.request_text.reset_mock()
        for op in ('push', 'pull'):
            assert clipboard_text.send(v, {'op': op})['error'] == 'disabled'
        clip.request_text.assert_not_called()
        assert v.input.empty()
        v.set_clipboard(True, local=local)
    clip.set_text.reset_mock()
    future = clipboard_text.send(v, {'op': 'pull'})
    old = take('pull')
    clip.connect.call_args.args[1](clip, None)
    result(old, 'ok', '迟到的命令行回复')
    assert future.result()['error'] == 'clipboard_changed'
    clip.set_text.assert_not_called()
    # The file switch never disables normal text or sends a URI as text.
    for local in (True, False):
        v.set_clipboard(True, local=local, files=False)
        with patch.object(clip, 'request_uris', side_effect=lambda cb: cb(clip, ['file:///tmp/test'])):
            shortcut(Gdk.KEY_v, 55)
            assert v.input.empty() and '允许远控文件' in v.clipboard_note.get_text()
        shortcut(Gdk.KEY_v, 55)
        result(take('paste'), 'ok')
        shortcut(Gdk.KEY_c, 54)
        request = v.input.get_nowait()
        assert request['op'] == 'copy' and request['files'] is False
        result(request['request'], 'ok', '仍可接收文字')
        v.set_clipboard(True, local=local)
        v.remote_selection.clear()
    # Shared shortcuts apply only to plain Ctrl. Ctrl+Shift+X must not
    # change the source even though X also has a normal remote scan code.
    key(Gdk.KEY_Control_L, 37, True)
    key(Gdk.KEY_Shift_L, 50, True)
    key(Gdk.KEY_x, 53, True)
    key(Gdk.KEY_x, 53, False)
    key(Gdk.KEY_Shift_L, 50, False)
    key(Gdk.KEY_Control_L, 37, False)
    assert [v.input.get_nowait()['scan'] for _ in range(6)] == [29, 42, 45, 45, 42, 29]
    assert not v.remote_selection.current(v)
    key(Gdk.KEY_Control_L, 37, True)
    key(Gdk.KEY_a, 38, True)
    key(Gdk.KEY_x, 53, True)
    key(Gdk.KEY_a, 38, False)
    key(Gdk.KEY_x, 53, False)
    key(Gdk.KEY_Control_L, 37, False)
    assert [v.input.get_nowait()['scan'] for _ in range(6)] == [29, 30, 45, 30, 45, 29]
    assert v.remote_selection.current(v)
    shortcut(Gdk.KEY_v, 55)
    chord(47)
    v.set_clipboard(False, local=True)
    v.set_clipboard(True, local=True)
    shortcut(Gdk.KEY_v, 55)
    result(take('paste'), 'ok')
    # A same-monitor refresh keeps the choice. Leaving the target and
    # returning to it cannot restore the old preference.
    v.received, v.w, v.h, v.target_info = True, 640, 480, ''
    cut()
    v.event(dict(t='selected', id=2, epoch=5))
    shortcut(Gdk.KEY_v, 55)
    chord(47)
    v.event(dict(t='selected', id=1, epoch=6))
    assert not v.remote_paste.get_sensitive()
    v.remote_paste.clicked()
    assert v.input.empty()
    v.event(dict(t='selected', id=2, epoch=7))
    v.needs_target_click = False
    assert not v.remote_selection.current(v)
    cut()
    v.event(dict(t='input_state', status=dict(mode='busy', version=8, owner=2)))
    assert not v.remote_selection.current(v) and not v.remote_paste.get_sensitive()
    v.remote_paste.clicked()
    assert not any(b.get_sensitive() for b in v.clipboard_buttons)
    shortcut(Gdk.KEY_c, 54)
    assert v.input.empty()


app = Gtk.Application()
assert app.register()
app.cli_enabled, app.locked = Gtk.CheckButton(), False
with patch.object(remote_view, 'WindowState') as settings, \
        patch.object(remote_view.subprocess, 'Popen'), \
        patch.object(remote_view.threading.Thread, 'start'), \
        patch('picture_menu.viewer_accent', return_value='#225de9'), \
        patch.object(clipboard_text, 'clipboard', return_value=Mock()) as clipboard:
    settings.return_value.video_for.return_value = {}
    viewer = remote_view.Viewer(app, dict(ip='192.0.2.1', mode='request'))
    with patch.object(viewer.window, 'is_active', return_value=True):
        check(viewer, clipboard.return_value)
    viewer.closed = True
    viewer.window.destroy()
print('GTK clipboard menu, shortcuts, disabled sharing, stale replies and CLI isolation passed')
