"""Desktop-only cross-subnet setup. All network checks run off the GTK thread."""
import ipaddress
import re
import subprocess
import threading
import uuid

from gi.repository import Gtk, GLib, Gdk, Pango
import access_settings
import appearance

INVITATION = 'mini-remote 直连邀请 {} 请在「设备」页点「＋」，粘贴整条邀请，再点「添加设备」，我来确认。'
ERRORS = (OSError, ValueError, KeyError, subprocess.SubprocessError)


def text(value, role='detail'):
    return Gtk.Label(label=value, name=role, xalign=0, wrap=True, max_width_chars=44)


def action(label, callback, name='link'):
    button = Gtk.Button(label=label, name=name, valign=Gtk.Align.CENTER)
    button.connect('clicked', lambda _: callback())
    return button


class Editor:
    def __init__(self, app, origin, address):
        self.app, self.origin = app, origin
        self.addresses, self.results = [], {}
        self.priority, self.removing = address, None
        self.revision, self.timer = 0, None
        self.changed = self.picked_local = False
        self.copied = None
        self.outgoing = None
        self.awaiting_consent = False
        app.direct_editor = self
        title = '直连设备' if origin == 'settings' else '添加设备'
        self.dialog = app.direct_dialog = Gtk.Dialog(title=title, name='direct', modal=True,
            transient_for=app.window, destroy_with_parent=True, default_width=480)
        self.dialog.connect('response', lambda *_: self.dialog.destroy())
        self.dialog.connect('destroy', self.close)
        body = self.dialog.get_content_area()
        body.set_spacing(9)
        body.set_border_width(18)
        body.add(text('输入对方 IP。跨网段时，对方确认后双方会自动保存地址。', 'heading'))
        row = Gtk.Box(spacing=8)
        self.field = Gtk.Entry(text=address, placeholder_text='输入对方 IP 或粘贴邀请', max_length=512)
        self.field.get_accessible().set_name('对方的 IP 或邀请')
        self.field.connect('changed', self.input_changed)
        self.field.connect('activate', lambda _: self.submit())
        row.pack_start(self.field, True, True, 0)
        self.add = action('添加设备', self.submit, 'primary')
        row.add(self.add)
        body.add(row)
        self.pending = Gtk.Box(spacing=8, no_show_all=True)
        self.progress = text('')
        self.pending.pack_start(self.progress, True, True, 0)
        self.pending.add(action('取消请求', self.abort, 'error'))
        for child in self.pending.get_children():
            child.show_all()
        body.add(self.pending)
        self.error = text('', 'error')
        self.error.set_no_show_all(True)
        body.add(self.error)
        body.add(text('只添加可信设备。对方可发起会话，远控仍需授权。'))
        invite = Gtk.Box(name='invite', orientation=Gtk.Orientation.VERTICAL, spacing=5)
        row = Gtk.Box(spacing=8)
        row.add(text('本机 IP', 'heading'))
        self.local = Gtk.ComboBoxText()
        self.local.get_accessible().set_name('本机 IP')
        row.pack_start(self.local, True, True, 0)
        self.copy = action('复制邀请', self.copy_invitation)
        row.add(self.copy)
        invite.add(row)
        self.share = text('')
        invite.add(self.share)
        body.add(invite)
        heading = Gtk.Box(spacing=10, margin_top=6)
        heading.add(text('已添加', 'heading'))
        self.count, self.feedback = text(''), text('')
        heading.add(self.count)
        heading.pack_end(self.feedback, False, False, 0)
        body.add(heading)
        self.scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        self.rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.scroll.add(self.rows)
        body.pack_start(self.scroll, True, True, 0)
        self.help = Gtk.Box(spacing=8, no_show_all=True)
        self.help.add(text('请确认对方已打开新版软件，并检查网络连接。'))
        self.help.add(action('排查连接', lambda: app.open_help('missing')))
        body.add(self.help)
        self.footer = None
        if origin == 'chat':
            footer = Gtk.Box(spacing=8)
            self.footer = footer
            footer.add(action('使用配对码或密码', self.to_control))
            footer.pack_end(action('仅本次选择', self.temporary), False, False, 0)
            body.add(footer)
        try:
            self.addresses = access_settings.helper('--direct-peers')['addresses']
            interfaces = [ip for ip in app.interfaces() if not ip.startswith('169.254.')]
        except ERRORS:
            self.message('无法读取地址，请关闭后重试。')
            self.field.set_sensitive(False)
            self.add.set_sensitive(False)
            interfaces = []
        for ip in interfaces:
            self.local.append(ip, ip)
        if not interfaces:
            self.local.append('', '暂无地址')
        self.local.set_active(0)
        self.local.set_sensitive(len(interfaces) > 1)
        self.copy.set_sensitive(bool(interfaces))
        self.note()
        self.local.connect('changed', self.select_local)
        self.draw()
        self.dialog.show_all()
        self.field.grab_focus()
        self.field.select_region(0, -1)
        self.check()

    def message(self, value):
        self.error.set_text(value)
        self.error.set_visible(bool(value))

    def input_changed(self, field):
        self.message('')
        value = ' '.join(field.get_text().split())
        match = re.match(r'mini-remote 直连邀请 ([\d.]+)', value)
        if match:
            field.set_text(match[1])

    def select_local(self, *_):
        self.picked_local = True
        self.note()

    def note(self):
        if not self.local.get_active_id():
            self.share.set_text('没有可用的私网地址，请检查网络连接。')
        elif self.copied and self.copied != self.local.get_active_id():
            self.share.set_text('本机 IP 已切换，请重新复制邀请发给对方。')
        elif self.local.get_sensitive():
            self.share.set_text('有多个本机 IP，请选对方能访问的地址，再复制邀请。')
        else:
            self.share.set_text('也可以把邀请发给对方，由对方发起添加，你只需确认。')

    def copy_invitation(self):
        ip = self.local.get_active_id()
        if ip:
            Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(INVITATION.format(ip), -1)
            self.copied = ip
            self.share.set_text('已复制包含 ' + ip + ' 的邀请，请发给对方。')

    def to_control(self):
        self.dialog.destroy()
        self.app.remote_tab.set_active(True)
        self.app.secret.grab_focus()

    def temporary(self):
        try:
            ip = str(ipaddress.IPv4Address(self.field.get_text().strip()))
        except ValueError:
            self.message('请输入一台设备的 IPv4 地址')
            return
        if access_settings.needs_direct(ip):
            self.message('这台设备在其他网段，请点「添加设备」发送请求。')
            return
        self.use({'ip':ip, 'manual':True})

    def use(self, device):
        app = self.app
        self.dialog.destroy()
        if self.origin == 'control':
            if app.target_ip.get_text().strip() == device['ip'] and app.secret.get_text():
                app.secret.grab_focus()
            else:
                app.choose_peer(None, device)
        else:
            app.chat_tab.set_active(True)
            app.chat.open_peer(device)

    def waiting(self, sid):
        self.outgoing = sid
        self.pending.set_visible(bool(sid))
        for widget in (self.add, self.field, self.rows, self.footer):
            if widget is not None:
                widget.set_sensitive(not sid)

    def submit(self, address=None):
        if self.outgoing:
            return
        value = address or self.field.get_text().strip()
        if not value:
            self.message('请输入对方的私网 IPv4 地址或粘贴邀请')
            return
        self.cancel()
        self.message('')
        self.progress.set_text('正在检查地址…')
        self.awaiting_consent = False
        self.feedback.set_text('')
        self.waiting('d-' + uuid.uuid4().hex)
        if not self.app.chat.send('direct_add', {'sid': self.outgoing}, value=value):
            self.waiting(None)
            self.update(failure='暂时无法发送添加请求，请重试。')

    def abort(self):
        if self.outgoing:
            self.app.chat.send('close', {'sid': self.outgoing})
            self.waiting(None)
            self.update(failure='已取消添加请求')

    def event(self, e):
        if not self.outgoing or e['sid'] != self.outgoing:
            return
        if e['t'] == 'direct_progress':
            self.priority = e['ip']
            self.awaiting_consent = e['waiting']
            self.progress.set_text(self.priority + (' · 等待对方确认（最多 45 秒）' if e['waiting'] else ' · 正在添加…'))
        elif e['t'] == 'direct_result':
            self.waiting(None)
            if not e.get('error'):
                self.field.set_text('')
            self.update(failure=e.get('error', ''), confirmed=self.awaiting_consent)

    def update(self, remove=None, failure='', confirmed=False):
        try:
            reply = access_settings.helper('--direct-remove',remove) if remove else access_settings.helper('--direct-peers')
            self.addresses = reply['addresses']
        except ERRORS:
            self.message('无法更新直连地址，请重试。')
            return
        self.changed, self.removing = True, None
        if remove:
            self.priority = None
        self.addresses.sort(key=lambda ip: ip != self.priority)
        self.results.pop(remove or self.priority, None)
        self.message(failure)
        self.feedback.set_text('已移除' if remove else '' if failure else '对方已同意添加' if confirmed else '已添加')
        self.field.grab_focus()
        self.draw()
        self.scroll.get_vadjustment().set_value(0)
        self.check()

    def confirm(self, ip):
        self.removing = ip
        self.draw()

    def draw(self):
        self.count.set_text(f'{len(self.addresses)} / 16')
        self.scroll.set_min_content_height(min(195, max(28, len(self.addresses) * 65)))
        for child in self.rows.get_children():
            child.destroy()
        if not self.addresses:
            self.rows.add(text('还没有直连设备。添加多个 IP 时请用逗号分隔。'))
        missing = False
        for ip in self.addresses:
            row = Gtk.Box(name='direct-row', spacing=8)
            self.rows.add(row)
            if self.removing == ip:
                row.pack_start(text('移除 ' + ip + '？\n保留绑定和当前会话', 'heading'), True, True, 0)
                row.add(action('取消', lambda: self.confirm(None)))
                row.add(action('确认移除', lambda a=ip: self.update(a), 'error'))
                continue
            result = self.results.get(ip, {})
            device, source = result.get('device'), result.get('source')
            name = device and device.get('name')
            details = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2, valign=Gtk.Align.CENTER)
            details.add(Gtk.Label(label=name or ip, name='heading', xalign=0, tooltip_text=name or ip,
                                  ellipsize=Pango.EllipsizeMode.END, width_chars=13))
            row.pack_start(details, True, True, 0)
            if device:
                if name:
                    details.add(text(ip))
                row.add(text('●  待配对' if device.get('index') else '●  已发现', 'online'))
                label = '选择设备' if self.origin == 'control' else '打开会话'
                row.add(action(label, lambda d=device: self.use(d), 'use'))
            elif result.get('local'):
                details.add(text('请移除并添加对方的新 IP'))
                row.add(text('●  本机地址', 'pending'))
            elif result:
                missing = True
                details.add(text('请确认对方已打开软件' if source else '请检查本机网络和路由'))
                row.add(text('●  未响应', 'pending'))
                row.add(action('重新添加', lambda a=ip: self.submit(a), 'use'))
            else:
                row.add(text('检测中…'))
            remove = action('', lambda a=ip: self.confirm(a))
            remove.set_image(appearance.symbol('user-trash', 16))
            remove.set_always_show_image(True)
            remove.set_tooltip_text('移除 ' + ip)
            remove.get_accessible().set_name('移除 ' + ip)
            row.add(remove)
        self.rows.show_all()
        for child in self.help.get_children():
            child.show_all()
        self.help.set_visible(missing)

    def cancel(self):
        self.revision += 1
        if self.timer:
            GLib.source_remove(self.timer)
            self.timer = None

    def check(self):
        self.cancel()
        if not self.addresses:
            return
        revision = self.revision

        def finish(report):
            if self.revision != revision:
                return False
            if report is None:
                self.feedback.set_text('检测失败，稍后重试')
            else:
                results = {item['ip']: item for item in report}
                retry = any(not r.get('device') and not r.get('local') for r in report)
                if retry or self.feedback.get_text() != '对方已同意添加':
                    self.feedback.set_text('每 5 秒检查在线状态' if retry else '')
                target = results.get(self.priority) or (report[0] if len(report) == 1 else {})
                source = target.get('source')
                if not self.picked_local and source and self.local.get_active_id() != source:
                    self.local.set_active_id(source)
                    self.picked_local = False
                if self.results != results:
                    self.results = results
                    self.draw()
            self.timer = GLib.timeout_add_seconds(5, tick)
            return False

        def tick():
            self.timer = None
            self.check()
            return False

        def probe():
            try:
                report = access_settings.helper('--direct-status')
            except ERRORS:
                report = None
            GLib.idle_add(finish, report)

        threading.Thread(target=probe, daemon=True).start()

    def close(self, *_):
        self.cancel()
        if self.outgoing and self.app.chat.child:
            self.app.chat.send('close', {'sid': self.outgoing})
        self.app.direct_editor = None
        self.app.direct_dialog = None
        if self.changed and not self.app.exiting and not self.app.locked:
            self.app.refresh_visible()
