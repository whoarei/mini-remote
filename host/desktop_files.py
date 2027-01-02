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


def watch(clip, changed, *, after=None):
    # X11 may deliver the notification for our previous set_paths after the
    # next shortcut. That widget is immutable and only owns one selection.
    previous = _owner.get_window() if _owner else None

    def notify(_, event):
        # After writing a remote selection, our own owner-change may still
        # be queued. Compare X server timestamps, including 32-bit wrap.
        if after is not None and event and not 0 < (event.time - after) % (1 << 32) < (1 << 31):
            return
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


def file_manager(window):
    # GTK's property_get cannot allocate the X11 result in PyGObject.
    # Read only WM_CLASS on the Xdnd destination, never window titles.
    import ctypes as c
    from gi.repository import GdkX11
    if not isinstance(window, GdkX11.X11Window):
        return False
    x11 = c.CDLL('libX11.so.6')
    gdk = c.CDLL('libgdk-3.so.0')
    gdk.gdk_x11_get_default_xdisplay.restype = c.c_void_p
    hint = (c.c_void_p * 2)()
    x11.XGetClassHint.argtypes = [c.c_void_p, c.c_ulong, c.POINTER(c.c_void_p)]
    x11.XFree.argtypes = [c.c_void_p]
    display = window.get_display()
    display.error_trap_push()
    try:
        if not x11.XGetClassHint(gdk.gdk_x11_get_default_xdisplay(), window.get_xid(), hint):
            return False
        names = {c.string_at(ptr).lower() for ptr in hint if ptr}
        return bool(names & {b'dde-file-manager', b'dde-desktop', b'dde-shell', b'dfm-desktop',
                             b'nautilus', b'org.gnome.nautilus', b'thunar', b'xfdesktop',
                             b'pcmanfm', b'pcmanfm-qt', b'nemo', b'nemo-desktop',
                             b'caja', b'dolphin', b'desktop-icons-ng', b'com.deepin.filemanager'})
    finally:
        for ptr in hint:
            if ptr:
                x11.XFree(ptr)
        display.error_trap_pop_ignored()


class DropTarget:
    """Pin an Xdnd window on release. Offer verified files with COPY only."""
    def __init__(self, x, y, physical=False):
        self.widget = Gtk.Invisible()
        window = self.widget.get_window()
        scale = window.get_scale_factor() if physical else 1
        self.pos = (int(x / scale), int(y / scale))
        self.atom = Gdk.Atom.intern('text/uri-list', False)
        self.context = Gdk.drag_begin(window, [self.atom])
        self.dest, self.protocol = self.find(self.context)
        self.sent = self.finished = False
        self.provided = False

    def find(self, context=None):
        # GDK caches the last destination in a context and can return None
        # before drag_motion. Recheck with a fresh context, not the cached one.
        if context is None:
            context = Gdk.drag_begin(self.widget.get_window(), [self.atom])
        return Gdk.drag_find_window_for_screen(context, self.widget.get_window(),
                                               self.widget.get_screen(), *self.pos)

    def close(self):
        if self.widget:
            self.widget.destroy()
            self.widget = None
        return False

    def deliver(self, paths, permitted, reply):
        def finish(ok):
            if not self.finished:
                self.finished = True
                reply(ok)
                GLib.timeout_add(1500 if ok else 1, self.close)
            return False

        if (not permitted() or not self.dest or self.protocol != Gdk.DragProtocol.XDND
                or not file_manager(self.dest) or self.find()[0] != self.dest):
            return finish(False)
        uris = [Gio.File.new_for_path(p).get_uri() for p in paths]
        selection = Gdk.Atom.intern('XdndSelection', False)

        def provide(_, data, info, timestamp):
            if permitted() and data.get_target() == self.atom:
                # Some managers inspect the URI list before accepting COPY.
                self.provided = data.set_uris(uris)
                if self.sent:
                    finish(self.provided)

        self.widget.connect('selection-get', provide)
        Gtk.selection_add_target(self.widget, selection, self.atom, 0)
        if not Gtk.selection_owner_set(self.widget, selection, Gdk.CURRENT_TIME):
            return finish(False)
        action = Gdk.DragAction.COPY
        Gdk.drag_motion(self.context, self.dest, self.protocol, *self.pos, action, action, Gdk.CURRENT_TIME)
        deadline = time.monotonic() + 1.25

        def advance():
            if self.finished:
                return False
            if not permitted() or time.monotonic() >= deadline:
                Gdk.drag_abort(self.context, Gdk.CURRENT_TIME)
                return finish(False)
            if not self.sent and self.context.get_selected_action() == action:
                if self.find()[0] != self.dest:
                    return finish(False)
                self.sent = True
                Gdk.drag_drop(self.context, Gdk.CURRENT_TIME)
                if self.provided:
                    return finish(True)
            return True

        GLib.timeout_add(24, advance)


def host_clip(app, clip, token, op, paths, permitted, reply):
    if not hasattr(app, 'file_watches'):
        app.file_watches = {}
    if op == 'file_watch' and permitted():
        if len(app.file_watches) >= 16:
            return False
        if paths is not None:
            app.file_watches[token] = DropTarget(*paths, physical=True)
            return True
        state = [active_window(), None, True]
        state[1] = watch(clip, lambda: state.__setitem__(2, False))
        app.file_watches[token] = state
        return True
    state = app.file_watches.pop(token, None)
    if not state:
        return False
    if isinstance(state, DropTarget):
        if op == 'file_paste':
            state.deliver(paths, permitted, reply)
            return None
        state.close()
        return False
    clip.disconnect(state[1])
    return (op == 'file_paste' and permitted() and state[2] and state[0] is not None
            and active_window() == state[0] and set_paths(paths))


class FileCard:
    def __init__(self, viewer, frame):
        self.v = viewer
        self.supported = self.running = self.positioned = False
        self.destination = None
        self.timer = self.copy_handler = self.copy_token = None
        self.copy_scope = self.virtual_owner = None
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
        self.button.connect('clicked', lambda *_: self.save() if self.copy_scope and not self.running else self.cancel())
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
        return (self.supported and v.local_files and v.remote_files and v.clipboard_shortcuts() and v.enabled and not v.closed
                and not v.app.locked and not v.input_stalled and time.monotonic() - v.last < 1)

    def dropped(self, widget, context, x, y, data, info, timestamp):
        if not self.v.layout:
            return
        left, top, width, height = self.v.layout
        if left <= x < left + width and top <= y < top + height:
            x, y = int(x-left), int(y-top)
            screen = self.v.view
            if not screen:
                width //= 2
                screen = 1 + int(x >= width)
                x -= (screen-1)*width
            point = (screen, min(65535, x*65535//max(1, width-1)), y*65535//max(1, height-1))
            self.send(paths_for(data.get_uris()), True, point)

    def send(self, paths, drop=False, point=None):
        if self.running:
            return False
        if not self.supported:
            self.show(dict(title='远控文件通道不可用', detail='请更新两端后重新直连',
                           percent=0, running=False, failed=True))
            return False
        if not self.valid() or not 1 <= len(paths) <= 16:
            self.show(dict(title='无法发送文件', detail='请检查控制权和剪贴板共享，一次最多 16 个文件',
                           percent=0, running=False, failed=True))
            return False
        # Never turn our own read-only provider into an upload source.
        if any(any(part.startswith('.mini-remote-files-') for part in Path(p).parts) for p in paths):
            self.v.clipboard_notice('请先在本机文件夹粘贴，再发送已保存的文件')
            return False
        self.clear_copy()
        v = self.v
        scope = dict(id=v.target, epoch=v.epoch, lease=v.control['version'], token=time.monotonic_ns())
        v.send('file_send', scope=scope, drop=drop, paths=paths, position=point)
        return True

    def drag_out(self, event):
        v = self.v
        if (not self.positioned or not self.valid() or self.running or v.text_pending
                or v.mouse_gate.buttons != {1} or not v.mouse_gate.drag_origin
                or event.button != 1):
            return False
        bounds = v.window.get_window().get_frame_extents()
        x, y = int(event.x_root), int(event.y_root)
        if bounds.x <= x < bounds.x + bounds.width and bounds.y <= y < bounds.y + bounds.height:
            return False
        ox, oy = v.mouse_gate.drag_origin
        if abs(event.x-ox) < 5 and abs(event.y-oy) < 5:
            return False
        v.reset_input()
        self.clear_copy()
        self.clear_target()
        self.destination = DropTarget(x, y)
        v.send('file_drag', scope=dict(id=v.target, epoch=v.epoch, lease=v.control['version'],
                                      token=time.monotonic_ns()))
        return True

    def clear_target(self):
        if self.destination:
            self.destination.close()
            self.destination = None

    def cancel(self):
        if self.running:
            self.v.send('file_cancel')
        else:
            if self.timer:
                GLib.source_remove(self.timer)
            self.hide()
        self.clear_copy()

    def save(self):
        self.v.control_menu.popdown()
        if self.copy_scope and self.valid() and not self.running:
            self.v.send('file_save', scope=self.copy_scope)
            self.v.retrieve_files.set_sensitive(False)

    def clear_copy(self):
        global _owner
        if self.copy_handler:
            Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).disconnect(self.copy_handler)
        if self.copy_scope and not self.running and not self.v.closed:
            self.v.send('file_release', scope=self.copy_scope)
        self.copy_handler = self.copy_token = None
        self.copy_scope = None
        if self.virtual_owner is not None and _owner is self.virtual_owner:
            _owner.destroy()
            _owner = None
        self.virtual_owner = None
        self.v.retrieve_files.set_sensitive(False)
        if not self.running and self.button.get_label() == '立即取回':
            self.hide()

    def arm(self, panel):
        self.clear_copy()
        self.copy_scope = panel['scope']
        self.copy_token = self.copy_scope['token']
        if panel.get('virtual_paths'):
            if set_paths(panel['virtual_paths']):
                self.virtual_owner = _owner
            else:
                panel['detail'] = '请点输入菜单「取回远端文件」'
        clip = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        self.copy_handler = watch(clip, self.clear_copy)
        self.v.retrieve_files.set_sensitive(True)

    def close(self):
        self.clear_target()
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
            if panel.get('paths') and panel['mode'] == 'drag_out':
                dest, self.destination = self.destination, None
                panel['detail'] = '文件已保存到本机接收目录'
                if dest:
                    def delivered(ok):
                        if ok and not self.v.closed and not self.running:
                            self.detail.set_text('已向本机文件管理器发送拖放请求')
                    dest.deliver(panel['paths'], self.valid, delivered)
            elif panel.get('paths'):
                valid = self.valid() and self.copy_token == panel['scope']['token']
                self.clear_copy()
                if not valid or not set_paths(panel['paths']):
                    panel['detail'] = '文件已保存到本机接收目录，剪贴板未更改'
                else:
                    self.v.remote_selection.remember(self.v)
            if not panel.get('offered'):
                self.clear_copy()
            self.clear_target()
            self.timer = GLib.timeout_add(4400, self.hide)
        self.title.set_text(panel['title'])
        self.detail.set_text(panel['detail'])
        self.button.set_label('立即取回' if panel.get('offered') else '取消' if self.running else '关闭')
        self.percent.set_text(f"{panel['percent']}%" if self.running or panel['percent'] else '')
        self.bar.set_fraction(panel['percent'] / 100)
        self.box.show()
