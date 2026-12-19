"""GTK controller pages, device discovery and outbound viewer lifetimes."""
import ipaddress
import subprocess
import threading

from gi.repository import Gdk, GLib, Gtk, Pango
import access_settings
import appearance
import remote_view


class ViewerControls:
    def make_discovery(self):
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16,
                       margin_top=32, margin_start=38, margin_end=38, margin_bottom=22)
        self.pages.add_named(page, 'controller')
        title = Gtk.Box(spacing=8)
        title.pack_start(Gtk.Label(label='控制其他设备', name='title', xalign=0), True, True, 0)
        page.add(title)
        form = appearance.card('form', 9)
        entry = Gtk.Box(spacing=10)
        self.pair_index = ''
        self.remote_identity = False
        self.expected_peer = ""
        self.selected_ip = None
        self.selected_identity = None
        self.selected_binding = None
        self.peer_snapshot = None
        self.peer_history = access_settings.DeviceHistory()
        self.rescan_bindings = False
        pair = Gtk.Overlay()
        self.secret = Gtk.Entry(max_length=128, width_chars=14)
        pair.add(self.secret)
        self.code_prefix = Gtk.Label(name='code-prefix', no_show_all=True, halign=Gtk.Align.START, margin_start=12)
        pair.add_overlay(self.code_prefix)
        pair.set_overlay_pass_through(self.code_prefix, True)
        self.secret.connect('key-press-event', self.clear_entry)
        self.secret.connect('activate', self.connect_remote)
        self.secret.connect('changed', self.entry_changed)
        self.target_ip = Gtk.Entry(placeholder_text='设备 IPv4 地址', max_length=15,
                                   width_chars=15, no_show_all=True)
        self.target_ip.connect('key-press-event', self.clear_entry)
        self.target_ip.connect('activate', lambda _: self.secret.grab_focus())
        self.target_ip.connect('changed', self.entry_changed)
        self.start_remote = Gtk.Button(label='连接', name='action', width_request=102)
        self.start_remote.connect('clicked', self.connect_remote)
        entry.pack_start(pair, True, True, 0)
        entry.add(self.target_ip)
        entry.add(self.start_remote)
        form.add(entry)
        options = Gtk.Box(spacing=6)
        self.remote_hint = Gtk.Label(name='detail', xalign=0, wrap=True)
        self.enroll = Gtk.CheckButton(label='申请成为可信设备', no_show_all=True)
        self.enroll.connect('toggled', self.entry_changed)
        self.can_enroll = False
        self.utf8_name = False
        self.enroll_password = False
        self.known = set()
        options.add(self.enroll)
        options.pack_start(self.remote_hint, True, True, 0)
        self.troubleshoot = Gtk.Button(label='排查问题', no_show_all=True)
        self.troubleshoot.connect('clicked', lambda _: self.open_help('faq'))
        self.remote_hint.connect('notify::label', lambda *_: self.troubleshoot.hide())
        options.add(self.troubleshoot)
        self.manual = Gtk.Button(label='指定 IP', no_show_all=True)
        self.manual.connect('clicked', self.toggle_address)
        options.add(self.manual)
        self.password_mode = False
        self.auth = Gtk.Button(label='长期密码')
        self.auth.connect('clicked', lambda _: self.set_auth(not self.password_mode))
        options.add(self.auth)
        form.add(options)
        self.set_auth(False)
        page.add(form)
        heading = Gtk.Box(spacing=8)
        heading.set_margin_top(12)
        heading.add(Gtk.Label(label='局域网设备', name='heading'))
        self.count = Gtk.Label(name='count', no_show_all=True, valign=Gtk.Align.CENTER)
        heading.add(self.count)
        self.refresh = appearance.refresh_button('刷新设备')
        self.refresh.connect('clicked', self.discover)
        heading.pack_end(self.refresh, False, False, 0)
        direct = Gtk.Button(label='跨网段添加')
        direct.connect('clicked', lambda _: self.edit_direct(origin='control',
                       address=(self.secret if self.address_entry() else self.target_ip).get_text().strip()))
        heading.pack_end(direct, False, False, 0)
        page.add(heading)
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, min_content_height=90)
        self.peers = appearance.card('peers', 0)
        self.peers.set_valign(Gtk.Align.START)
        scroll.add(self.peers)
        page.pack_start(scroll, True, True, 0)

    def address_entry(self):
        return not self.password_mode and not self.target_ip.get_visible() and '.' in self.secret.get_text()

    def clear_entry(self, _, event):
        if event.keyval != Gdk.KEY_Escape:
            return False
        self.target_ip.set_text('')
        self.set_auth(False)
        return True

    def code_digits(self):
        return self.secret.get_text().replace('-', '').replace(' ', '')

    def entry_changed(self, field=None):
        if field is self.target_ip:
            self.remote_identity=False
            self.expected_peer=""
            self.selected_ip = None
            self.selected_identity = None
            self.selected_binding = None
            self.can_enroll = False
            self.enroll.set_active(False)
            self.enroll.hide()
            if self.pair_index:
                self.pair_index = ''
                self.update_secret_hint()
        show_prefix = bool(self.pair_index) and not self.password_mode and len(self.code_digits()) <= 6
        self.code_prefix.set_visible(show_prefix)
        style = self.secret.get_style_context()
        if show_prefix:
            style.add_class('prefixed')
        else:
            style.remove_class('prefixed')
        if field is not None and not self.viewer:
            self.remote_hint.set_text('')
        self.manual.set_visible(not self.password_mode and (
            self.target_ip.get_visible() or bool(self.secret.get_text().strip()) and not self.address_entry()))
        self.start_remote.set_label('下一步' if self.address_entry() else
                                    '请求控制' if self.request_by_ip() else '连接')

    def request_by_ip(self):
        return bool(self.target_ip.get_text().strip() and not self.secret.get_text()
                    and not self.enroll.get_active())

    def set_auth(self, password):
        self.enroll.set_active(False)
        self.enroll.set_visible(self.can_enroll and password == self.enroll_password)
        if password and self.address_entry():
            self.target_ip.set_text(self.secret.get_text().strip())
        self.secret.set_text('')
        self.password_mode = password
        self.secret.set_visibility(not password)
        self.auth.set_label('配对码' if password else '长期密码')
        self.show_address(password or bool(self.target_ip.get_text()))
        hint = '输入后 6 位或完整 8 位配对码' if self.pair_index else ''
        self.remote_hint.set_text('密码仅用于本次连接' if password else hint)
        self.secret.grab_focus()

    def show_address(self, visible):
        self.target_ip.set_visible(visible)
        self.manual.set_label('自动查找' if visible else '指定 IP')
        self.update_secret_hint()
        self.entry_changed()

    def update_secret_hint(self):
        if self.password_mode:
            hint = '输入长期密码'
        elif self.pair_index:
            hint = '输入后 6 位'
            self.code_prefix.set_text(self.pair_index + '-')
        else:
            hint = '输入 8 位配对码' if self.target_ip.get_visible() else '输入 8 位配对码或设备 IP'
        self.secret.set_placeholder_text(hint)
        self.secret.get_accessible().set_name(
            f'配对码前两位为 {self.pair_index}，输入后 6 位或完整 8 位'
            if self.pair_index and not self.password_mode else hint)

    def toggle_address(self, *_):
        if self.target_ip.get_visible():
            self.target_ip.set_text('')
            self.show_address(False)
            self.remote_hint.set_text('')
            self.secret.grab_focus()
        elif self.address_entry():
            self.enter_address()
        else:
            self.show_address(True)
            self.target_ip.grab_focus()

    def enter_address(self):
        try:
            ip = ipaddress.IPv4Address(self.secret.get_text().strip())
        except ValueError:
            self.remote_hint.set_text('请输入有效的 IPv4 地址')
            return
        self.secret.set_text('')
        self.target_ip.set_text(str(ip))
        self.show_address(True)
        self.remote_hint.set_text('')
        self.secret.grab_focus()
        if access_settings.needs_direct(str(ip)):
            self.edit_direct(origin='control', address=str(ip))

    def choose_peer(self, _, device):
        self.secret.set_text('')
        self.target_ip.set_text(device['ip'])
        self.selected_ip = device['ip']
        self.remote_identity = device.get('identity',False)
        self.expected_peer = device.get('expected','')
        self.selected_identity = self.peer_identity(device)
        self.selected_binding = device.get('id')
        # Saved credentials can outlive the grant on the other desktop.
        self.can_enroll = bool(device.get('enroll_v2'))
        self.utf8_name = bool(device.get('utf8_name'))
        self.enroll_password = bool(device.get('password'))
        self.pair_index = device.get('index') or ''
        self.set_auth(bool(device.get('password')))
        if not self.password_mode and not self.pair_index:
            self.remote_hint.set_text('仅填 IP 请求本次控制，需对方同意')

    def request_peer(self, button, device):
        self.choose_peer(button, device)
        self.connect_remote()

    @property
    def viewer(self):
        # This is only the footer selection. CLI dispatch never uses it.
        return self.viewers.get(self.selected_client) or next(iter(self.viewers.values()), None)

    def new_client_id(self):
        sid = f'c{self.next_client}'
        self.next_client += 1
        return sid

    def select_viewer(self, picker):
        sid = picker.get_active_id()
        if sid in self.viewers:
            self.selected_client = sid
            self.session_info.set_text('')

    def show_viewer(self, *_):
        if self.viewer and self.viewer.ip and not self.viewer.closed:
            self.viewer.window.present()

    def find_control(self, target, exclude=None):
        for sid, viewer in self.viewers.items():
            if viewer is exclude or viewer.watch:
                continue
            if ((target.get('ip') and viewer.ip == target['ip'])
                    or (target.get('id') and viewer.binding == target['id'])
                    or (target.get('expected') and viewer.expected == target['expected'])):
                return sid
        return None

    def show_control(self, target, exclude=None):
        sid = self.find_control(target, exclude)
        if sid:
            self.viewer_picker.set_active_id(sid)
            if self.viewers[sid].closed:
                self.remote_hint.set_text('正在断开连接，请稍后重试')
            else:
                self.show_viewer()
        return sid

    def refresh_viewers(self):
        if self.cli:
            self.cli.publish()
        if self.selected_client not in self.viewers:
            self.selected_client = next(iter(self.viewers), None)
        self.viewer_picker.remove_all()
        for sid, viewer in self.viewers.items():
            self.viewer_picker.append(sid, f'{sid} · {viewer.ip or "连接中"}')
        if self.selected_client:
            self.viewer_picker.set_active_id(self.selected_client)
        self.viewer_picker.set_visible(bool(self.viewers))
        self.view_button.set_visible(bool(self.viewers))

    def close_viewers(self):
        for viewer in list(self.viewers.values()):
            viewer.close()

    def end_session(self, *_):
        if self.viewer:
            self.viewer.close()
        elif self.peer_ip:
            self.disconnect()
        elif self.standby:
            self.pause_access()
        else:
            self.stop()

    def connect_remote(self, *_):
        if self.locked or self.stopping or self.prompt or self.editing or self.peer_ip or self.after_stop or self.exiting or (
                self.child and not self.standby):
            self.remote_hint.set_text('请先解锁并结束当前配对或被控会话')
            return
        if self.address_entry():
            self.enter_address()
            return
        ip = self.target_ip.get_text().strip()
        mode = 'password' if self.password_mode else 'code'
        if ip:
            try:
                ipaddress.IPv4Address(ip)
            except ValueError:
                self.remote_hint.set_text('请输入有效的 IPv4 地址')
                return
        value = self.secret.get_text() if self.password_mode else self.code_digits()
        if self.request_by_ip():
            mode = 'request'
        elif mode == 'code':
            if self.pair_index and len(value) == 6:
                value = self.pair_index + value
            if len(value) != 8 or not value.isascii() or not value.isdigit():
                self.remote_hint.set_text('请输入配对码后 6 位或完整 8 位' if self.pair_index else '请输入 8 位数字配对码')
                return
            if self.pair_index and not value.startswith(self.pair_index):
                self.remote_hint.set_text('配对码前两位与所选设备不符，请核对')
                self.troubleshoot.show()
                return
        elif not ip or not value:
            self.remote_hint.set_text('请输入设备 IP 和长期密码')
            return
        if ip and not self.selected_ip and access_settings.needs_direct(ip):
            self.edit_direct(origin='control', address=ip)
            return
        if self.child:
            self.after_stop = self.connect_remote
            self.stop()
            return
        self.secret.set_text('')
        request = dict(ip=ip, mode=mode, code=value)
        if self.expected_peer:
            request['expected']=self.expected_peer
        if self.remote_identity:
            request['identity']=True
        if self.enroll.get_visible() and self.enroll.get_active():
            request.update(mode='enroll_' + mode, utf8_name=self.utf8_name)
            if self.password_mode and self.selected_binding in self.known:
                request['id'] = self.selected_binding
            self.enroll.set_active(False)
        self.start_viewer(request)

    def trusted_view(self, _, device):
        if self.peer_ip or self.prompt or self.until or self.stopping:
            self.remote_hint.set_text('请先结束被控连接或配对')
            return
        if self.child:
            self.after_stop = lambda: self.trusted_view(None, device)
            self.stop()
            return
        if self.selected_binding != device['id'] or self.selected_ip != device['ip']:
            self.choose_peer(None, device)
        request=dict(ip=device['ip'],mode='trusted',id=device['id'],code='')
        if device.get('identity'):
            request['identity']=True
        if self.expected_peer and self.selected_ip==device['ip']:
            request['expected']=self.expected_peer
        self.start_viewer(request)

    def forget_view(self, _, device):
        if not self.confirm_action('忘记这台设备？', '仅删除本机凭据，再次绑定需要重新配对。', '确定忘记'):
            return
        try:
            access_settings.helper('--forget',device['id'])
            self.peer_snapshot = None
            self.discover()
        except (OSError,ValueError,subprocess.SubprocessError):
            self.remote_hint.set_text('无法清除绑定')

    def start_viewer(self, request, sid=None):
        if request['mode'] != 'watch':
            if sid is not None and self.find_control(request):
                return None
            if sid is None and (existing := self.show_control(request)):
                return existing
        self.retry = None
        self.viewer_error = None
        sid = sid or self.new_client_id()
        try:
            viewer = remote_view.Viewer(self, request)
        except (ImportError, ValueError, OSError, GLib.Error, RuntimeError):
            self.viewer_error = 'connection_failed'
            self.remote_hint.set_text('无法启动远控，请检查安装及 GStreamer 组件')
            self.troubleshoot.show()
            self.maintain()
            return
        self.viewers[sid] = viewer
        viewer.window.set_title(f'mini-remote · {sid} · {viewer.ip or "正在连接"}')
        self.selected_client = sid
        self.refresh_viewers()
        self.action.set_sensitive(False)
        self.remote_hint.set_text('远控期间暂停本机被控监听')
        self.tray_state('正在远控')
        return sid

    def refresh_binding_state(self):
        if self.refresh.get_sensitive():
            self.discover()
        else:
            self.rescan_bindings = True

    def viewer_done(self, viewer, message):
        sid = next((key for key, item in self.viewers.items() if item is viewer), None)
        if sid is None:
            return False
        del self.viewers[sid]
        self.refresh_viewers()
        if getattr(viewer, 'checks_binding', False) and not self.exiting:
            self.refresh_binding_state()
        if message and message != '远程会话已结束':
            self.viewer_error = 'connection_failed'
        if self.viewers:
            if message:
                self.remote_hint.set_text(f'{sid} · {message}')
                self.troubleshoot.set_visible(message != '远程会话已结束')
            self.tray_state('正在远控')
            return False
        if self.exiting:
            self.exit_app()
            return False
        self.action.set_sensitive(True)
        self.entry_changed()
        message = message or '远程会话已结束'
        self.remote_hint.set_text(message)
        self.troubleshoot.set_visible(message != '远程会话已结束')
        self.sync_access()
        if self.after_stop and not self.exiting:
            action, self.after_stop = self.after_stop, None
            action()
            return False
        if not self.exiting:
            self.maintain()
            self.remote_tab.set_active(True)
            self.window.show_all()
            self.window.present()
        return False

    def refresh_visible(self):
        if self.exiting:
            return False
        if self.window.get_visible() and self.chat_tab.get_active() and not self.locked:
            self.chat.refresh()
        if (self.window.get_visible() and self.remote_tab.get_active() and not self.editing
                and not self.viewer and not self.prompt and not self.locked and not self.stopping
                and (not self.child or (self.standby and not self.members))):
            self.discover()
        return True

    @staticmethod
    def peer_identity(device):
        return tuple(device.get(k) for k in ('ip', 'id', 'index', 'password', 'enroll_v2', 'identity', 'idle'))

    def discover(self, *_):
        if not self.refresh.get_sensitive() or self.exiting or self.locked:
            return
        self.refresh.set_sensitive(False)
        if not self.peers.get_children():
            self.show_peers([], '正在查找局域网设备…')
        def scan():
            known = set()
            try:
                devices = access_settings.helper('--nearby')
                if not isinstance(devices, list) or not all(isinstance(d, dict) and d.get('ip') for d in devices):
                    raise ValueError()
                message = '未发现设备。两台电脑不在同一网段时，点「跨网段添加」。'
            except (OSError, ValueError, subprocess.SubprocessError):
                devices, message = None, '查找失败，请检查网络后刷新'
            if devices:
                try:
                    known = set(access_settings.helper('--known'))
                except (OSError,ValueError,subprocess.SubprocessError,TypeError):
                    pass
            GLib.idle_add(self.finish_discovery, devices, message, known)
        threading.Thread(target=scan, daemon=True).start()

    def finish_discovery(self, devices, message, known=None):
        self.refresh.set_sensitive(True)
        if self.exiting:
            return False
        if self.rescan_bindings:
            self.rescan_bindings = False
            self.discover()
            return False
        failed = devices is None
        if not devices:
            known = None  # --known was not queried. Preserve bindings during the grace period.
        devices = self.peer_history.update(devices or [])
        if self.remote_hint.get_text() == '查找失败，请检查网络后刷新':
            self.remote_hint.set_text('')
        if self.selected_ip and not any(self.peer_identity(d)==self.selected_identity for d in devices):
            idle = any(d['ip']==self.selected_ip and d.get('idle') for d in devices)
            self.target_ip.set_text('')
            self.set_auth(False)
            self.remote_hint.set_text('设备在线，可重新选择并请求本次控制' if idle else '设备状态已变化，请重新选择')
        if failed:
            self.remote_hint.set_text(message)
        if known is not None:
            self.known = known
        snapshot = (devices, self.known, message)
        if self.peer_snapshot == snapshot:
            return False
        self.peer_snapshot = snapshot
        self.show_peers(devices, message)
        return False

    def show_peers(self, devices, message):
        for child in self.peers.get_children():
            child.destroy()
        self.count.set_text(str(len(devices)))
        self.count.set_visible(bool(devices))
        if not devices:
            self.peers.add(Gtk.Label(label=message, name='detail', height_request=90))
        # Keep status labels aligned when a device has extra actions or none.
        action_widths = Gtk.SizeGroup(mode=Gtk.SizeGroupMode.HORIZONTAL)
        for device in devices:
            row = Gtk.Box(name='peer', spacing=10)
            row.add(appearance.device_icon(device.get('os')))
            actions = Gtk.Box(spacing=10)
            action_widths.add_widget(actions)
            identity = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3, valign=Gtk.Align.CENTER)
            name = device.get('name') or '远程电脑'
            identity.add(Gtk.Label(label=name, name='heading', xalign=0, tooltip_text=name,
                                   ellipsize=Pango.EllipsizeMode.END))
            prefix = device.get('index')
            address = device['ip'] + (' · 配对码 ' + prefix + '…' if prefix else '')
            identity.add(Gtk.Label(label=address, name='detail', xalign=0))
            select = Gtk.Button(name='select-peer')
            select.add(identity)
            select.get_accessible().set_name('选择 ' + name + ' ' + device['ip'])
            select.connect('clicked', self.choose_peer, device)
            row.pack_start(select, True, True, 0)
            if device.get('idle'):
                kind = '在线 · 未开启被控'
                choose = Gtk.Button(label='请求控制', name='quick', valign=Gtk.Align.CENTER)
                choose.connect('clicked', self.request_peer, device)
                actions.add(choose)
            else:
                saved = device.get('id') in self.known
                trusted = saved and (device.get('trust_status') or device.get('trusted'))
                paused = trusted and device.get('trust_paused')
                kind = ('免码已暂停' if paused else '已绑定' if trusted else '待配对' if prefix else
                        '长期密码' if device.get('password') else '未绑定')
                choose = Gtk.Button(label='配对' if prefix else '选择', name='quick', valign=Gtk.Align.CENTER)
                if trusted:
                    choose.set_label('重试' if paused else '连接')
                    select.connect('button-press-event', self.trusted_double_click, device)
                    choose.connect('clicked', self.trusted_view, device)
                else:
                    choose.connect('clicked', lambda button, d: self.show_control(d) or self.choose_peer(button, d), device)
                actions.add(choose)
                if saved:
                    forget = Gtk.Button(label='忘记', valign=Gtk.Align.CENTER)
                    forget.connect('clicked',self.forget_view,device)
                    actions.add(forget)
            status = 'pending' if (prefix or device.get('trust_paused')) and not device.get('idle') else 'online'
            reachable = device.get('chat_reachable' if device.get('idle') else 'control_reachable')
            if device.get('checking'):
                kind, status = '正在确认', 'pending'
            elif reachable is False:
                kind, status = ('请求服务未响应' if device.get('idle') else '远控未响应'), 'pending'
            row.add(Gtk.Label(label='●  ' + kind, name=status, width_chars=17, xalign=0))
            row.add(actions)
            row.add(self.copy_button('复制 IP', lambda ip=device['ip']: ip))
            self.peers.add(row)
        self.peers.show_all()

    def trusted_double_click(self, _, event, device):
        if event.button == 1 and event.type == Gdk.EventType.DOUBLE_BUTTON_PRESS:
            self.trusted_view(None, device)
            return True
        return False
