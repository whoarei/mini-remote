"""Run in Xvfb. No device access, local configuration or network required."""
from pathlib import Path
from types import SimpleNamespace
import sys
import time
import gi

gi.require_version('Gtk', '3.0')
from gi.repository import Gtk, GLib

sys.path.insert(0, str(Path(__file__).resolve().parent / 'fixtures/gtk'))
sys.path.insert(0, str(Path('host').resolve()))
from audio_settings import Editor
from remote_view import AudioMenu


devices = [dict(id='hdmi.1', name='HDMI-1'), dict(id='hdmi.2', name='HDMI-2')]
settings = dict(devices=devices, displays=[dict(id=1, primary=True), dict(id=2, primary=False)],
                config=dict(enabled=False, allowed=['hdmi.1', 'old'], mapping={'2':'old'}))
window = Gtk.Window()
dialog = Editor(window, settings)
assert not dialog.config()['enabled']
assert dialog.screens['2'].get_active_text() == '原设备已离线'
dialog.enabled.set_active(True)
assert '离线' in dialog.notice.get_text()
dialog.screens['2'].set_active_id('hdmi.1')
assert '混合' in dialog.notice.get_text()
dialog.screens['2'].set_active_id('hdmi.2')
dialog.checks['old'].set_active(False)
dialog.checks['hdmi.2'].set_active(True)
assert dialog.config() == dict(enabled=True, allowed=['hdmi.1', 'hdmi.2'],
                               mapping={'1':'default', '2':'hdmi.2'})
dialog.destroy()

commands = []
menus = []
viewer = SimpleNamespace(closed=False, area=Gtk.Entry(), release=lambda *_: None,
                         local_menu=menus.append,
                         send=lambda t, **kw: commands.append((t, kw)))
menu = AudioMenu(viewer)
assert menus == [menu.popover]
window.add(menu.button)
window.show_all()
assert not menu.button.get_sensitive()
menu.update(dict(devices=devices, current='HDMI-1'))
assert menu.button.get_sensitive() and menu.source.get_active_id() == 'follow'
menu.button.set_active(True)
assert menu.popover.get_visible()
menu.source.set_active_id('hdmi.2')
menu.volume.set_value(40)


def expect(mode, volume):
    end = time.monotonic() + 1.0
    while not commands and time.monotonic() < end:
        GLib.MainContext.default().iteration(False)
        time.sleep(.002)
    assert commands == [('audio_select', dict(mode=mode, volume=volume))], commands
    commands.clear()


expect('hdmi.2', 40)
menu.update(dict(devices=devices[:1], current='音源离线'))
assert menu.source.get_active_id() == 'hdmi.2' and menu.current.get_text() == '音源离线'
menu.mute.set_active(True)
expect('hdmi.2', 0)
menu.volume.set_value(35)
expect('hdmi.2', 35)
menu.source.set_active_id('default')
expect('default', 35)
window.destroy()
print('GTK sharing policy, mapping, manual source, mute and volume passed')
