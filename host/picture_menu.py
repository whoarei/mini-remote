"""Shared layout and segmented controls for the GTK viewer's picture popover."""
import re

from gi.repository import GLib, GObject, Gtk

import user_store


CSS = """
#picture-menu, #viewer-tools {
    background: #182231; color: #edf3fe; border: 0; font-size: 13px;
}
#viewer-tools { padding: 6px 10px; }
#picture-menu label, #viewer-tools label { color: inherit; }
#picture-menu button, #viewer-tools button {
    background: #253143; color: #edf3fe; border: 0; border-radius: 7px;
    box-shadow: none; text-shadow: none; min-height: 29px; min-width: 0; padding: 1px 8px;
}
#picture-menu button:hover, #viewer-tools button:hover { background: #354359; }
#picture-menu button:checked, #viewer-tools button:checked {
    background: @picture_accent; color: #101824; font-weight: bold;
}
#picture-menu button:disabled, #viewer-tools button:disabled { color: #8795a8; }
#picture-menu button:checked:disabled { background: #354359; }
#picture-menu #scale { background: transparent; font-size: 14px; font-weight: bold; }
#picture-menu #scale:hover { background: #354359; }
#picture-menu #scale:checked { color: @picture_accent; }
#picture-menu button:focus { outline: 1px solid @picture_accent; outline-offset: 1px; }
#picture-menu .reset { color: @picture_accent; background: transparent; }
#picture-menu .reset:hover { background: #253143; }
#picture-menu .heading { font-size: 16px; font-weight: bold; }
#picture-menu .summary { font-size: 12px; font-weight: bold; }
#picture-menu .detail { color: #adbbcf; font-size: 12px; }
#picture-menu separator { background: #354359; }
#viewer-tools #danger { color: #ff8f90; }
"""


def viewer_accent():
    # Match the dark toolbar contrast adjustment in client/ui/appearance.js.
    color = user_store.optional('read', key='accent')
    if not isinstance(color, str) or not re.fullmatch(r'#[0-9a-fA-F]{6}', color):
        color = '#225de9'
    rgb = bytes.fromhex(color[1:])
    for i in range(101):
        mixed = bytes(int(v + (255 - v) * i / 100 + .5) for v in rgb)
        r, g, b = (v / 3294.6 if v <= 10 else ((v / 255 + .055) / 1.055) ** 2.4 for v in mixed)
        if .2126*r + .7152*g + .0722*b >= .48:
            return '#' + mixed.hex()


class Choices(Gtk.Box):
    """One active choice, or none when the current zoom is a custom percentage."""
    __gsignals__ = {'changed': (GObject.SignalFlags.RUN_FIRST, None, ())}

    def __init__(self, name, items):
        super().__init__(homogeneous=True, spacing=4)
        self.get_accessible().set_name(name)
        self.active_id = None
        self.buttons = {}
        for key, label in items.items():
            button = Gtk.ToggleButton(label=label)
            button.connect('toggled', self.toggled, key)
            self.buttons[key] = button
            self.add(button)

    def toggled(self, button, key):
        if button.get_active():
            self.set_active_id(key)
        elif key == self.active_id:
            button.set_active(True)

    def get_active_id(self):
        return self.active_id

    def set_active_id(self, key):
        if self.active_id != key:
            self.active_id = key
            for value, button in self.buttons.items():
                button.set_active(value == key)
            self.emit('changed')


def column(rows, summary, detail, hint=None):
    grid = Gtk.Grid(column_spacing=12, row_spacing=6, width_request=352)
    for i, (label, widget) in enumerate(rows):
        grid.attach(Gtk.Label(label=label, xalign=0, width_chars=5), 0, i, 1, 1)
        widget.set_hexpand(True)
        grid.attach(widget, 1, i, 1, 1)
    grid.attach(Gtk.Separator(margin_top=3, margin_bottom=2), 0, len(rows), 2, 1)
    notes = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
    if hint is not None:
        hint.get_style_context().add_class('detail')
        notes.add(hint)
    summary.get_style_context().add_class('summary')
    detail.get_style_context().add_class('detail')
    notes.add(summary)
    notes.add(detail)
    grid.attach(notes, 0, len(rows)+1, 2, 1)
    return grid


class PictureMenu(Gtk.Popover):
    def __init__(self, viewer, video, display):
        super().__init__(relative_to=viewer.picture_button, name='picture-menu')
        viewer.picture_button.set_popover(self)
        viewer.local_menu(self)
        provider = Gtk.CssProvider()
        provider.load_from_data((f'@define-color picture_accent {viewer_accent()};\n' + CSS).encode())
        screen = viewer.window.get_screen()
        Gtk.StyleContext.add_provider_for_screen(screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION + 1)
        self.connect('destroy', lambda *_: Gtk.StyleContext.remove_provider_for_screen(screen, provider))

        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, margin=10)
        self.add(content)
        header = Gtk.Box(spacing=8)
        content.add(header)
        self.tabs = Choices('画面设置', {'video': '远端传输', 'display': '本地显示'})
        self.tabs.set_active_id('video')
        header.pack_start(self.tabs, True, True, 0)
        columns = Gtk.Box(spacing=16)
        content.add(columns)
        self.divider = Gtk.Separator(orientation=Gtk.Orientation.VERTICAL)
        self.sections = []
        for i, (name, reset, body) in enumerate((('远端传输', viewer.reset_video, video),
                                                ('本地显示', viewer.display.reset, display))):
            title = Gtk.Label(label=name, xalign=0, margin_start=24*i)
            title.get_style_context().add_class('heading')
            reset.get_style_context().add_class('reset')
            reset.set_image(Gtk.Image.new_from_icon_name('edit-undo-symbolic', Gtk.IconSize.MENU))
            reset.set_always_show_image(True)
            header.pack_start(title, True, True, 0)
            header.pack_start(reset, False, False, 0)
            if i:
                columns.add(self.divider)
            columns.pack_start(body, True, True, 0)
            self.sections.append((title, reset, body))
        content.show_all()
        self.wide = None
        self.tabs.connect('changed', self.arrange)
        viewer.window.connect('size-allocate', self.resize)
        self.resize(viewer.window, viewer.window.get_allocation())

    def resize(self, window, allocation):
        wide = allocation.width >= 800
        if wide != self.wide:
            self.wide = wide
            # GTK discards resize requests made during the window's allocation.
            GLib.idle_add(self.arrange)

    def arrange(self, *_):
        self.tabs.set_visible(not self.wide)
        self.divider.set_visible(self.wide)
        page = 1 if self.tabs.get_active_id() == 'display' else 0
        for i, (title, reset, body) in enumerate(self.sections):
            title.set_visible(self.wide)
            reset.set_visible(self.wide or i == page)
            body.set_visible(self.wide or i == page)
