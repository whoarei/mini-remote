"""Local viewport controls for the GTK viewer. No view or encoder messages."""
import time

import gi
from gi.repository import Gdk, GLib, Gtk

import video_output
from picture_menu import Choices, column

try:
    gi.require_foreign('cairo')
    HAS_SURFACES = True
except ImportError:
    HAS_SURFACES = False


def step_zoom(current, steps):
    value = round(current * 1.125 ** max(-16, min(16, steps)))
    if (current < 1000 < value) or (value < 1000 < current):
        return 1000
    return max(100, min(4000, value))


def anchored_offset(origin, extent, new_extent, pixel):
    fraction = (pixel - origin) / max(1, extent - 1)
    return round(fraction * (new_extent - 1) - pixel)


def edge_step(position, page, elapsed):
    if not 0 <= position < page:
        return 0
    distance = min(position, page - 1 - position)
    if distance >= 20:
        return 0
    speed = max(1, round((1 - distance/20)**2 * min(45, elapsed)))
    return -speed if position < page/2 else speed


class DisplayMenu:
    def __init__(self, viewer, saved):
        self.viewer = viewer
        self.zoom = saved.get('zoom_permille', 0)
        self.sharpness = saved.get('sharpness', 2)
        if type(self.zoom) is not int or not 100 <= self.zoom <= 4000:
            self.zoom = 0
        if type(self.sharpness) is not int or not 0 <= self.sharpness <= 3:
            self.sharpness = 2
        self.current = None
        self.syncing = False
        self.edge_timer = None
        self.last_zoom = self.last_pan = 0
        self.horizontal, self.vertical = Gtk.Adjustment(), Gtk.Adjustment()
        self.bars = []
        self.mode = Choices('比例', {0: '适应窗口', 1000: '原始比例  1:1'})
        self.mode.connect('changed', self.choose)
        self.level = Gtk.MenuButton(name='scale', tooltip_text='选择缩放比例')
        self.level.get_accessible().set_name('本地缩放')
        presets = Gtk.Menu()
        for z in (100, 250, 500, 750, 1000, 1250, 1500, 2000, 3000, 4000):
            item = Gtk.MenuItem(label=f'{z/10:g}%')
            item.connect('activate', lambda _, value=z: self.change(value, self.sharpness))
            presets.append(item)
        presets.show_all()
        self.level.set_popup(presets)
        self.down = Gtk.Button(label='−', tooltip_text='缩小')
        self.up = Gtk.Button(label='＋', tooltip_text='放大')
        self.down.connect('clicked', lambda *_: self.step(-1))
        self.up.connect('clicked', lambda *_: self.step(1))
        zoom = Gtk.Box(homogeneous=True, spacing=4)
        for widget in (self.down, self.level, self.up):
            zoom.add(widget)
        self.filter = Choices('锐化', {0: '关', 1: '低', 2: '中', 3: '高'})
        self.filter.connect('changed', self.sharpen)
        self.info = Gtk.Label(xalign=0)
        self.shortcuts = Gtk.CheckButton(label='本地缩放快捷键（Ctrl+0、Ctrl+1、Ctrl+滚轮）')
        self.shortcuts.set_active(saved.get('zoom_shortcuts') is not False)
        self.shortcuts.set_tooltip_text('关闭后，以上操作交给远端应用。仍可使用此面板缩放。')
        self.shortcuts.connect('toggled', lambda *_: viewer.remember_settings())
        self.panel = column([('比例', self.mode), ('缩放', zoom), ('锐化', self.filter)], self.info,
                            self.shortcuts)
        self.mode.set_tooltip_text('选择显示比例，放大后靠近边缘平移')
        self.reset = Gtk.Button(label='恢复默认')
        self.reset.connect('clicked', self.restore)
        self.update()

    def restore(self, *_):
        self.shortcuts.set_active(True)
        self.change(0, 2)

    def mount(self, area):
        grid = Gtk.Grid()
        area.set_hexpand(True)
        area.set_vexpand(True)
        grid.attach(area, 0, 0, 1, 1)
        for adj, direction, col, row in (
                (self.horizontal, Gtk.Orientation.HORIZONTAL, 0, 1),
                (self.vertical, Gtk.Orientation.VERTICAL, 1, 0)):
            bar = Gtk.Scrollbar(orientation=direction, adjustment=adj)
            adj.connect('value-changed', self.scrolled)
            bar.set_no_show_all(True)
            grid.attach(bar, col, row, 1, 1)
            self.bars.append(bar)
        area.connect('notify::scale-factor', self.viewer.resize)
        return grid

    def update(self):
        self.syncing = True
        try:
            self.mode.set_active_id(self.zoom if self.zoom in (0, 1000) else None)
            self.filter.set_active_id(self.sharpness)
        finally:
            self.syncing = False
        self.update_info()

    def update_info(self):
        factor = self.factor()
        self.down.set_sensitive(factor > 100)
        self.up.set_sensitive(factor < 4000)
        native = round(factor) == 1000
        self.filter.set_sensitive(not native)
        self.info.set_text('当前为 1:1，锐化已暂停' if native else '仅影响本机显示，不改变传输画质')
        percent = f'{round(factor)/10:g}%'
        if self.level.get_label() != percent:
            self.level.set_label(percent)
            self.viewer.picture_button.set_label('画面设置  ' + percent)

    def factor(self):
        if self.zoom:
            return self.zoom
        if self.current is None:
            return 1000
        return 1000 * self.current.layout[2] * self.current.scale / self.viewer.w

    def choose(self, widget):
        if not self.syncing and widget.get_active_id() is not None:
            self.change(int(widget.get_active_id()), self.sharpness)

    def sharpen(self, widget):
        if not self.syncing:
            self.change(self.zoom, widget.get_active_id())

    def change(self, zoom, sharpness, anchor=None):
        if (zoom, sharpness) == (self.zoom, self.sharpness):
            return
        self.zoom, self.sharpness = zoom, sharpness
        self.last_zoom = time.monotonic()
        self.update()
        v = self.viewer
        if v.renderer:
            v.renderer.resize(self.viewport(anchor))
        v.remember_settings()

    def step(self, steps, anchor=None):
        self.change(step_zoom(self.factor(), steps), self.sharpness, anchor)

    def viewport(self, anchor=None):
        v = self.viewer
        aw, ah = max(2, v.area.get_allocated_width()), max(2, v.area.get_allocated_height())
        size = (v.w, v.h)
        scale = v.area.get_scale_factor() if HAS_SURFACES else 1
        layout = video_output.layout_for(size, (aw, ah), self.zoom, scale, dual=not v.view)
        width, height = layout[2:]
        if self.current is None:
            # Center the selected screen on first entering a zoomed dual view.
            center = (.25 if v.target == 1 else .75) if not v.view else .5
            pan = width * center - aw/2, (height - ah)/2
        else:
            x, y, old_w, old_h = self.current.layout
            if (width, height) != (old_w, old_h):
                px, py = anchor if anchor else (aw/2, ah/2)
                pan = (anchored_offset(x, old_w, width, px),
                       anchored_offset(y, old_h, height, py))
            else:
                pan = self.horizontal.get_value(), self.vertical.get_value()
        layout = video_output.layout_for(size, (aw, ah), self.zoom, scale, pan, not v.view)
        self.current = video_output.tile(size, (aw, ah), layout, scale, self.sharpness)
        self.syncing = True
        try:
            for adj, bar, page, extent, start in zip((self.horizontal, self.vertical),
                                                     self.bars, (aw, ah), (width, height), layout[:2]):
                bar.set_visible(extent > page)
                adj.configure(max(0, -start), 0, max(page, extent), 24, page*.85, page)
        finally:
            self.syncing = False
        self.update_info()
        return self.current

    def scrolled(self, *_):
        if not self.syncing:
            self.viewer.resize()

    def motion(self):
        if self.zoom and self.edge_timer is None and any(b.get_visible() for b in self.bars):
            self.last_pan = time.monotonic()
            self.edge_timer = GLib.timeout_add(16, self.pan)

    def pan(self):
        v = self.viewer
        if not v.closed and v.enabled and self.zoom and not v.editing_local() and v.layout:
            area = v.area
            device = area.get_display().get_default_seat().get_pointer()
            _, x, y, state = area.get_window().get_device_position(device)
            now = time.monotonic()
            elapsed = (now - self.last_pan)*1000
            self.last_pan = now
            if state & Gdk.ModifierType.CONTROL_MASK or now - self.last_zoom < .35:
                return True
            if 0 <= x < area.get_allocated_width() and 0 <= y < area.get_allocated_height():
                moved = False
                for adj, pixel in ((self.horizontal, x), (self.vertical, y)):
                    old = adj.get_value()
                    adj.set_value(old + edge_step(pixel, adj.get_page_size(), elapsed))
                    moved |= old != adj.get_value()
                if moved:
                    return True
        self.edge_timer = None
        return False
