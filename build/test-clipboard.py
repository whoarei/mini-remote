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
    # Do not send file URIs as clipboard text when TCP files are unavailable.
    clip.request_uris.side_effect = lambda callback: callback(clip, ['file:///tmp/local-only'])
    shortcut(Gdk.KEY_v, 55)
    assert v.input.empty() and '文件通道不可用' in v.clipboard_note.get_text()
    clip.request_text.assert_not_called()
    v.event(dict(t='text_capability', supported=True, input_control=True, files=True, file_drops=True))
    v.event(dict(t='file_unavailable'))
    assert not v.files.supported and not v.files.positioned
    clip.request_uris.side_effect = lambda callback: callback(clip, ['https://example.org/'])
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
    v.set_clipboard(True, local=True)
    v.event(dict(t='input_state', status=dict(mode='busy', version=8, owner=2)))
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
