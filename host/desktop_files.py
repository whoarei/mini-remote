"""Local X11 file selection, drag destination and viewer progress card."""
from pathlib import Path
import time
from gi.repository import Gdk, Gio, GLib, Gtk, Pango


def paths_for(uris):
    paths = []
    for uri in uris or ():
        try:
            path, host = GLib.filename_from_uri(uri)
        except GLib.Error:
            return []
        if host not in (None, '', 'localhost') or not Path(path).is_absolute():
            return []
        paths.append(path)
    return paths


def request_paths(clip, callback):
    def received(owner, uris, *_):
        if uris:
            # Browsers also expose links as URI lists. Let plain text handle them.
            callback(paths_for(uris) if any(u.startswith('file:') for u in uris) else None)
            return

        def copied_files(_, selection, *__):
            raw = selection.get_data() or b''
            lines = raw.decode('utf-8', 'replace').splitlines()
            callback(paths_for(lines[1:]) if lines and lines[0] in ('copy', 'cut') else None)

        owner.request_contents(Gdk.Atom.intern('x-special/gnome-copied-files', False), copied_files)

    clip.request_uris(received)


# Gtk.Clipboard.set_with_data is not introspectable in GTK 3. Keep a small
# selection owner alive so both GNOME and URI-list consumers can paste.
_owner = None


def watch(clip, changed):
    # X11 may deliver the notification for our previous set_paths after the
    # next shortcut. That widget is immutable and only owns one selection.
    previous = _owner.get_window() if _owner else None

    def notify(_, event):
        if previous and event and event.reason == Gdk.OwnerChange.NEW_OWNER and event.owner == previous:
            return
        changed()

    return clip.connect('owner-change', notify)


def set_paths(paths):
    global _owner
    if not paths or not all(isinstance(p, str) and Path(p).is_absolute() for p in paths):
        return False
    uris = [Gio.File.new_for_path(p).get_uri() for p in paths]

    def provide(_, data, info, timestamp):
        if info == 0:
            data.set_uris(uris)
        else:
            data.set(data.get_target(), 8, ('copy\n' + '\n'.join(uris)).encode())

    widget = Gtk.Invisible()
    widget.connect('selection-get', provide)
    for i, target in enumerate(('text/uri-list', 'x-special/gnome-copied-files')):
        Gtk.selection_add_target(widget, Gdk.SELECTION_CLIPBOARD, Gdk.Atom.intern(target, False), i)
    if not Gtk.selection_owner_set(widget, Gdk.SELECTION_CLIPBOARD, Gdk.CURRENT_TIME):
        widget.destroy()
        return False
    if _owner:
        _owner.destroy()
    _owner = widget
    return True


def active_window():
    return Gdk.Screen.get_default().get_active_window()


def host_clip(app, clip, token, op, paths, permitted):
    if not hasattr(app, 'file_watches'):
        app.file_watches = {}
    if op == 'file_watch' and permitted():
        if len(app.file_watches) >= 16:
            return False
        state = [active_window(), None, True]
        state[1] = watch(clip, lambda: state.__setitem__(2, False))
        app.file_watches[token] = state
        return True
    state = app.file_watches.pop(token, None)
    if not state:
        return False
    clip.disconnect(state[1])
    return (op == 'file_paste' and permitted() and state[2] and state[0] is not None
            and active_window() == state[0] and set_paths(paths))


class FileCard:
    def __init__(self, viewer, frame):
        self.v = viewer
        self.supported = self.running = False
        self.timer = self.copy_handler = self.copy_token = None
        self.box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7,
                           halign=Gtk.Align.END, valign=Gtk.Align.END, margin=16, no_show_all=True)
        self.box.set_name('file-progress')
        css = Gtk.CssProvider()
        css.load_from_data(b"""
            #file-progress { background: #182231; color: #edf3fe; padding: 11px 16px 16px;
                             border-radius: 10px; min-width: 332px; }
            #file-progress label { color: #adbbcf; font-size: 12px; }
            #file-progress #file-name { color: #edf3fe; font-weight: bold; font-size: 14px; }
            #file-progress button { background: #2d3b50; border: none; border-radius: 6px;
                                    padding: 5px 11px; min-height: 16px; box-shadow: none; }
            #file-progress button label { color: #edf3fe; text-shadow: none; }
            #file-progress button:hover { background: #40546c; }
            #file-progress #file-percent { color: #92baff; font-weight: bold; }
            #file-progress progress, #file-progress trough { border: none; min-height: 6px;
                                                          border-radius: 3px; background: #354359; }
            #file-progress progress { background: #92baff; }
            #file-progress.done progress { background: #51dbb0; }
            #file-progress.done #file-percent { color: #51dbb0; }
            #file-progress.failed #file-name { color: #ff8f90; }
        """)
        Gtk.StyleContext.add_provider_for_screen(self.box.get_screen(), css, 600)
        self.box.connect('destroy', lambda w: Gtk.StyleContext.remove_provider_for_screen(w.get_screen(), css))
        row = Gtk.Box(spacing=12)
        self.title = Gtk.Label(name='file-name', xalign=0, ellipsize=Pango.EllipsizeMode.MIDDLE,
                               max_width_chars=26)
        self.detail = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END, max_width_chars=36)
        self.percent = Gtk.Label(name='file-percent', xalign=1)
        self.button = Gtk.Button(label='取消', can_focus=False)
        self.button.connect('clicked', self.cancel)
        row.pack_start(self.title, True, True, 0)
        row.pack_end(self.button, False, False, 0)
        self.box.add(row)
        stats = Gtk.Box(spacing=12)
        stats.pack_start(self.detail, True, True, 0)
        stats.pack_end(self.percent, False, False, 0)
        self.box.add(stats)
        self.bar = Gtk.ProgressBar()
        self.box.add(self.bar)
        for widget in self.box.get_children():
            widget.show_all()
        frame.add_overlay(self.box)
        if not viewer.watch:
            viewer.area.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
            viewer.area.drag_dest_add_uri_targets()
            viewer.area.connect('drag-data-received', self.dropped)

    def valid(self):
        v = self.v
        return (self.supported and v.clipboard_shortcuts() and v.enabled and not v.closed
                and not v.app.locked and not v.input_stalled and time.monotonic() - v.last < 1)

    def dropped(self, widget, context, x, y, data, info, timestamp):
        if not self.v.layout:
            return
        left, top, width, height = self.v.layout
        if left <= x < left + width and top <= y < top + height:
            self.send(paths_for(data.get_uris()), True)

    def send(self, paths, drop=False):
        if self.running:
            return False
        if not self.valid() or not 1 <= len(paths) <= 16:
            self.show(dict(title='无法发送文件', detail='请检查控制权和剪贴板共享，一次最多 16 个文件',
                           percent=0, running=False, failed=True))
            return False
        v = self.v
        scope = dict(id=v.target, epoch=v.epoch, lease=v.control['version'], token=time.monotonic_ns())
        v.send('file_send', scope=scope, drop=drop, paths=paths)
        return True

    def cancel(self, *_):
        if self.running:
            self.v.send('file_cancel')
        else:
            if self.timer:
                GLib.source_remove(self.timer)
            self.hide()
        self.clear_copy()

    def clear_copy(self):
        if self.copy_handler:
            Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).disconnect(self.copy_handler)
        self.copy_handler = self.copy_token = None

    def arm(self, token):
        self.clear_copy()
        self.copy_token = token
        clip = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        self.copy_handler = watch(clip, self.clear_copy)

    def close(self):
        self.clear_copy()
        if self.timer:
            GLib.source_remove(self.timer)
            self.timer = None

    def hide(self):
        self.box.hide()
        self.timer = None
        return False

    def show(self, panel):
        if self.timer:
            GLib.source_remove(self.timer)
            self.timer = None
        self.running = panel['running']
        style = self.box.get_style_context()
        style.remove_class('done')
        style.remove_class('failed')
        if not self.running:
            if panel['failed'] or panel['percent'] == 100:
                style.add_class('failed' if panel['failed'] else 'done')
            if panel.get('paths'):
                valid = self.valid() and self.copy_token == panel['scope']['token']
                self.clear_copy()
                if not valid or not set_paths(panel['paths']):
                    panel['detail'] = '文件已保存到本机接收目录，剪贴板未更改'
            self.clear_copy()
            self.timer = GLib.timeout_add(4400, self.hide)
        self.title.set_text(panel['title'])
        self.detail.set_text(panel['detail'])
        self.button.set_label('取消' if self.running else '关闭')
        self.percent.set_text(f"{panel['percent']}%" if self.running or panel['percent'] else '')
        self.bar.set_fraction(panel['percent'] / 100)
        self.box.show()
