"""Exercise the GTK keyboard paths on Xvfb. No peer, desktop input or clipboard access."""
from pathlib import Path
import sys
import time
from types import SimpleNamespace as Event
from unittest.mock import patch

import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
from gi.repository import Gdk, Gtk
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
import remote_view


def wait(predicate):
    start = time.monotonic()
    while not predicate():
        assert time.monotonic() - start < 3
        Gtk.main_iteration_do(False)
        time.sleep(.002)


def check(v):
    def state(mode, version):
        v.event(dict(t='input_state', status=dict(mode=mode, version=version, owner=1)))

    def key(symbol, down, flags=0):
        code = {'Control_L': 37, 'Control_R': 105, 'Alt_L': 64, 'Shift_L': 50,
                'Escape': 9, 'F11': 95, 'F4': 70, '0': 19, '1': 10,
                's': 39, 'c': 54, 'v': 55, 'a': 38, 'Tab': 23}[symbol]
        v.key(v.window, Event(keyval=Gdk.keyval_from_name(symbol), hardware_keycode=code, state=flags), down)

    def tap(symbol):
        key(symbol, True)
        key(symbol, False)

    def mouse(kind, x=50):
        v.mouse(v.area, Event(type=kind, x=x, y=50, button=1, direction=Gdk.ScrollDirection.UP))

    def events():
        result = []
        while not v.input.empty():
            event = v.input.get_nowait()
            if event['t'] == 'key':
                assert (event['epoch'], event['id'], event['lease']) == (v.epoch, v.target, v.control['version'])
                result.append(event['scan'] * (1 if event['down'] else -1))
            elif event['t'] == 'mouse':
                result.append('button' + str(event['button']) + ('+' if event['down'] else '-'))
            else:
                result.append(event['t'])
        return result

    def expect(*expected):
        result = events()
        assert result == list(expected), (result, expected)

    v.input.get_nowait()
    v.target = v.view = v.epoch = 1
    v.enabled = v.received = True
    v.w, v.h, v.target_info = 640, 480, ''
    v.layout = (0, 0, 640, 480)
    state('owner', 1)
    v.window.resize(960, 620)
    v.window.get_window().focus(0)
    wait(lambda: v.window.is_active() and v.area.get_allocated_width() >= 640 and
         v.area.get_allocated_height() >= 480)
    assert not v.mouse_gate.active
    tap('a')
    expect(30, -30)
    key('F11', True)
    key('F11', True)
    key('F11', False)
    assert v.full
    tap('Escape')
    key('Control_L', True)
    tap('F11')
    key('Control_L', False)
    assert v.full
    expect(1, -1, 29, 87, -87, -29)
    tap('F11')
    assert not v.full

    for menu in [v.control_menu, v.audio.popover, v.picture_menu]:
        menu.popup()
        wait(menu.get_visible)
        assert 'release' in events()
        tap('Tab')
        key('Control_L', True)
        key('Escape', True)
        menu.popdown()
        wait(lambda: not menu.get_visible())
        key('Escape', True)
        key('Escape', False)
        tap('v')
        key('Control_L', False)
        expect()

    # A real popover consumes Esc before the window sees the first press.
    v.picture_menu.popup()
    wait(v.picture_menu.get_visible)
    expect('release')
    escape = Gdk.Event.new(Gdk.EventType.KEY_PRESS)
    escape.window = v.picture_menu.get_window()
    escape.set_device(v.window.get_display().get_default_seat().get_keyboard())
    escape.keyval, escape.hardware_keycode = Gdk.KEY_Escape, 9
    v.picture_menu.emit('key-press-event', escape)
    wait(lambda: not v.picture_menu.get_visible())
    key('Escape', True)
    key('Escape', False)
    expect()
    # The virtual display dialog is a separate GtkWindow. A keyboard
    # dismissal first emits a synthetic delete, then returns to the viewer.
    v.picture_menu.virtual_state(dict(mode=dict(w=1920, h=1080, hz=60), trial=True, failed=False))
    dialog = v.picture_menu.virtual.dialog
    escape.window = dialog.get_window()
    dialog.emit('key-press-event', escape)
    assert v.keyboard.held.get(1) == 'local'
    wait(lambda: v.picture_menu.virtual.dialog is None)
    key('Escape', True)
    key('Escape', False)
    expect('release', 'virtual_decide')
    v.picture_menu.virtual_state(None)
    key('v', True, Gdk.ModifierType.CONTROL_MASK)
    key('v', False)
    expect()
    key('Shift_L', True)
    key('Control_L', True)
    key('Shift_L', False)
    key('Control_L', False)
    expect(42, 29, -42, -29)

    key('Control_L', True)
    key('Control_R', True)
    key('Control_L', False)
    tap('s')
    key('Control_R', False)
    expect(29, 285, -29, 31, -31, -285)
    key('Control_L', True)
    tap('1')
    tap('s')
    key('Control_L', False)
    assert v.display.zoom == 1000
    expect(29, 31, -31, -29)
    key('Control_L', True)
    key('Shift_L', True)
    tap('0')
    key('Shift_L', False)
    key('Control_L', False)
    assert v.display.zoom == 1000
    expect(29, 42, 11, -11, -42, -29)
    key('Control_L', True)
    key('0', True)
    key('Control_L', False)
    key('0', True)
    key('0', False)
    assert v.display.zoom == 0
    expect()

    v.display.shortcuts.set_active(False)
    assert v.window_state.remember_video.call_args.args[1]['zoom_shortcuts'] is False
    assert not v.mouse_gate.active
    key('Control_L', True)
    mouse(Gdk.EventType.SCROLL)
    key('Control_L', False)
    expect()
    v.mouse_gate.active = True
    key('Control_L', True)
    tap('1')
    mouse(Gdk.EventType.SCROLL)
    key('Control_L', False)
    assert v.display.zoom == 0
    expect(29, 2, -2, 'button4+', -29)
    v.display.reset.clicked()
    assert v.display.shortcuts.get_active()
    assert 'zoom_shortcuts' not in v.window_state.remember_video.call_args.args[1]
    key('Control_L', True)
    mouse(Gdk.EventType.SCROLL)
    tap('s')
    key('Control_L', False)
    assert v.display.zoom
    expect(29, 31, -31, -29)

    v.set_clipboard(True)
    v.text_supported = True
    with patch.object(v, 'transfer_clipboard') as transfer:
        key('Control_L', True)
        tap('c')
        mouse(Gdk.EventType.BUTTON_PRESS)
        mouse(Gdk.EventType.BUTTON_RELEASE)
        key('Control_L', False)
        transfer.assert_called_once_with('copy')
        expect(29, 'button1+', 'button1-', -29)
        key('Control_L', True)
        key('a', True)
        tap('c')
        key('a', False)
        key('Control_L', False)
        expect(29, 30, 46, -46, -30, -29)
        transfer.assert_called_once_with('copy')
    v.set_clipboard(False)
    mouse(Gdk.EventType.BUTTON_PRESS)
    mouse(Gdk.EventType.MOTION_NOTIFY, 80)
    tap('Escape')
    mouse(Gdk.EventType.BUTTON_RELEASE)
    expect('button1+', 'button0-', 1, -1, 'release')
    assert not v.mouse_gate.buttons

    v.view = 0
    key('Control_L', True)
    mouse(Gdk.EventType.BUTTON_PRESS, 460)
    key('Control_L', False)
    expect('select')
    v.event(dict(t='selected', id=2, epoch=2))
    assert v.needs_target_click and not v.remote_alt_f4.get_sensitive()
    assert v.control_button.get_label() == '点击画面输入'
    assert v.control_action.get_label() == '释放控制'
    tap('a')
    v.mouse_gate.active = True
    mouse(Gdk.EventType.SCROLL, 460)
    tap('a')
    expect('button4+')
    mouse(Gdk.EventType.BUTTON_PRESS, 460)
    mouse(Gdk.EventType.BUTTON_RELEASE, 460)
    assert not v.needs_target_click
    expect('button1+', 'button1-')
    key('a', True)
    expect(30)
    v.event(dict(t='selected', id=2, epoch=3))
    key('a', True)
    key('a', False)
    expect()
    tap('a')
    expect(30, -30)

    for i, mode in enumerate(('busy', 'local', 'paused', 'free'), 3):
        state(mode, i)
        assert not v.remote_alt_f4.get_sensitive()
        v.remote_alt_f4.clicked()
        tap('a')
        key('Control_L', True)
        tap('F11')
        key('Control_L', False)
        assert not v.full
        expect()
    key('a', True)
    state('owner', 7)
    key('a', True)
    key('a', False)
    expect()
    tap('a')
    expect(30, -30)
    key('Shift_L', True)
    v.release()
    key('Shift_L', False)
    expect(42, 'release')
    # A release while another window has focus should not eat the next press.
    key('a', True)
    other = Gtk.Window()
    other.show_all()
    other.get_window().focus(0)
    wait(other.is_active)
    expect(30, 'release')
    v.window.get_window().focus(0)
    wait(v.window.is_active)
    other.destroy()
    tap('a')
    expect(30, -30)
    v.control_menu.popup()
    wait(v.control_menu.get_visible)
    assert v.remote_alt_f4.get_sensitive()
    v.remote_alt_f4.clicked()
    wait(lambda: not v.control_menu.get_visible())
    expect('release', 56, 62, -62, -56)
    assert not v.closed
    with patch.object(v, 'close') as close:
        key('Alt_L', True)
        key('F4', True)
        close.assert_called_once()
        expect()


app = Gtk.Application()
assert app.register()
app.viewer, app.locked = None, False
Gtk.Settings.get_default().props.gtk_enable_animations = False
with patch.object(remote_view, 'WindowState') as settings, \
        patch.object(remote_view.subprocess, 'Popen'), \
        patch.object(remote_view.threading.Thread, 'start'), \
        patch('picture_menu.viewer_accent', return_value='#225de9'):
    for saved in ({}, {'zoom_shortcuts': False}):
        settings.return_value.video_for.return_value = saved
        viewer = remote_view.Viewer(app, dict(ip='192.0.2.1', mode='request'))
        assert viewer.display.shortcuts.get_active() == (not saved)
        if not saved:
            check(viewer)
        viewer.closed = True
        viewer.window.destroy()
print('GTK viewer shortcut routing, focus, modifier lifetime and zoom preference passed')
