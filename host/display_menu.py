"""Local viewport controls for the GTK viewer. No view or encoder messages."""
import time

import gi
from gi.repository import Gdk, GLib, Gtk

import video_output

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
        self.button = Gtk.MenuButton(label='本地显示', can_focus=False)
        panel = Gtk.Popover.new(self.button)
        self.button.set_popover(panel)
        viewer.local_menu(panel)
        grid = Gtk.Grid(column_spacing=8, row_spacing=10, margin=14)
        panel.add(grid)
        self.level = Gtk.ComboBoxText()
        self.level.get_accessible().set_name('本地缩放')
        self.level.connect('changed', self.choose)
        self.down = Gtk.Button(label='−', tooltip_text='缩小')
        self.up = Gtk.Button(label='＋', tooltip_text='放大')
        self.down.connect('clicked', lambda *_: self.step(-1))
        self.up.connect('clicked', lambda *_: self.step(1))
        grid.attach(Gtk.Label(label='缩放', xalign=0), 0, 0, 1, 1)
        grid.attach(self.down, 1, 0, 1, 1)
        grid.attach(self.level, 2, 0, 1, 1)
        grid.attach(self.up, 3, 0, 1, 1)
        self.filter = Gtk.ComboBoxText()
        self.filter.get_accessible().set_name('锐化')
        for label in ('关', '低', '中', '高'):
            self.filter.append_text(label)
        self.filter.connect('changed', self.sharpen)
        grid.attach(Gtk.Label(label='锐化', xalign=0), 0, 1, 1, 1)
        grid.attach(self.filter, 1, 1, 3, 1)
        self.info = Gtk.Label(xalign=0)
        grid.attach(self.info, 0, 2, 4, 1)
        grid.attach(Gtk.Label(label='Ctrl + 滚轮缩放，靠近边缘平移', xalign=0), 0, 3, 4, 1)
        self.reset = Gtk.Button(label='恢复默认')
        self.reset.connect('clicked', lambda *_: self.change(0, 2))
        grid.attach(self.reset, 0, 4, 4, 1)
        grid.show_all()
        self.update()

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
            self.level.remove_all()
            self.level.append('0', '适应窗口')
            for z in sorted({250, 500, 750, 1000, 1250, 1500, 2000, 3000, 4000, self.zoom} - {0}):
                self.level.append(str(z), '原始比例' if z == 1000 else f'{z/10:g}%')
            self.level.set_active_id(str(self.zoom))
            self.filter.set_active(self.sharpness)
        finally:
            self.syncing = False
        self.update_info()

    def update_info(self):
        factor = self.factor()
        self.down.set_sensitive(factor > 100)
        self.up.set_sensitive(factor < 4000)
        native = round(factor) == 1000
        self.filter.set_sensitive(not native)
        self.info.set_text(f'显示比例 {factor/10:.1f}%' + (' · 原始像素，跳过锐化' if native else ''))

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
        if not self.syncing and widget.get_active() >= 0:
            self.change(self.zoom, widget.get_active())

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
