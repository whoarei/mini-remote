"""Shared layout and segmented controls for the GTK viewer's picture popover."""
import re
import time

from gi.repository import Gdk, GLib, GObject, Gtk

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
#picture-menu entry {
    background: #101824; color: #edf3fe; border: 1px solid #41516b;
    border-radius: 7px; min-height: 28px; padding: 1px 7px;
}
#picture-menu .apply { background: @picture_accent; color: #101824; font-weight: bold; }
#picture-menu .apply:disabled { background: #354359; color: #adbbcf; }
#picture-menu .summary { font-size: 12px; font-weight: bold; }
#picture-menu .detail { color: #adbbcf; font-size: 12px; }
#picture-menu .driver-title { font-size: 15px; font-weight: bold; }
#picture-menu .driver-package { background: #233246; padding: 8px; border-radius: 8px; }
#picture-menu .driver-link { background: transparent; color: @picture_accent; }
#picture-menu .driver-link:hover { background: #253143; }
#picture-menu separator { background: #354359; }
#viewer-tools #danger, #picture-menu #danger { color: #ff8f90; }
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


def column(rows, summary, detail, hint=None, action=None):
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
    if action is not None:
        footer = Gtk.Box(spacing=6)
        footer.pack_start(notes, True, True, 0)
        footer.pack_end(action, False, False, 0)
        notes = footer
    grid.attach(notes, 0, len(rows)+1, 2, 1)
    return grid


class VirtualOutput:
    presets = {'1280×720': (1280, 720), '1080p': (1920, 1080), '4K': (3840, 2160)}

    def __init__(self, viewer):
        self.viewer = viewer
        self.current = None
        self.kind = None
        self.slot = 0
        self.paced = False
        self.keep = False
        self.dialog = self.timer = None
        self.deadline = None
        self.syncing = False
        self.ratio = None
        self.reset = Gtk.Button(label='恢复默认')
        self.reset.connect('clicked', lambda *_: self.fill(1920, 1080, 60))
        self.sizes = Choices('虚拟分辨率预设', {k: k for k in self.presets})
        self.sizes.connect('changed', self.preset)
        self.hz = Choices('刷新率', {30:'30 Hz', 60:'60 Hz'})
        self.hz.connect('changed', self.changed)
        self.lock = Gtk.ToggleButton()
        self.lock.connect('toggled', self.toggle)
        fields = Gtk.Box(spacing=5)
        self.w, self.h = (Gtk.Entry(width_chars=6, max_length=4, input_purpose=Gtk.InputPurpose.DIGITS)
                          for _ in range(2))
        for entry, label in ((self.w, '宽度'), (self.h, '高度')):
            entry.get_accessible().set_name(label)
            entry.connect('changed', self.changed)
            entry.connect('activate', self.apply)
        fields.pack_start(self.w, True, True, 0)
        fields.add(self.lock)
        fields.pack_start(self.h, True, True, 0)
        self.toggle(self.lock)
        self.now, self.hint = Gtk.Label(xalign=0), Gtk.Label(xalign=0)
        self.submit = Gtk.Button(label='应用', width_request=65, valign=Gtk.Align.CENTER)
        self.submit.get_style_context().add_class('apply')
        self.submit.connect('clicked', self.apply)
        self.panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, width_request=352)
        self.selector = Gtk.Box(spacing=6)
        self.selector.add(Gtk.Label(label='管理', xalign=0, width_chars=5))
        self.slots = Choices('管理虚拟屏', {n:f'虚拟 {n}' for n in range(1,4)})
        self.slots.connect('changed', self.select_slot)
        self.selector.pack_start(self.slots, True, True, 0)
        self.more = Gtk.Button(label='＋ 新建')
        self.more.connect('clicked', lambda *_: self.manage('create'))
        self.selector.add(self.more)
        self.panel.add(self.selector)
        self.editor = column([('预设', self.sizes), ('自定义', fields), ('刷新率', self.hz)],
                             self.now, self.hint, action=self.submit)
        self.rate_title = self.editor.get_child_at(0, 2)
        self.panel.add(self.editor)
        self.description = Gtk.Label(xalign=0, margin_top=6, margin_bottom=6)
        self.panel.add(self.description)
        self.create = Gtk.Button(label='创建虚拟屏')
        self.create.get_style_context().add_class('apply')
        self.create.connect('clicked', lambda *_: self.manage('create'))
        self.panel.add(self.create)
        self.actions = Gtk.Box(spacing=6)
        self.actions.add(Gtk.Label(label='断开后', xalign=0, width_chars=5))
        self.policy = Choices('最后一个远控连接结束后', {False:'自动销毁', True:'保留'})
        self.policy.connect('changed', self.change_policy)
        self.actions.pack_start(self.policy, True, True, 0)
        self.remove = Gtk.Button(label='立即销毁', name='danger')
        self.remove.connect('clicked', self.confirm_destroy)
        self.actions.add(self.remove)
        self.panel.add(self.actions)
        self.note = Gtk.Label(xalign=0)
        self.note.get_style_context().add_class('detail')
        self.panel.add(self.note)
        self.driver = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7)
        self.panel.add(self.driver)
        header = Gtk.Box(spacing=9)
        header.add(Gtk.Image.new_from_icon_name('video-display-symbolic', Gtk.IconSize.DIALOG))
        title = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
        heading = Gtk.Label(label='未检测到虚拟显示驱动', xalign=0)
        heading.get_style_context().add_class('driver-title')
        title.add(heading)
        self.driver_caption = Gtk.Label(xalign=0)
        self.driver_caption.get_style_context().add_class('detail')
        title.add(self.driver_caption)
        header.add(title)
        self.driver.add(header)
        package = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        package.get_style_context().add_class('driver-package')
        package.add(Gtk.Label(label='virtual-display-rs  ·  GitHub 最新发布版  ·  Windows x64', xalign=0))
        actions = Gtk.Box(spacing=6)
        self.driver_open = Gtk.Button(label='在远端打开下载页 ↗')
        self.driver_open.get_style_context().add_class('apply')
        self.driver_open.connect('clicked', lambda *_: self.driver_request('open_driver'))
        actions.pack_start(self.driver_open, True, True, 0)
        self.driver_copy = Gtk.Button(label='复制链接')
        self.driver_copy.connect('clicked', self.copy_link)
        actions.add(self.driver_copy)
        package.add(actions)
        self.driver.add(package)
        tools = Gtk.Box(spacing=6)
        self.driver_help = Gtk.Button(label='安装说明')
        self.driver_help.connect('clicked', self.toggle_guide)
        self.driver_check = Gtk.Button(label='重新检测')
        self.driver_check.connect('clicked', lambda *_: self.driver_request('recheck_driver'))
        for button in (self.driver_help,self.driver_check):
            button.get_style_context().add_class('driver-link')
        tools.add(self.driver_help)
        tools.pack_end(self.driver_check,False,False,0)
        self.driver.add(tools)
        self.guide = False

    def driver_request(self, action):
        if self.driver.get_visible():
            self.driver_caption.set_text('正在请求远端打开…' if action=='open_driver' else '正在检测…')
            self.manage(action)

    def driver_result(self, result):
        if self.driver.get_visible():
            self.driver_caption.set_text({
                'requested':'已发送打开请求。安装后点「重新检测」。',
                'unavailable':'无法打开远端浏览器，请复制链接。',
                'missing':'仍未检测到，请确认被控电脑已启用驱动。',
                'ready':'已检测到驱动，正在刷新…',
            }.get(result, '请重新检测。'))

    def copy_link(self, *_):
        if self.viewer.driver_page:
            cb = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
            cb.set_text(self.viewer.driver_page, -1)
            cb.store()
            self.driver_caption.set_text('已将下载链接复制到本机剪贴板。')

    def toggle_guide(self, *_):
        self.guide = not self.guide
        self.driver_help.set_label('返回' if self.guide else '安装说明')
        self.driver_caption.set_text(
            '1. 在被控电脑下载 Windows x64 安装包。\n'
            '2. 请管理员核对来源和证书后安装。\n'
            '3. 返回这里，点击「重新检测」。' if self.guide else
            '请在被控电脑上安装。最多可创建 3 块虚拟屏。')

    def select_slot(self, widget):
        if not self.syncing and widget.active_id and widget.active_id != self.slot:
            self.manage('select', widget.active_id)
            self.syncing = True
            widget.set_active_id(self.slot)
            self.syncing = False

    def manage(self, action, slot=None):
        v = self.viewer
        if self.kind and not v.closed and v.enabled and v.owns_input():
            target = 0 if action == 'create' else slot or self.slot
            v.send('virtual_manage', epoch=v.epoch, version=v.control['version'], slot=target, action=action)

    def change_policy(self, widget):
        if not self.syncing and self.kind in ('headless', 'extension'):
            self.manage('keep' if widget.active_id else 'auto_destroy')
            # Only a reply from the host commits the selection.
            self.syncing = True
            widget.set_active_id(self.keep)
            self.syncing = False

    def confirm_destroy(self, *_):
        v = self.viewer
        if self.dialog or self.kind not in ('headless', 'extension') or not v.enabled or not v.owns_input():
            return
        v.picture_menu.popdown()
        v.release()
        epoch, version, kind, slot = v.epoch, v.control['version'], self.kind, self.slot
        last = kind == 'headless'
        dlg = self.dialog = Gtk.MessageDialog(transient_for=v.window, modal=True,
            destroy_with_parent=True, text=f'确定销毁虚拟屏 {slot}？')
        v.keyboard.watch_dialog(dlg)
        dlg.format_secondary_text('这是唯一的屏幕，销毁后本次远控将结束。\n多人连接时无法销毁。' if last else
                                  '所有连接都会更新屏幕列表，窗口可能重新排列。')
        dlg.add_button('取消', Gtk.ResponseType.CANCEL)
        dlg.add_button('销毁并断开' if last else '确认销毁', Gtk.ResponseType.OK)
        dlg.set_default_response(Gtk.ResponseType.CANCEL)

        def decide(_, response):
            self.clear_dialog()
            if (response == Gtk.ResponseType.OK and epoch == v.epoch
                    and version == v.control['version'] and kind == self.kind and slot == self.slot):
                self.manage('destroy_and_disconnect' if last else 'destroy')

        dlg.connect('response', decide)
        dlg.show_all()

    def values(self):
        return tuple(int(s) if re.fullmatch('[0-9]{1,4}', s) else 0
                     for s in (self.w.get_text(), self.h.get_text()))

    def toggle(self, button):
        w, h = self.values()
        self.ratio = w/h if button.get_active() and w and h else None
        button.set_image(Gtk.Image.new_from_icon_name(
            'changes-prevent-symbolic' if self.ratio else 'changes-allow-symbolic', Gtk.IconSize.MENU))
        button.get_accessible().set_name('解除宽高比锁定' if self.ratio else '锁定宽高比')

    def preset(self, widget):
        if not self.syncing and widget.active_id:
            self.fill(*self.presets[widget.active_id], self.hz.active_id)

    def fill(self, w, h, hz):
        self.syncing = True
        self.w.set_text(str(w))
        self.h.set_text(str(h))
        self.hz.set_active_id(30 if hz == 30 else 60)
        self.toggle(self.lock)
        self.syncing = False
        self.changed()

    def changed(self, source=None):
        if self.syncing:
            return
        self.syncing = True
        w, h = self.values()
        if self.ratio and source is self.w and 800 <= w <= 3840:
            h = 2 * round(w / self.ratio / 2)
            self.h.set_text(str(h) if h <= 9999 else '')
        elif self.ratio and source is self.h and 600 <= h <= 2160:
            w = 2 * round(h * self.ratio / 2)
            self.w.set_text(str(w) if w <= 9999 else '')
        self.sizes.set_active_id(next((k for k, size in self.presets.items() if size == (w,h)), None))
        uhd = (w,h) == (3840,2160)
        if uhd:
            self.hz.set_active_id(30)
        self.hz.buttons[60].set_sensitive(not uhd)
        good = 800 <= w <= 3840 and 600 <= h <= 2160 and not ((w | h) & 1)
        self.lock.set_sensitive(good or self.ratio is not None)
        self.hint.set_text('请输入偶数宽高，800 × 600 至 3840 × 2160' if not good else
                           '4K 使用 30 Hz' if uhd else '逻辑屏按所选上限采集画面' if self.paced else
                           '更改远端桌面的实际尺寸')
        self.submit.set_sensitive(good and self.current is not None
                                  and (w,h,self.hz.active_id) != self.current)
        self.syncing = False

    def apply(self, *_):
        v = self.viewer
        if self.submit.get_sensitive() and v.enabled and v.owns_input() and self.current:
            w, h = self.values()
            v.send('virtual_set', epoch=v.epoch, version=v.control['version'],
                   mode=dict(w=w, h=h, hz=self.hz.active_id), **({'slot':self.slot} if self.slot else {}))

    def clear_dialog(self):
        self.deadline = None
        if self.timer:
            GLib.source_remove(self.timer)
            self.timer = None
        if self.dialog:
            self.dialog.destroy()
            self.dialog = None

    def update(self, state):
        previous = self.deadline
        self.clear_dialog()
        old_mode = self.current
        self.current = None
        lifecycle = (state or {}).get('lifecycle') or {}
        self.kind = lifecycle.get('kind')
        self.keep = lifecycle.get('keep', False)
        old_slot, self.slot = self.slot, lifecycle.get('slot', 0)
        self.paced = lifecycle.get('paced', False)
        self.rate_title.set_text('采集上限' if self.paced else '刷新率')
        self.syncing = True
        self.selector.set_visible(bool(self.slot))
        mask = lifecycle.get('present', 0)
        for n, button in self.slots.buttons.items():
            button.set_sensitive(bool(mask & (1 << (n-1))))
        self.slots.set_active_id(self.slot or None)
        self.more.set_sensitive(lifecycle.get('can_create', False))
        self.more.set_label('已满' if mask == 7 else '＋ 新建')
        self.policy.set_active_id(self.keep)
        self.syncing = False
        self.editor.set_visible(bool(state and state.get('mode')))
        intro = self.kind and not state.get('mode')
        self.description.set_visible(bool(intro))
        self.description.set_text('最多创建 3 块虚拟屏，可分别设置和销毁。' if self.kind == 'available' else
                                  '无屏输出正在为扩展屏提供画面。')
        self.create.set_visible(self.kind == 'available')
        self.create.set_sensitive(lifecycle.get('can_create', False))
        self.remove.set_sensitive(bool(state and state.get('mode')))
        self.actions.set_visible(self.kind in ('headless', 'extension'))
        self.note.set_visible(bool(intro))
        self.note.set_text('操作未完成，请检查显示器和其他连接' if state and state['failed'] else
                           '默认在最后一个远控连接结束后自动销毁。' if self.kind == 'available' else
                           '先销毁其他扩展屏，再调整或销毁这块屏。')
        missing = self.kind == 'available' and not self.create.get_sensitive()
        self.driver.set_visible(missing)
        if missing:
            self.description.hide()
            self.create.hide()
            self.note.hide()
            self.guide = True
            self.toggle_guide()
            self.driver_copy.set_sensitive(bool(getattr(self.viewer, 'driver_page', '')))
        if not state or not state.get('mode'):
            return
        m = state['mode']
        self.current = (m['w'], m['h'], m['hz'])
        label = '%d × %d · %d Hz' % self.current
        self.now.set_text((f"屏幕 {lifecycle['display']}　" if self.slot else '当前　') + label)
        if old_slot != self.slot or old_mode != self.current or state['trial']:
            self.fill(*self.current)
        else:
            self.changed()
        if state['failed']:
            self.hint.set_text('操作未完成，请检查显示器和其他连接')
        if not state['trial']:
            return
        v = self.viewer
        v.picture_menu.popdown()
        v.release()
        epoch, version = v.epoch, v.control['version']
        dlg = self.dialog = Gtk.MessageDialog(transient_for=v.window, modal=True,
            destroy_with_parent=True, text='保留新的显示设置？')
        v.keyboard.watch_dialog(dlg)
        dlg.add_button('恢复原设置', Gtk.ResponseType.CANCEL)
        dlg.add_button('保留更改', Gtk.ResponseType.OK)
        # A new video epoch can reannounce an existing trial.
        until = self.deadline = previous or time.monotonic() + 15

        def decide(_, response):
            self.clear_dialog()
            if (not v.closed and v.enabled and v.owns_input() and
                    epoch == v.epoch and version == v.control['version']):
                v.send('virtual_decide', epoch=epoch, version=version,
                       keep=response == Gtk.ResponseType.OK and time.monotonic() < until)

        def tick():
            left = until - time.monotonic()
            if left <= 0 or v.closed:
                self.timer = None
                decide(None, Gtk.ResponseType.CANCEL)
                return False
            dlg.format_secondary_text(f'{label}\n{int(left)+1} 秒后自动恢复原设置')
            return True

        dlg.connect('response', decide)
        if tick():
            self.timer = GLib.timeout_add(250, tick)
            dlg.show_all()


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
        self.virtual = VirtualOutput(viewer)
        self.connect('destroy', lambda *_: self.virtual.clear_dialog())
        self.tabs = Choices('画面设置', {'video': '远端传输', 'virtual':'虚拟显示器', 'display': '本地显示'})
        self.tabs.set_active_id('video')
        header.pack_start(self.tabs, True, True, 0)
        columns = Gtk.Box(spacing=16)
        content.add(columns)
        self.divider = Gtk.Separator(orientation=Gtk.Orientation.VERTICAL)
        self.sections = []
        for i, (name, reset, body) in enumerate((('远端传输', viewer.reset_video, video),
                                                ('本地显示', viewer.display.reset, display),
                                                ('虚拟显示器', self.virtual.reset, self.virtual.panel))):
            title = Gtk.Label(label=name, xalign=0, margin_start=24*i)
            title.get_style_context().add_class('heading')
            reset.get_style_context().add_class('reset')
            reset.set_image(Gtk.Image.new_from_icon_name('edit-undo-symbolic', Gtk.IconSize.MENU))
            reset.set_always_show_image(True)
            header.pack_start(title, True, True, 0)
            header.pack_start(reset, False, False, 0)
            if i == 1:
                columns.add(self.divider)
            columns.pack_start(body, True, True, 0)
            if i == 2:
                header.reorder_child(reset, 2)
                columns.reorder_child(body, 1)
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

    def virtual_state(self, state):
        self.virtual.update(state)
        self.arrange()

    def arrange(self, *_):
        available = self.virtual.current is not None or self.virtual.kind is not None
        if ((not available and self.tabs.active_id == 'virtual') or
                (self.wide and self.tabs.active_id == 'display')):
            self.tabs.set_active_id('video')
        self.tabs.buttons['virtual'].set_visible(available)
        self.tabs.buttons['display'].set_visible(not self.wide)
        self.tabs.set_visible(not self.wide or available)
        self.divider.set_visible(self.wide)
        page = {'video':0, 'display':1, 'virtual':2}[self.tabs.active_id]
        for i, (title, reset, body) in enumerate(self.sections):
            title.set_visible(self.wide and (i == 1 or (i == 0 and not available)))
            reset.set_visible((i == page and (i != 2 or self.virtual.current is not None))
                              or (self.wide and i == 1))
            body.set_visible(i == page or (self.wide and i == 1))
