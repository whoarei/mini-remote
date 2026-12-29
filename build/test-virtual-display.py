"""Run from the project root with xvfb-run -a python3 build/test-virtual-display.py."""
import sys
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

import gi
gi.require_version('Gtk', '3.0')
from gi.repository import Gtk
sys.path.insert(0, str(Path('host').resolve()))
import picture_menu


def run():
    window = Gtk.Window()
    viewer = SimpleNamespace(window=window, picture_button=Gtk.MenuButton(),
                             reset_video=Gtk.Button(label='恢复推荐'),
                             display=SimpleNamespace(reset=Gtk.Button(label='恢复默认')),
                             local_menu=Mock(), send=Mock(), release=Mock(), owns_input=lambda: True,
                             enabled=True, closed=False, epoch=7, control=dict(version=23))
    window.add(viewer.picture_button)
    with patch.object(picture_menu, 'viewer_accent', return_value='#ff9ec0'):
        menu = viewer.picture_menu = picture_menu.PictureMenu(viewer, Gtk.Box(), Gtk.Box())
    menu.wide = True
    menu.arrange()
    assert not menu.tabs.get_visible() and menu.sections[0][2].get_visible()
    panel = menu.virtual
    state = dict(mode=dict(w=1920, h=1080, hz=60), trial=False, failed=False)
    menu.virtual_state(state)
    assert menu.tabs.get_visible() and not menu.tabs.buttons['display'].get_visible()
    menu.tabs.buttons['virtual'].clicked()
    assert panel.panel.get_visible() and menu.sections[1][2].get_visible()
    assert not menu.sections[0][2].get_visible() and not panel.submit.get_sensitive()
    assert list(panel.sizes.buttons) == ['1280×720', '1080p', '4K']
    panel.sizes.buttons['4K'].clicked()
    assert panel.values() == (3840, 2160) and not panel.hz.buttons[60].get_sensitive()
    panel.submit.clicked()
    viewer.send.assert_called_with('virtual_set', epoch=7, version=23,
                                   mode=dict(w=3840, h=2160, hz=30))
    panel.reset.clicked()
    panel.w.set_text('1921')
    assert not panel.submit.get_sensitive()
    panel.w.set_text('1920')
    panel.lock.clicked()
    panel.w.set_text('2560')
    assert panel.values() == (2560, 1440)
    menu.wide = False
    menu.arrange()
    assert menu.tabs.buttons['display'].get_visible() and not menu.sections[1][2].get_visible()
    menu.virtual_state(dict(state, trial=True))
    panel.dialog.response(Gtk.ResponseType.OK)
    viewer.send.assert_called_with('virtual_decide', epoch=7, version=23, keep=True)
    assert panel.timer is None
    with patch.object(picture_menu.time, 'monotonic', return_value=100) as now:
        menu.virtual_state(dict(state, trial=True))
        assert panel.deadline == 115
        viewer.epoch = 8
        now.return_value = 110
        menu.virtual_state(dict(state, trial=True))
        assert panel.deadline == 115
        now.return_value = 115
        panel.dialog.response(Gtk.ResponseType.OK)
        viewer.send.assert_called_with('virtual_decide', epoch=8, version=23, keep=False)
        assert panel.timer is panel.deadline is None
    viewer.send.reset_mock()
    menu.virtual_state(dict(state, trial=True))
    viewer.control['version'] += 1
    panel.dialog.response(Gtk.ResponseType.OK)
    viewer.send.assert_not_called()
    menu.virtual_state(dict(state, trial=True))
    menu.virtual_state(None)
    assert panel.timer is panel.dialog is panel.deadline is None
    viewer.send.assert_not_called()
    assert not menu.tabs.buttons['virtual'].get_visible() and menu.tabs.active_id=='video'
    assert not panel.panel.get_visible()
    window.destroy()
    print('Virtual display GTK tabs, presets, aspect lock, validation and confirmation passed')


if __name__ == '__main__':
    run()
