"""Local, non-activating edge tab for the current desktop sharing sessions."""
import time
from pathlib import Path
import user_store
from gi.repository import Gtk, Gdk, GLib

CSS = b"""
#session { background: #182a44; border: none; transition: background-color 150ms ease; }
#session.right { border-radius: 12px 0 0 12px; }
#session.left { border-radius: 0 12px 12px 0; }
#session.compact { background: rgba(24,42,68,0.55); }
#session label { color: white; font-size: 14px; font-weight: bold; }
#session.compact label { text-shadow: 0 1px 2px #182a44; }
#session #dot { color: #ff6966; }
#session #address, #session #elapsed { font-family: monospace; font-size: 13px; }
#session #elapsed { color: #c0d4f0; }
#session scrollbar, #session scrollbar trough { background: transparent; }
#session scrollbar slider { background: #788ca7; border: none; min-width: 5px; }
#session button { background: #c42f43; border: none; border-radius: 5px; padding: 4px 10px;
                  color: white; box-shadow: none; text-shadow: none; min-height: 22px; }
#session button label { font-size: 13px; }
#session #all { background: transparent; border: 1px solid #aebdd1; }
#session button:hover, #session #all:hover { background: #a92338; }
#session button:disabled { background: #55647a; }
"""


def duration(start):
    minutes, seconds = divmod(int(time.monotonic() - start), 60)
    return f'{minutes//60:02d}:{minutes%60:02d}:{seconds:02d}'


class SessionBar(Gtk.Window):
    def __init__(self, app):
        super().__init__(application=app, title='mini-remote · 远程控制', name='session')
        self.app = app
        self.owner, self.version, self.mode = '0', 0, 0
        self.set_decorated(False)
        self.set_resizable(False)
        self.set_accept_focus(False)
        self.set_keep_above(True)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.stick()
        self.connect('delete-event', lambda *_: True)
        screen = self.get_screen()
        visual = screen.get_rgba_visual()
        if visual:
            self.set_visual(visual)
        self.alpha = bool(visual and screen.is_composited())
        self.path = Path(GLib.get_user_config_dir()) / 'mini-remote' / 'session-bar'
        self.right, self.offset = True, .40
        try:
            side, offset = user_store.read(self.path).split()
            self.right = side != 'left'
            self.offset = max(0, min(1, float(offset)))
        except (ValueError, OSError):
            pass
        self.timer = self.drag = None
        self.rows = {}
        self.stack = Gtk.Stack(homogeneous=False)
        self.add(self.stack)
        tab = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, margin_top=6, margin_bottom=6)
        tab.set_size_request(30, -1)
        self.count = Gtk.Label()
        self.arrow = Gtk.Label()
        self.role=Gtk.Label(label='被\n控')
        for item in (Gtk.Label(name='dot', label='●'), self.role, self.count, self.arrow):
            tab.add(item)
        self.tab = self.handle(tab)
        self.stack.add_named(self.tab, 'tab')

        panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7, border_width=10)
        header = Gtk.Box(spacing=8)
        header.add(Gtk.Label(name='dot', label='●'))
        self.status = Gtk.Label(xalign=0)
        header.pack_start(self.status, True, True, 0)
        self.close_arrow = Gtk.Label()
        header.add(self.close_arrow)
        panel.add(self.handle(header))
        self.list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.scroll = Gtk.ScrolledWindow()
        self.scroll.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.scroll.set_overlay_scrolling(False)
        self.scroll.add(self.list)
        self.reveal = False
        self.list.connect('size-allocate', self.reveal_latest)
        panel.add(self.scroll)
        self.actions = Gtk.Box(spacing=8)
        reclaim = Gtk.Button(name='all', label='收回控制')
        self.pause = Gtk.Button(name='all', label='暂停控制')
        reclaim.connect('clicked', lambda *_: app.input_action('RECLAIM'))
        self.pause.connect('clicked', lambda *_: app.input_action('RESUME' if self.mode == 7 else 'PAUSE'))
        self.actions.pack_start(reclaim, True, True, 0)
        self.actions.pack_start(self.pause, True, True, 0)
        panel.add(self.actions)
        self.footer = Gtk.Box()
        self.end_all = Gtk.Button(name='all', label='断开全部')
        self.end_all.connect('clicked', app.disconnect)
        self.footer.pack_end(self.end_all, False, False, 0)
        panel.add(self.footer)
        self.stack.add_named(panel, 'panel')
        self.stack.show_all()
        self.connect('size-allocate', self.place)
        screen.connect('monitors-changed', self.place)

    def handle(self, child):
        box = Gtk.EventBox(visible_window=False)
        box.add(child)
        box.add_events(Gdk.EventMask.BUTTON1_MOTION_MASK | Gdk.EventMask.BUTTON_RELEASE_MASK)
        box.connect('button-press-event', self.press)
        box.connect('motion-notify-event', self.motion)
        box.connect('button-release-event', self.release)
        return box

    def area(self):
        display = self.get_display()
        return (display.get_primary_monitor() or display.get_monitor(0)).get_workarea()

    def place(self, *_):
        if self.drag or not self.is_visible():
            return
        area = self.area()
        w, h = self.get_size()
        x = area.x + (max(0, area.width - w) if self.right else 0)
        y = min(round(area.height * self.offset), max(0, area.height - h))
        self.move(x, area.y + y)

    def press(self, _, event):
        if event.button == 1:
            self.drag = (event.x_root, event.y_root, self.get_position(), False)
            return True

    def motion(self, _, event):
        if not self.drag:
            return
        x, y, pos, moved = self.drag
        dx, dy = int(event.x_root - x), int(event.y_root - y)
        if moved or abs(dx) + abs(dy) > 4:
            self.drag = (x, y, pos, True)
            self.move(pos[0] + dx, pos[1] + dy)

    def release(self, _, event):
        if not self.drag or event.button != 1:
            return
        _, _, _, moved = self.drag
        self.drag = None
        if moved:
            area = self.area()
            self.right = event.x_root >= area.x + area.width / 2
            self.offset = max(0, min(1, (self.get_position()[1] - area.y) / area.height))
            try:
                self.path.parent.mkdir(parents=True, exist_ok=True)
                self.path.write_text(f'{"right" if self.right else "left"} {self.offset}')
                user_store.mirror(self.path)
            except OSError:
                pass
        self.expand(self.expanded if moved else not self.expanded, 1)

    def expand(self, expanded, delay=0):
        self.expanded = expanded
        self.deadline = time.monotonic() + delay
        self.inside = expanded
        style = self.get_style_context()
        style.remove_class('left' if self.right else 'right')
        style.add_class('right' if self.right else 'left')
        if not expanded and self.alpha:
            style.add_class('compact')
        else:
            style.remove_class('compact')
        self.arrow.set_text('‹' if self.right else '›')
        self.close_arrow.set_text('›' if self.right else '‹')
        # Hover can expand the panel just before a click on the tab. Keep
        # the entire old tab strip clear of both kinds of disconnect button.
        if expanded:
            buttons_at_edge = self.right == (self.get_direction() == Gtk.TextDirection.LTR)
            inset = self.tab.get_preferred_width().natural_width if buttons_at_edge else 0
            self.scroll.set_margin_end(inset)
            self.footer.set_margin_end(inset)
        self.stack.set_visible_child_name('panel' if expanded else 'tab')
        size = self.stack.get_preferred_size().natural_size
        self.resize(size.width, size.height)
        self.place()

    def poll(self):
        if self.drag:
            return True
        pointer = self.get_display().get_default_seat().get_pointer()
        _, x, y = pointer.get_position()
        left, top = self.get_position()
        w, h = self.get_size()
        inside = left <= x < left+w and top <= y < top+h
        now = time.monotonic()
        if self.inside != inside:
            self.inside = inside
            if inside != self.expanded:
                self.deadline = max(self.deadline, now + (.3 if inside else 1))
        if inside != self.expanded and now >= self.deadline:
            self.expand(inside)
        return True

    def input_status(self, version, owner, mode):
        if version >= self.version:
            self.version, self.owner, self.mode = version, owner, mode
            self.pause.set_label('恢复控制' if mode == 7 else '暂停控制')

    def update(self, members):
        added = members.keys() - self.rows.keys()
        for sid in self.rows.keys() - members.keys():
            self.rows.pop(sid)[0].destroy()
        for sid, (ip, _, start) in members.items():
            if sid in added:
                row = Gtk.Box(spacing=12)
                row.add(Gtk.Label(name='address', label=ip, width_chars=15, xalign=0))
                elapsed = Gtk.Label(name='elapsed', width_chars=8)
                row.add(elapsed)
                button = Gtk.Button(label='断开连接')
                button.connect('clicked', self.app.disconnect_peer, sid)
                row.pack_end(button, False, False, 0)
                self.list.add(row)
                row.show_all()
                self.rows[sid] = row, elapsed, button
            self.rows[sid][1].set_text('操作中' if sid == self.owner else duration(start) if start else '连接中')
        count = len(members)
        self.count.set_text(str(count))
        self.count.set_visible(count > 1)
        state = '远程控制中' if any(t for _, _, t in members.values()) else '正在连接'
        viewing=any(method=='watch' for _,method,_ in members.values())
        self.role.set_text('观\n看' if viewing else '被\n控')
        if viewing:
            state='仅观看'
        elif self.mode in (6,7):
            state = '本机操作' if self.mode == 6 else '已暂停'
        self.actions.set_visible(not viewing and hasattr(self.app, 'input_action'))
        self.status.set_text(f'{state} · {count} 台设备' if count > 1 else state)
        self.footer.set_visible(count > 1)
        row_height = next(iter(self.rows.values()))[0].get_preferred_height().natural_height
        self.scroll.set_min_content_height((row_height + 6) * min(count, 5) - 6)
        if added:
            self.reveal = count > 5
            self.expand(True, 3)
        if not self.timer:
            self.set_sensitive(True)
            self.show()
            self.place()
            self.timer = GLib.timeout_add(75, self.poll)

    def reveal_latest(self, *_):
        if self.reveal:
            self.reveal = False
            adj = self.scroll.get_vadjustment()
            adj.set_value(adj.get_upper() - adj.get_page_size())

    def update_elapsed(self, members):
        for sid, (_, _, start) in members.items():
            if start:
                self.rows[sid][1].set_text('操作中' if sid == self.owner else duration(start))

    def clear(self):
        self.owner, self.version, self.mode = '0', 0, 0
        self.hide()
        if self.timer:
            GLib.source_remove(self.timer)
        self.timer = self.drag = None
        for row, _, _ in self.rows.values():
            row.destroy()
        self.rows.clear()
        self.status.set_text('')
