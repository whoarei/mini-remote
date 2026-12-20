"""GTK palette and shared controls for the main window."""
import re
import tempfile
from pathlib import Path
import user_store
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk


MODES = {'system': '跟随系统', 'light': '浅色', 'dark': '深色'}
PRESETS = {'#63758e': '雾灰', '#225de9': '蓝色', '#00b89c': '青绿', '#ffcc38': '金黄',
           '#f75da2': '粉色', '#ff8066': '珊瑚橙', '#a25bff': '紫色', '#101010': '黑白'}
DEFAULT = '#225de9'
PALETTE = {
    'canvas': ('#f5f6f8', '#171c23'),
    'paper': ('#ffffff', '#20252d'),
    'ink': ('#1b2430', '#f1f3f7'),
    'subtle': ('#596676', '#b0bdcb'),
    'line': ('#e9ecf0', '#313945'),
    'online': ('#08765d', '#64dbba'),
    'pending': ('#a85905', '#ffc174'),
    'danger': ('#bb3346', '#ff93a0'),
    'transfer': ('#505050', '#d3d3d3'),
}

CSS = """
@define-color tint mix(@paper, @accent, 0.09);
@define-color hover mix(@paper, @accent, 0.07);
@define-color surface mix(@paper, @ink, 0.032);
@define-color neutral mix(@paper, @ink, 0.059);
@define-color edge mix(@paper, @ink, 0.15);
#main, #main stack, #main viewport { background:@paper; color:@ink; font-size:14px; }
#main label, #caption label { color:inherit; }
#caption, #bottom, #rail, #main .card { background:@paper; color:@ink; }
#caption { min-height:49px; padding:0 8px 0 18px; border-bottom:1px solid @line; }
#caption #brand { font-size:16px; font-weight:600; }
#main #count { color:@subtle; font-size:13px; }
#main #detail, #main #hint, #main #local, #main #elapsed,
#main #status, #main #explanation { color:@subtle; font-size:13px; }
#main #title { font-size:19px; font-weight:bold; }
#main #heading, #main #machine { font-size:14px; font-weight:600; }
#main button, #caption button {
    background:transparent; color:@accent; border:0; padding:6px 8px; min-height:20px; min-width:0;
    box-shadow:none; text-shadow:none; border-radius:8px; font-size:13px; }
#main button:hover, #caption button:hover { background:@hover; }
#main button:focus { outline-color:@accent; }
#caption button { color:@ink; min-width:28px; min-height:30px; }
#caption #version { color:@subtle; font-size:12px; font-weight:normal; padding:0 6px; }
#caption #version:hover { color:@accent; }
#caption #palette, #caption #palette #symbol, #main #symbol { color:@subtle; }
#main #theme { background:@neutral; min-width:92px; border-radius:6px; }
#appearance { background:@paper; color:@ink; border:1px solid @line; border-radius:14px; }
#appearance label, #appearance image { color:inherit; }
#appearance button { background:@paper; color:@ink; border:1px solid @line; padding:6px 12px;
    min-height:22px; min-width:0; box-shadow:none; text-shadow:none; }
#appearance button:hover { background:@hover; }
#appearance .selected { color:@accent; background:@tint; font-weight:bold; }
#appearance #swatches button { padding:0; min-width:21px; min-height:21px; border-radius:50%;
    border-color:alpha(@ink,0.18); }
#appearance #swatches #color0 { background:linear-gradient(to right,#cbd5e5 50%,white 50%); }
#appearance #swatches .selected { box-shadow:0 0 0 4px @accent, 0 0 0 3px @paper; }
#caption #update-dot { background:#ef404e; border-radius:50%; min-width:7px; min-height:7px; }
#rail { padding:16px 7px 12px; background:@canvas; border-right:1px solid @line; }
#main #rail button { min-width:57px; min-height:60px; padding:0; color:@subtle; }
#main #rail #symbol { color:inherit; }
#main #rail button:checked { color:@accent; background:@tint; font-weight:600; }
#bottom { min-height:41px; padding:0 18px; border-top:1px solid @line; }
#main #info { background:@surface; border:1px solid @line; border-radius:9px; padding:12px 16px; }
#main #info #heading { font-size:15px; }
#main #form button:not(#action) { color:@subtle; }
#main #form button:not(#action):hover, #main #refresh:hover #symbol { color:@accent; }
#main #select-peer { color:@ink; padding:0; }
#main #select-peer #detail, #main #option #detail { font-size:12px; }
#main #info stack, #main .card viewport { background:transparent; color:@ink; }
#main #peer { padding:6px 0; min-height:54px; }
#main #peer #online, #main #peer #pending { font-size:13px; }
#main #peer + #peer, #main #member + #member { border-top:1px solid @line; }
#main #member { padding:4px 0; }
#main #member #elapsed { font-family:monospace; }
#main #badge { padding:7px; min-height:22px; background:@canvas; border-radius:7px; color:@subtle; }
#main #quick { background:@neutral; color:@ink; min-width:54px; border-radius:6px; }
#main #diagnose, #main #peers #quick {
    background:@paper; color:@ink; border:1px solid @edge; padding:5px 10px; border-radius:6px; }
#main #theme:hover, #main #quick:hover, #main #diagnose:hover,
#main #peers #quick:hover { background:@hover; }
#diagnostics, #diagnostics viewport, #device-name { background:@paper; color:@ink; font-size:13px; }
#diagnostics label, #device-name label { color:inherit; }
#diagnostics #diag-checks { background:@canvas; padding:14px; border-radius:10px; font-weight:bold; }
#diagnostics #diag-muted { color:@subtle; font-weight:normal; }
#diagnostics .warning { color:@pending; }
#diagnostics button, #device-name button { color:@accent; background:transparent; padding:7px 14px; border:0; border-radius:8px; box-shadow:none; text-shadow:none; }
#device-name #suggest-name { background:@tint; }
#diagnostics button:hover, #device-name button:hover { background:@hover; }
#diagnostics button#diag-copy, #device-name button#save-name { color:@paper; background:@accent; font-weight:bold; }
#diagnostics button:disabled, #device-name button:disabled { opacity:0.5; }
#device-name #name-error { color:@danger; }
#direct, #direct viewport { background:@paper; color:@ink; font-size:13px; }
#direct label { color:inherit; }
#direct #heading { font-size:14px; font-weight:600; }
#direct #detail { font-size:12px; color:@subtle; }
#direct #invite { background:@surface; border:1px solid @line; border-radius:8px; padding:10px 12px; }
#direct #direct-row { min-height:54px; border-top:1px solid @line; padding:4px 0; }
#direct button { background:transparent; color:@accent; border:0; padding:7px 10px;
    min-height:18px; border-radius:7px; box-shadow:none; text-shadow:none; }
#direct #use { background:@tint; }
#direct button:hover { background:@hover; }
#direct #primary { background:@accent; color:@paper; padding:10px 14px; font-weight:bold; }
#direct #error { color:@danger; }
#direct #online { color:@online; }
#direct #pending { color:@pending; }
#direct entry, #direct combobox button { background:@paper; color:@ink; border:1px solid @edge;
    border-radius:7px; min-height:30px; padding:4px 10px; box-shadow:none; caret-color:@ink; }
#direct entry:focus { border-color:@accent; box-shadow:0 0 0 2px @tint; }
#direct combobox button { font:bold 14px monospace; min-height:22px; }
#direct combobox button:disabled { background:transparent; border-color:transparent; }
#main #chatpage #heading { font-size:15px; }
#main #chatpage entry { font-size:13px; min-height:36px; background:@canvas; border:0; }
#main #chat-tools button:not(#transfer-tool) { color:@subtle; }
#main #chat-tools button#endchat { color:@danger; }
#main #chatlocal { color:@ink; background:@neutral; }
#main #chatlocal:hover { background:@hover; }
#main #chatrow { padding:7px 9px; min-height:44px; border-radius:7px; }
#main #chatrow #chatname { color:@ink; font-size:14px; font-weight:500; }
#main #chatrow #detail { font-size:12px; }
#main #chatrow.active { background:@tint; box-shadow:inset 3px 0 @accent; }
#main #chatrow.active #chatname { font-weight:600; }
#main #chatrow.active #symbol { color:@accent; }
#main #chatrow:hover { background:@hover; }
#main #conversation { background:@surface; border:1px solid @line; border-radius:9px; }
#main #chat-in, #main #chat-out { background:@paper; padding:9px 13px; border-radius:12px; }
#main #chat-out { background:@tint; }
#main #conversation viewport { background:transparent; }
#main #file-card, #main #photo-card { background:@paper; border:1px solid @line; border-radius:11px; }
#main #file-card { padding:10px 12px; }
#main #transfer-tool { padding:5px; min-width:19px; min-height:19px; color:@transfer; }
#main #transfer-tool image, #main #photo-card image { color:@transfer; }
#main #transfer-tool:hover, #main #transfer-tool:focus { background:alpha(@transfer,0.10); }
#main #transfer-tool:active { background:alpha(@transfer,0.18); }
#main #chat-picture { padding:0; border-radius:0; background:@canvas; }
#main #chat-picture:disabled { opacity:1; }
#main #transfer-name { font-size:13px; font-weight:600; }
#main #transfer-detail { font-size:12px; color:@subtle; }
#main #file-type { font-size:10px; border-radius:5px; background:#607595; color:white; font-weight:bold; }
#main #file-type.ext-PDF { background:#df5055; }
#main #file-type.ext-ZIP, #main #file-type.ext-RAR { background:#c37714; }
#main #file-type.ext-XLS, #main #file-type.ext-XLSX { background:#138267; }
#main #file-type.ext-DOC, #main #file-type.ext-DOCX { background:#4079d6; }
#main #message-box { border:1px solid @edge; border-radius:9px; padding:5px; }
#main #message-box text, #main #message-box textview { background:@paper; color:@ink; }
#main #status.live, #main #online { color:@online; }
#main #status.waiting, #main #pending { color:@pending; }
#main #danger { color:@danger; }
#main #action { background:@accent; color:@paper; font-size:14px; font-weight:600; min-height:32px; padding:6px 16px; border-radius:7px; }
#main #action:hover { background:mix(@accent,@ink,0.15); }
#main switch:checked, #main check:checked { background:@accent; color:@paper; border-color:@accent; }
#main button:disabled { opacity:0.55; }
#main entry, #main combobox button, #device-name entry {
    min-height:40px; border:1px solid @line; border-radius:8px; background:@paper;
    color:@ink; padding:0 12px; box-shadow:none; }
#main #form entry { border-color:@edge; min-height:44px; border-radius:7px; }
#main #form entry, #main #chatpage entry { caret-color:@ink; }
#main #form entry:focus, #main entry:focus, #device-name entry:focus { background:@paper; border-color:@accent; box-shadow:0 0 0 3px alpha(@accent,0.14); }
#main entry image, #main entry placeholder, #device-name entry placeholder { color:@subtle; }
#main #form entry placeholder, #main #chatpage entry placeholder { opacity:1; }
#main combobox button { min-height:32px; padding:0 8px; }
#main separator { background:@line; min-height:1px; }
#main #host-detail { color:@accent; font-size:23px; font-weight:bold; }
#main #info.peer #host-detail { font-size:22px; }
#main progressbar trough, #main progressbar progress {
    border:none; min-height:5px; background:@line; border-radius:4px; }
#main progressbar progress { background:@accent; }
#main #option + #option { border-top:1px solid @line; }
#main #option #heading { font-weight:500; }
#main #option #topic { min-width:24px; min-height:24px; padding:0; }
#main #option #topic:hover #symbol, #main #option #topic:focus #symbol { color:@accent; }
#main #option switch { padding:3px; border:0; min-height:16px; min-width:33px; border-radius:16px; }
#main #option switch:not(:checked) { background:mix(@subtle, @paper, 0.3); }
#main #option switch slider { margin:0; min-width:16px; min-height:16px; border:0; border-radius:16px; background:white; box-shadow:none; }
#main #access-form { padding:0 2px; }
#main #access-title { font-size:16px; font-weight:600; }
#main #access-form entry { min-width:50px; }
#main #access-form #heading { margin-top:4px; }
#main #access-form checkbutton { color:@ink; }
"""

VIEWER_CSS = """
#viewer-tools { background:@paper; padding:6px 12px; }
#viewer-tools label { color:@subtle; font-size:13px; }
#viewer-tools button { background:@canvas; border:0; border-radius:7px; padding:4px 12px;
    color:@ink; box-shadow:none; text-shadow:none; }
#viewer-tools button:hover { background:@tint; }
#viewer-tools button label { color:inherit; }
#viewer-tools #danger { color:@danger; }
"""


def foreground(color, dark):
    # Match the WebView's contrast adjustment, including for custom colors.
    rgb = bytes.fromhex(color[1:])
    for i in range(101):
        mixed = bytes(max(0, int((v + (255 - v) * i / 100 if dark else v - 255 * i / 100) + .5))
                      for v in rgb)
        r, g, b = (v / 3294.6 if v <= 10 else ((v / 255 + .055) / 1.055) ** 2.4 for v in mixed)
        luminance = .2126 * r + .7152 * g + .0722 * b
        if (luminance >= .48 if dark else luminance <= .135):
            return '#' + mixed.hex()


class Appearance:
    def __init__(self, zoom=100):
        self.zoom = zoom
        self.path = Path(GLib.get_user_config_dir()) / 'mini-remote' / 'appearance'
        self.mode = 'system'
        self.accent = DEFAULT
        try:
            mode, _, accent = user_store.read(self.path).strip().partition(' ')
            if mode in MODES:
                self.mode = mode
            if re.fullmatch('#[0-9a-f]{6}', accent):
                self.accent = accent
        except (OSError, UnicodeError):
            pass
        self.icon_updates = []
        self.indicator_dir = None
        self.provider = Gtk.CssProvider()
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), self.provider, 600)
        self.settings = Gtk.Settings.get_default()
        self.settings.connect('notify::gtk-theme-name', self.apply)
        self.settings.connect('notify::gtk-application-prefer-dark-theme', self.apply)
        self.apply()

    def px(self, size):
        return round(size * self.zoom / 100)

    def apply(self, *_):
        dark = self.mode == 'dark'
        if self.mode == 'system':
            dark = (self.settings.props.gtk_application_prefer_dark_theme or
                    'dark' in self.settings.props.gtk_theme_name.lower())
        self.dark = dark
        self.foreground = foreground(self.accent, dark)
        colors = ''.join(f'@define-color {key} {values[int(dark)]};\n'
                         for key, values in PALETTE.items())
        colors += f'@define-color accent {self.foreground};\n'
        colors += ''.join(f'#appearance #color{i} {{ background:{value}; }}\n'
                          for i, value in enumerate(PRESETS))
        colors += f'#appearance #custom.selected {{ background:{self.accent}; }}\n'
        # Start from the original dimensions on every change. Leave 1px dividers
        # and the independent viewer toolbar at their native size.
        css = re.sub(r'\b(\d+)px\b', lambda m: f'{self.px(int(m[1]))}px'
                     if m[1] != '1' else m[0], CSS)
        self.provider.load_from_data((colors + css + VIEWER_CSS).encode())
        for draw in self.icon_updates:
            draw()

    def color(self, key):
        if key == 'accent':
            return self.foreground
        return PALETTE[key][int(self.dark)]

    def select(self, mode, accent):
        self.path.parent.mkdir(mode=0o700, exist_ok=True, parents=True)
        value = mode if accent == DEFAULT else f'{mode} {accent}'
        GLib.file_set_contents(str(self.path), value.encode())
        user_store.mirror(self.path)
        self.mode, self.accent = mode, accent
        self.apply()

    def icon(self, size, live=False):
        svg = Path(__file__).with_name('mini-remote.svg').read_text().replace(DEFAULT, self.foreground)
        if live:
            badge = '<circle cx="53" cy="48" r="10" fill="#0aaf78" stroke="white" stroke-width="3"/>'
            svg = svg.replace('</svg>', badge + '</svg>')
        return render_svg(svg, size)

    def indicator_icon(self, live):
        # AppIndicator accepts a file name instead of a pixbuf. Change the name
        # with the color to invalidate the panel's icon cache.
        if not self.indicator_dir:
            self.indicator_dir = tempfile.TemporaryDirectory(prefix='mini-remote-')
        path = Path(self.indicator_dir.name) / f'icon-{self.foreground[1:]}-{int(live)}.png'
        if not path.exists():
            self.icon(64, live).savev(str(path), 'png', [], [])
        return str(path)


def render_svg(svg, size):
    loader = GdkPixbuf.PixbufLoader.new_with_type('svg')
    loader.set_size(size, size)
    loader.write(svg.encode())
    loader.close()
    return loader.get_pixbuf()


def card(name, spacing=12):
    box = Gtk.Box(name=name, orientation=Gtk.Orientation.VERTICAL, spacing=spacing)
    box.get_style_context().add_class('card')
    return box


def symbol(name, size=17):
    icon = Gtk.Image.new_from_icon_name(name + '-symbolic', Gtk.IconSize.BUTTON)
    icon.set_pixel_size(size)
    icon.set_name('symbol')
    return icon


class ThemePicker(Gtk.Popover):
    def __init__(self, app):
        super().__init__(name='appearance')
        self.app = app
        grid = Gtk.Grid(column_spacing=16, row_spacing=14, margin=16)
        self.add(grid)
        grid.attach(Gtk.Label(label='主题'), 0, 0, 1, 1)
        modes = Gtk.Box(homogeneous=True)
        modes.get_style_context().add_class('linked')
        grid.attach(modes, 1, 0, 1, 1)
        self.buttons = {}
        for mode, icon in zip(MODES, ('video-display', 'weather-clear', 'weather-clear-night')):
            button = Gtk.Button(label='系统' if mode == 'system' else MODES[mode],
                                image=symbol(icon), always_show_image=True)
            button.connect('clicked', lambda _, key=mode: self.change(mode=key))
            modes.add(button)
            self.buttons[mode] = button
        grid.attach(Gtk.Label(label='配色'), 0, 1, 1, 1)
        swatches = Gtk.Box(name='swatches', spacing=13, halign=Gtk.Align.CENTER)
        grid.attach(swatches, 1, 1, 1, 1)
        for i, (value, title) in enumerate(PRESETS.items()):
            button = Gtk.Button(name=f'color{i}', tooltip_text=title)
            button.get_accessible().set_name(title)
            button.connect('clicked', lambda _, color=value: self.change(accent=color))
            swatches.add(button)
            self.buttons[value] = button
        custom = Gtk.Button(name='custom', tooltip_text='自定义配色')
        custom.get_accessible().set_name('自定义配色')
        custom.add(symbol('list-add', 15))
        custom.connect('clicked', self.custom)
        swatches.add(custom)
        self.buttons['custom'] = custom
        grid.show_all()

    def open(self, button):
        self.set_relative_to(button)
        self.popup()

    def refresh(self):
        theme = self.app.appearance
        selected = theme.accent if theme.accent in PRESETS else 'custom'
        self.app.theme.set_label('●  ' + MODES[theme.mode])
        for key, button in self.buttons.items():
            style = button.get_style_context()
            if key in (theme.mode, selected):
                style.add_class('selected')
            else:
                style.remove_class('selected')
            button.get_accessible().set_description('已选中' if key in (theme.mode, selected) else '')

    def change(self, mode=None, accent=None):
        theme = self.app.appearance
        try:
            theme.select(mode or theme.mode, accent or theme.accent)
        except (OSError, GLib.Error):
            self.popdown()
            self.app.update_notice('无法保存外观设置', '请检查配置目录权限。')

    def custom(self, _):
        self.popdown()
        dialog = Gtk.ColorChooserDialog(title='自定义配色', transient_for=self.app.window,
                                        use_alpha=False)
        rgba = Gdk.RGBA()
        rgba.parse(self.app.appearance.accent)
        dialog.set_rgba(rgba)
        if dialog.run() == Gtk.ResponseType.OK:
            rgba = dialog.get_rgba()
            rgb = bytes(round(v * 255) for v in (rgba.red, rgba.green, rgba.blue))
            self.change(accent='#' + rgb.hex())
        dialog.destroy()


def refresh_button(label):
    button = Gtk.Button(name='refresh', tooltip_text=label)
    button.get_accessible().set_name(label)
    button.add(symbol('view-refresh'))
    return button


def device_icon(system):
    paths = {
        'windows': '<path fill="currentColor" stroke="none" d="M2 5l8-1v7H2zM12 4l10-2v9H12zM2 13h8v7l-8-1zM12 13h10v9l-10-2z"/>',
        'linux': '<path stroke="currentColor" d="M6 16c-1-3 2-5 2-9 0-6 8-7 8 0 0 4 3 6 2 9M8 20q4 2 8 0M8 14q-4 0-5 5l5 2q3-2 0-7Zm8 0q4 0 5 5l-5 2q-3-2 0-7ZM10.5 7v.3m3-.3v.3M10 10l2-1 2 1-2 1Z"/>',
    }
    icon = symbol('computer', 21)
    icon.set_name('badge')
    icon.set_valign(Gtk.Align.CENTER)
    if system in paths:
        svg = f'<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke-width="1.5" stroke-linejoin="round" stroke-linecap="round">{paths[system]}</svg>'
        def draw(widget):
            color = widget.get_style_context().get_color(Gtk.StateFlags.NORMAL)
            value = '#%02x%02x%02x' % tuple(round(v * 255) for v in (color.red, color.green, color.blue))
            try:
                widget.set_from_pixbuf(render_svg(svg.replace('currentColor', value), 22))
            except GLib.Error:
                pass
        draw(icon)
        icon.connect('style-updated', draw)
    return icon
