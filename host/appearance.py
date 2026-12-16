"""GTK palette and shared controls for the main window."""
from pathlib import Path
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk


PALETTE = {
    'canvas': ('#f5f7fb', '#131821'),
    'paper': ('#ffffff', '#1e2531'),
    'ink': ('#18263c', '#edf3ff'),
    'subtle': ('#596c86', '#abbcd2'),
    'line': ('#e3e9f2', '#323e50'),
    'accent': ('#1e58d5', '#92baff'),
    'tint': ('#eaf1ff', '#243b61'),
    'hover': ('#f0f5ff', '#29384d'),
    'online': ('#08765d', '#64dbba'),
    'pending': ('#a85905', '#ffc174'),
    'danger': ('#bb3346', '#ff93a0'),
}

CSS = """
#main, #main stack, #main viewport { background:@paper; color:@ink; font-size:14px; }
#main label, #caption label { color:inherit; }
#caption, #bottom, #rail, #main .card { background:@paper; color:@ink; }
#caption { min-height:49px; padding:0 8px 0 18px; border-bottom:1px solid @line; }
#caption #brand { font-size:17px; font-weight:bold; }
#main #count { color:@subtle; font-size:13px; }
#main #detail, #main #hint, #main #local, #main #elapsed,
#main #status, #main #explanation { color:@subtle; font-size:13px; }
#main #title { font-size:22px; font-weight:bold; }
#main #heading { font-size:15px; font-weight:bold; }
#main #machine { font-size:15px; font-weight:bold; }
#main button, #caption button {
    background:transparent; color:@accent; border:0; padding:6px 8px; min-height:20px; min-width:0;
    box-shadow:none; text-shadow:none; border-radius:8px; font-size:13px; }
#main button:hover, #caption button:hover { background:@hover; }
#caption button { color:@ink; min-width:28px; min-height:30px; }
#rail { padding:18px 8px; background:@canvas; }
#main #rail button { min-width:65px; min-height:66px; padding:0; color:@subtle; }
#main #rail #symbol { color:inherit; }
#main #rail button:checked { color:@accent; background:@tint; font-weight:bold; }
#bottom { min-height:41px; padding:0 18px; border-top:1px solid @line; }
#main #info { background:@canvas; border-radius:14px; padding:24px; }
#main #info #heading { font-size:16px; }
#main #form button:not(#action), #main #refresh #symbol, #main #preferences #symbol,
#main #help #symbol { color:@subtle; }
#main #form button:not(#action):hover, #main #refresh:hover #symbol { color:@accent; }
#main #select-peer { color:@ink; padding:0; }
#main #select-peer label { font-size:15px; }
#main #select-peer #detail { font-size:13px; }
#main #info stack, #main .card viewport { background:transparent; color:@ink; }
#main #peer { padding:10px 0; min-height:50px; }
#main #peer + #peer, #main #member + #member { border-top:1px solid @line; }
#main #member { padding:4px 0; }
#main #member #elapsed { font-family:monospace; }
#main #badge { padding:9px; background:@tint; border-radius:10px; color:@accent; }
#main #badge.linux { background:alpha(@online,0.11); }
#main #quick { background:@canvas; min-width:54px; }
#main #quick:hover { background:@hover; }
#main #status.live, #main #online { color:@online; }
#main #status.waiting, #main #pending { color:@pending; }
#main #danger { color:@danger; }
#main #action { background:#225de9; color:white; font-size:14px; font-weight:bold; min-height:32px; padding:6px 16px; }
#main #action:hover { background:#194fc9; }
#main button:disabled { opacity:0.55; }
#main entry, #main combobox button {
    min-height:40px; border:1px solid @line; border-radius:8px; background:@paper;
    color:@ink; padding:0 12px; box-shadow:none; }
#main #form entry { background:@canvas; border-color:transparent; min-height:44px; }
#main #form entry.prefixed { padding-left:44px; }
#main #code-prefix { color:@subtle; font:bold 16px monospace; }
#main #form entry:focus, #main entry:focus { background:@paper; border-color:#427aff; box-shadow:0 0 0 3px alpha(#427aff,0.14); }
#main entry image, #main entry placeholder { color:@subtle; }
#main combobox button { min-height:32px; padding:0 8px; }
#main separator { background:@line; min-height:1px; }
#main #code { color:@accent; font-size:23px; font-weight:bold; }
#main #info.invite #code { font:bold 34px monospace; }
#main #info.peer #code { font-size:22px; }
#main progressbar trough, #main progressbar progress {
    border:none; min-height:5px; background:@line; border-radius:4px; }
#main progressbar progress { background:#306cf1; }
#main #symbol { color:@accent; }
#main #option + #option { border-top:1px solid @line; }
#main #option #topic { min-width:20px; min-height:20px; padding:0; }
#main #access-form { padding:0 2px; }
#main #access-form checkbutton { color:@ink; }
#viewer-tools { background:@paper; padding:6px 12px; }
#viewer-tools label { color:@subtle; font-size:13px; }
#viewer-tools button { background:@canvas; border:0; border-radius:7px; padding:4px 12px;
    color:@ink; box-shadow:none; text-shadow:none; }
#viewer-tools button:hover { background:@tint; }
#viewer-tools button label { color:inherit; }
#viewer-tools #danger { color:@danger; }
"""


class Appearance:
    def __init__(self):
        self.path = Path(GLib.get_user_config_dir()) / 'mini-remote' / 'appearance'
        self.mode = 'system'
        try:
            mode = self.path.read_text().strip()
            if mode in ('dark', 'light'):
                self.mode = mode
        except (OSError, UnicodeError):
            pass
        self.icon_updates = []
        self.provider = Gtk.CssProvider()
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), self.provider, 600)
        self.settings = Gtk.Settings.get_default()
        self.settings.connect('notify::gtk-theme-name', self.apply)
        self.settings.connect('notify::gtk-application-prefer-dark-theme', self.apply)
        self.apply()

    def apply(self, *_):
        dark = self.mode == 'dark'
        if self.mode == 'system':
            dark = (self.settings.props.gtk_application_prefer_dark_theme or
                    'dark' in self.settings.props.gtk_theme_name.lower())
        self.dark = dark
        colors = ''.join(f'@define-color {key} {values[int(dark)]};\n'
                         for key, values in PALETTE.items())
        self.provider.load_from_data((colors + CSS).encode())
        for draw in self.icon_updates:
            draw()

    def color(self, key):
        return PALETTE[key][int(self.dark)]

    def select(self, mode):
        self.path.parent.mkdir(mode=0o700, exist_ok=True, parents=True)
        GLib.file_set_contents(str(self.path), mode.encode())
        self.mode = mode
        self.apply()


def card(name, spacing=12):
    box = Gtk.Box(name=name, orientation=Gtk.Orientation.VERTICAL, spacing=spacing)
    box.get_style_context().add_class('card')
    return box


def symbol(name, size=17):
    icon = Gtk.Image.new_from_icon_name(name + '-symbolic', Gtk.IconSize.BUTTON)
    icon.set_pixel_size(size)
    icon.set_name('symbol')
    return icon


def refresh_button(label):
    button = Gtk.Button(name='refresh', tooltip_text=label)
    button.get_accessible().set_name(label)
    button.add(symbol('view-refresh'))
    return button


def device_icon(system):
    paths = {
        'windows': '<path fill="#3976ec" stroke="none" d="M2 5l8-1v7H2zM12 4l10-2v9H12zM2 13h8v7l-8-1zM12 13h10v9l-10-2z"/>',
        'linux': '<path stroke="#1ca17e" d="M6 16c-1-3 2-5 2-9 0-6 8-7 8 0 0 4 3 6 2 9M8 20q4 2 8 0M8 14q-4 0-5 5l5 2q3-2 0-7Zm8 0q4 0 5 5l-5 2q-3-2 0-7ZM10.5 7v.3m3-.3v.3M10 10l2-1 2 1-2 1Z"/>',
    }
    icon = symbol('computer', 21)
    icon.set_name('badge')
    if system in paths:
        icon.get_style_context().add_class(system)
        svg = f'<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke-width="1.5" stroke-linejoin="round" stroke-linecap="round">{paths[system]}</svg>'
        try:
            loader = GdkPixbuf.PixbufLoader.new_with_type('svg')
            loader.write(svg.encode())
            loader.close()
            icon.set_from_pixbuf(loader.get_pixbuf())
        except GLib.Error:
            pass
    return icon
