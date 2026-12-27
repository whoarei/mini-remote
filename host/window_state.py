"""Per-user GTK window placement. Coordinates and sizes are in GTK units."""
import json
from pathlib import Path
import user_store

from gi.repository import Gdk, GLib, Gtk

MAIN_ZOOM = range(80, 151, 10)


def fit(bounds, areas, primary, frame=(0, 0)):
    x, y, w, h = bounds

    def overlap(area):
        dx = min(x + w, area.x + area.width) - max(x, area.x)
        dy = min(y + h, area.y + area.height) - max(y, area.y)
        return max(0, dx) * max(0, dy)

    area = max(areas, key=overlap)
    missing = not overlap(area)
    if missing:
        area = primary
    # Gtk.Window.get_size() excludes the title bar and borders.
    width, height = max(1, area.width - frame[0]), max(1, area.height - frame[1])
    w, h = min(w, width), min(h, height)
    if missing:
        return area.x + (width - w) // 2, area.y + (height - h) // 2, w, h
    return (max(area.x, min(x, area.x + width - w)),
            max(area.y, min(y, area.y + height - h)), w, h)


class WindowState:
    def __init__(self, window, name, default_size):
        self.path = Path(GLib.get_user_config_dir()) / 'mini-remote' / f'{name}-window.json'
        self.timer = None
        self.bounds = self.page = None
        self.video_profile = None
        self.zoom = 100
        self.frame = (0, 0)
        self.maximized = False
        try:
            data = json.loads(user_store.read(self.path))
            if isinstance(data, dict):
                if name == 'main' and data.get('page') in ('conversations', 'controller', 'host', 'settings'):
                    self.page = data['page']
                if name == 'main' and type(data.get('zoom')) is int and data['zoom'] in MAIN_ZOOM:
                    self.zoom = data['zoom']
                bounds = tuple(data.get(k) for k in ('x', 'y', 'width', 'height'))
                if (all(type(n) is int for n in bounds)
                        and 1 <= bounds[2] <= 65536 and 1 <= bounds[3] <= 65536):
                    self.bounds = bounds
                    self.maximized = data.get('maximized') is True
                    frame = data.get('frame')
                    if (isinstance(frame, list) and len(frame) == 2
                            and all(type(n) is int and 0 <= n <= 256 for n in frame)):
                        self.frame = tuple(frame)
        except (OSError, ValueError, RecursionError):
            pass
        window.set_default_size(*default_size)
        if self.bounds:
            self.restore(window)
        elif name == 'main':
            window.set_position(Gtk.WindowPosition.CENTER)
        window.connect('configure-event', self.changed)
        window.connect('window-state-event', self.changed)
        window.connect('map-event', self.changed)
        window.connect('unmap', self.flush)
        if name == 'main':
            # The monitor layout can change while the launcher is in the tray.
            window.connect('map', self.restore)

    def restore(self, window):
        if not self.bounds or (window.get_mapped() and self.maximized):
            return
        display = window.get_display()
        areas = [display.get_monitor(i).get_workarea() for i in range(display.get_n_monitors())]
        if areas:
            primary = display.get_primary_monitor()
            area = primary.get_workarea() if primary else areas[0]
            x, y, w, h = fit(self.bounds, areas, area, self.frame)
            if not window.get_mapped():
                window.set_default_size(w, h)
            elif (w, h) != self.bounds[2:]:
                window.resize(w, h)
            window.move(x, y)
        if self.maximized:
            window.maximize()

    def changed(self, window, event):
        if not window.get_mapped():
            return
        state = window.get_window().get_state()
        if state & (Gdk.WindowState.ICONIFIED | Gdk.WindowState.FULLSCREEN | Gdk.WindowState.WITHDRAWN):
            return
        maximized = bool(state & Gdk.WindowState.MAXIMIZED)
        bounds = self.bounds if maximized else (*window.get_position(), *window.get_size())
        if self.maximized == maximized and self.bounds == bounds:
            return
        self.maximized, self.bounds = maximized, bounds
        if not maximized:
            w, h = bounds[2:]
            frame = window.get_window().get_frame_extents()
            self.frame = (max(0, frame.width - w), max(0, frame.height - h))
        self.schedule()

    def schedule(self):
        if self.timer:
            GLib.source_remove(self.timer)
        self.timer = GLib.timeout_add(350, self.save)

    def profiles(self):
        try:
            profiles=json.loads(user_store.read(self.path)).get('video_profiles')
            return profiles if isinstance(profiles,dict) else {}
        except (OSError, ValueError, AttributeError):
            return {}

    def video_for(self, key):
        settings=self.profiles().get(key)
        return settings if isinstance(settings,dict) else {}

    def remember_video(self,key,settings):
        self.video_profile=(key,settings)
        self.schedule()

    def save(self):
        self.timer = None
        data = {'maximized': self.maximized, 'frame': self.frame}
        if self.path.name=='viewer-window.json':
            profiles=self.profiles()
            if self.video_profile:
                key,settings=self.video_profile
                profiles.pop(key,None)
                profiles[key]=settings
                self.video_profile=None
            data['video_profiles']=dict(list(profiles.items())[-128:])
        if self.bounds:
            data.update(zip(('x', 'y', 'width', 'height'), self.bounds))
        if self.page:
            data['page'] = self.page
        if self.zoom != 100:
            data['zoom'] = self.zoom
        try:
            self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            GLib.file_set_contents(str(self.path), json.dumps(data).encode())
            user_store.mirror(self.path)
        except (OSError, GLib.Error):
            pass
        return False

    def flush(self, *_):
        if self.timer:
            GLib.source_remove(self.timer)
            self.save()
