#!/usr/bin/python3
"""Small GTK shell. One-time invitations and opt-in access on one LAN interface."""
import os
import json
import ipaddress
import signal
import subprocess
import threading
import socket
import time
import sys
from pathlib import Path
import autostart
import updates
import gi
gi.require_version('Gtk', '3.0')
gi.require_version('AyatanaAppIndicator3', '0.1')
import access_settings
import remote_view
from gi.repository import Gtk, GLib, Gdk, Gio, GdkPixbuf, Pango
from gi.repository import AyatanaAppIndicator3 as Indicator

CSS = b"""
window { background:#f3f6fb; color:#1c2e47; }
#main { background:#f5f7fb; color:#172b48; font-size:14px; }
#title { font-size:20px; font-weight:bold; }
#rail { background:white; border-right:1px solid #dce2eb; padding:18px 8px; }
#rail button { min-width:62px; min-height:64px; padding:0; background:white; color:#546984; border:0; border-radius:9px; }
#rail button:hover { background:#f3f6fb; }
#rail button:checked { color:#205ad8; font-weight:bold; background:#e7efff; box-shadow:inset 3px 0 #225de9; }
#rail button label, #caption label, #bottom label { color:inherit; }
#bottom { background:white; border-top:1px solid #dce2eb; padding:0 16px; min-height:42px; color:#546984; }
#main #link { background:transparent; border:0; color:#205ad8; padding:4px 6px; }
#main #link:hover { background:#e7efff; }
#main #peers { background:white; border:1px solid #dce2eb; border-radius:10px; padding:12px; }
#main #peer { padding:10px 0; color:#192e4b; }
#main #peer + #peer { border-top:1px solid #dce2eb; }
#status, #detail, #hint, #address label, #startup { color:#50617a; font-size:13px; }
#status.waiting { color:#164cbe; }
#status.live { color:#097254; }
#hint.live { color:#b33242; }
#address, #info { background:white; border:1px solid #dce2eb; border-radius:10px; }
#address { padding:0 12px; border-radius:7px; min-height:38px; }
#address #local { color:#172b48; }
#address button { background:none; border:0; box-shadow:none; padding:0; }
#info.invite { background:#e6efff; color:#164cbe; border-color:transparent; }
#code { font-size:20px; font-weight:bold; }
#info.invite #code { font:bold 30px monospace; }
#info.peer #code { font:bold 26px monospace; }
#main button { text-shadow:none; box-shadow:none; }
#main #action, #main #stop, #main #cancel { min-height:42px; padding:0; border-radius:7px; font-weight:bold; }
#main #cancel { color:#b43141; background:white; border:0; box-shadow:inset 0 0 0 1px #dce2eb; }
#action { background:#235fe4; color:white; padding:10px; border:0; }
#stop { background:#b23545; color:white; padding:10px; border:0; }
#main #action:hover { background:#164cbe; }
#main #stop:hover { background:#9d2434; }
#main #cancel:hover { background:#fff2f4; }
#main #stop:disabled, #main #cancel:disabled { background:#e6ebf3; color:#50617a; }
#caption { background:white; color:#172b48; border-bottom:1px solid #dce2eb; min-height:42px; padding:0 8px; }
#caption button { min-width:26px; min-height:26px; padding:2px; margin:3px 0; }
#session { background:#182a44; color:white; border:1px solid #405775; }
#session label { color:white; font-weight:bold; }
#session #elapsed { color:#c0d4f0; font-family:monospace; }
#session #stop { padding:4px 12px; font-weight:bold; background:#c42f43; }
#session #stop:disabled { background:#55647a; }
"""
def interfaces():
    result = {}
    data = subprocess.check_output(['/usr/sbin/ip','-j','-4','addr','show','up'])
    lans = [ipaddress.ip_network(n) for n in ('10.0.0.0/8','172.16.0.0/12','192.168.0.0/16','169.254.0.0/16')]
    for interface in json.loads(data):
        if interface['ifname'] == 'lo':
            continue
        for a in interface['addr_info']:
            if any(ipaddress.ip_address(a['local']) in net for net in lans):
                result[a['local']] = interface['ifname']
    return result

class SessionBar(Gtk.Window):
    """Keep a local disconnect button visible without taking keyboard focus."""
    def __init__(self, app):
        super().__init__(application=app, title='mini-remote · 远程控制', name='session')
        self.set_decorated(False)
        self.set_resizable(False)
        self.set_accept_focus(False)
        self.set_keep_above(True)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.stick()
        self.connect('delete-event', lambda *_: True)
        box = Gtk.Box(spacing=12)
        box.set_border_width(6)
        self.add(box)
        handle = Gtk.EventBox()
        handle.set_tooltip_text('拖动此处移动提示条')
        handle.connect('button-press-event', self.drag)
        self.status = Gtk.Label(margin_start=6)
        handle.add(self.status)
        self.elapsed = Gtk.Label(name='elapsed', width_chars=8)
        self.disconnect_button = Gtk.Button(label='断开连接', name='stop')
        self.disconnect_button.connect('clicked', app.disconnect)
        for item in (handle, self.elapsed, self.disconnect_button):
            box.pack_start(item, False, False, 0)

    def drag(self, widget, event):
        if event.button != 1:
            return False
        self.begin_move_drag(event.button, int(event.x_root), int(event.y_root), event.time)
        return True

    def start(self, ip):
        self.status.set_text(f'正在连接  ·  {ip}')
        self.elapsed.set_text('--:--:--')
        self.disconnect_button.set_sensitive(True)
        self.show_all()
        display = self.get_display()
        monitor = display.get_primary_monitor() or display.get_monitor(0)
        area = monitor.get_workarea()
        self.move(area.x + max(0, (area.width - self.get_size().width) // 2), area.y + 12)


class Pairing(Gtk.Application):
    def __init__(self):
        super().__init__(application_id='com.mini.Remote',
                         flags=Gio.ApplicationFlags.HANDLES_COMMAND_LINE)
        self.child = None
        self.viewer = None
        self.until = None
        self.window = None
        self.syncing = False
        self.stopping = False
        self.members = {}
        self.peer_ip = None
        self.connected_at = None
        self.exiting = False
        self.last_tray_press = None
        self.fallback = None
        self.settings = access_settings.Settings()
        self.standby = self.locked = self.editing = False
        self.after_stop = self.method = self.prompt = self.retry = None

    def do_command_line(self, command):
        if '--tray' in command.get_arguments():
            self.prepare()
        else:
            self.activate()
        return 0

    def do_activate(self):
        self.prepare()
        self.show_window()

    def show_window(self, *_):
        if self.viewer:
            self.viewer.window.present()
            return
        self.host_tab.set_active(True)
        if not self.child:
            self.update_ips()
        self.sync_autostart()
        self.window.show_all()
        self.window.deiconify()
        self.window.present()

    def update_ips(self):
        old = self.addr.get_active_id()
        self.addr.remove_all()
        for ip in self.interfaces():
            self.addr.append(ip, ip)
        if not old or not self.addr.set_active_id(old):
            self.addr.set_active(0)

    def prepare(self):
        if self.window is not None:
            return
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, 600)
        self.window = Gtk.ApplicationWindow(application=self,title='mini-remote',name='main')
        self.window.set_default_size(570, -1)
        self.window.set_icon_name('mini-remote')
        self.window.set_position(Gtk.WindowPosition.CENTER)
        self.window.set_resizable(False)
        self.window.connect('delete-event', self.close)
        self.make_caption()
        self.make_content()
        self.bar = SessionBar(self)
        self.make_tray()
        self.sync_autostart()
        self.autostart.connect('toggled',self.toggle_autostart)
        self.auto_menu.connect('toggled',self.toggle_autostart)
        try:
            proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM,0,None,
                'org.freedesktop.login1','/org/freedesktop/login1/session/auto',
                'org.freedesktop.login1.Session',None)
            # Resolve the automatic alias to the real object for lock and
            # property change signals. A user service may lack XDG_SESSION_ID.
            session = proxy.get_cached_property('Id')
            if session:
                path, = proxy.get_connection().call_sync('org.freedesktop.login1',
                    '/org/freedesktop/login1', 'org.freedesktop.login1.Manager',
                    'GetSession', GLib.Variant('(s)', (session.unpack(),)),
                    GLib.VariantType.new('(o)'), Gio.DBusCallFlags.NONE, 2000, None).unpack()
                proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM, 0, None,
                    'org.freedesktop.login1', path, 'org.freedesktop.login1.Session', None)
            proxy.connect('g-signal', self.lock)
            proxy.connect('g-properties-changed', self.session_changed)
            self.proxy=proxy
        except GLib.Error:
            self.proxy=None
        self.sync_access()
        self.maintain()
        GLib.timeout_add_seconds(3, self.maintain)

    def make_content(self):
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.window.add(root)
        layout = Gtk.Box()
        root.pack_start(layout, True, True, 0)
        rail = Gtk.Box(name='rail', orientation=Gtk.Orientation.VERTICAL, spacing=10)
        layout.pack_start(rail, False, False, 0)
        self.pages = Gtk.Stack()
        layout.pack_start(self.pages, True, True, 0)
        self.remote_tab = self.make_tab(rail, '远控', 'controller', None)
        self.host_tab = self.make_tab(rail, '被控', 'host', self.remote_tab)
        self.make_discovery()
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
        box.set_border_width(20)
        self.pages.add_named(box, 'host')
        heading = Gtk.Box(spacing=8)
        heading.pack_start(Gtk.Label(label='允许控制本机', name='title'), False, False, 0)
        heading.pack_end(Gtk.Label(label=socket.gethostname(), name='detail',
                                   max_width_chars=22, ellipsize=Pango.EllipsizeMode.END), False, False, 0)
        bottom = Gtk.Box(name='bottom', spacing=10)
        root.pack_end(bottom, False, False, 0)
        self.status = Gtk.Label(name='status')
        bottom.pack_start(self.status, False, False, 0)
        self.session_action = Gtk.Button(name='link', no_show_all=True)
        self.session_action.connect('clicked', self.end_session)
        bottom.pack_end(self.session_action, False, False, 0)
        self.session_info = Gtk.Label(name='detail')
        bottom.pack_end(self.session_info, False, False, 0)

        address = Gtk.Box(name='address', spacing=8)
        address.pack_start(Gtk.Label(label='本机 IP'), False, False, 0)
        self.addr = Gtk.ComboBoxText()
        self.addr.get_accessible().set_name('本机 IP')
        self.local_ip = Gtk.Label(name='local', xalign=1)
        self.address_view = Gtk.Stack()
        self.address_view.add_named(self.addr, 'choose')
        self.address_view.add_named(self.local_ip, 'active')
        self.address_view.show_all()
        address.pack_end(self.address_view, False, False, 0)

        self.info = Gtk.Box(name='info', orientation=Gtk.Orientation.VERTICAL)
        self.info.set_size_request(-1, 136)
        self.info_label = Gtk.Label()
        self.code = Gtk.Label(name='code')
        self.detail = Gtk.Label(name='detail')
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7)
        for item in (self.info_label, self.code, self.detail):
            content.pack_start(item, False, False, 0)
        self.info.pack_start(content, True, False, 0)
        self.hint = Gtk.Label(name='hint', label='配对后对方可查看并操作本机的所有显示器')
        self.hint.set_line_wrap(True)
        self.hint.set_max_width_chars(36)
        self.hint.set_justify(Gtk.Justification.CENTER)
        self.action = Gtk.Button(label='生成一次性配对码', name='action')
        self.action.connect('clicked', self.toggle)
        actions = Gtk.Box(spacing=10, homogeneous=True)
        self.add_peer = Gtk.Button(label='邀请更多人', name='action', no_show_all=True)
        self.add_peer.connect('clicked', self.invite_again)
        actions.pack_start(self.add_peer, True, True, 0)
        actions.pack_start(self.action, True, True, 0)

        footer = Gtk.Box(spacing=6)
        self.autostart = Gtk.CheckButton(label='开机自启动（登录后驻留托盘）', name='startup')
        footer.pack_start(self.autostart, False, False, 0)
        settings = Gtk.Button(label='远程访问设置', name='link')
        settings.set_relief(Gtk.ReliefStyle.NONE)
        settings.set_tooltip_text('远程访问设置')
        settings.get_accessible().set_name('远程访问设置')
        settings.connect('clicked', self.configure)
        footer.pack_end(settings, False, False, 0)
        for item in (heading, address, self.info, self.hint, actions, footer):
            box.pack_start(item, False, False, 0)
        self.pages.show_all()
        self.host_tab.set_active(True)

    def make_tab(self, rail, label, page, group):
        button = Gtk.RadioButton.new_from_widget(group)
        button.set_mode(False)
        button.get_accessible().set_name(label)
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
        arrow = 'M12 13V7m-3 3 3-3 3 3' if page == 'controller' else 'M12 7v6m-3-3 3 3 3-3'
        icon = Gtk.Image()
        def draw(active):
            color = '#205ad8' if active else '#546984'
            svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"
                fill="none" stroke="{color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                <rect x="2" y="3" width="20" height="14" rx="2"/>
                <path d="M8 21h8m-4-4v4{arrow}"/></svg>"""
            try:
                loader = GdkPixbuf.PixbufLoader.new_with_type('svg')
                loader.write(svg.encode())
                loader.close()
                icon.set_from_pixbuf(loader.get_pixbuf())
            except GLib.Error:
                icon.set_from_icon_name('go-up-symbolic' if page == 'controller' else 'go-down-symbolic',
                                        Gtk.IconSize.LARGE_TOOLBAR)
        def switch(tab):
            draw(tab.get_active())
            if tab.get_active():
                self.pages.set_visible_child_name(page)
                if page == 'controller':
                    self.discover()
                else:
                    self.secret.set_text('')
        draw(button.get_active())
        content.pack_start(icon, False, False, 0)
        content.pack_start(Gtk.Label(label=label), False, False, 0)
        button.add(content)
        button.connect('toggled', switch)
        rail.pack_start(button, False, False, 0)
        return button

    def make_discovery(self):
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14, border_width=20)
        self.pages.add_named(page, 'controller')
        heading = Gtk.Box()
        heading.pack_start(Gtk.Label(label='控制其他设备', name='title'), False, False, 0)
        self.refresh = Gtk.Button(label='刷新', name='link')
        self.refresh.connect('clicked', self.discover)
        heading.pack_end(self.refresh, False, False, 0)
        page.pack_start(heading, False, False, 0)
        address = Gtk.Box(spacing=8)
        self.target_ip = Gtk.Entry(placeholder_text='设备 IP（配对码可自动查找）',max_length=15)
        self.auth = Gtk.ComboBoxText()
        self.auth.append('code','一次性配对码')
        self.auth.append('password','长期密码')
        self.auth.set_active(0)
        self.auth.connect('changed', self.auth_changed)
        address.pack_start(self.target_ip, True, True, 0)
        address.pack_start(self.auth, False, False, 0)
        page.pack_start(address, False, False, 0)
        entry = Gtk.Box(spacing=8)
        self.secret = Gtk.Entry(placeholder_text='输入 8 位配对码',max_length=128)
        self.secret.connect('activate', self.connect_remote)
        self.start_remote = Gtk.Button(label='连接', name='action', width_request=98)
        self.start_remote.connect('clicked', self.connect_remote)
        entry.pack_start(self.secret, True, True, 0)
        entry.pack_start(self.start_remote, False, False, 0)
        page.pack_start(entry, False, False, 0)
        self.remote_hint = Gtk.Label(label='局域网设备', name='detail', xalign=0,
                                     wrap=True, max_width_chars=38)
        page.pack_start(self.remote_hint, False, False, 0)
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        self.peers = Gtk.Box(name='peers', orientation=Gtk.Orientation.VERTICAL)
        scroll.add(self.peers)
        page.pack_start(scroll, True, True, 0)

    def auth_changed(self, *_):
        code = self.auth.get_active_id() == 'code'
        self.secret.set_text('')
        self.secret.set_visibility(code)
        self.secret.set_placeholder_text('输入 8 位配对码' if code else '输入长期密码（不保存）')

    def choose_peer(self, _, device):
        self.target_ip.set_text(device['ip'])
        self.secret.set_text('')
        self.auth.set_active_id('password' if device.get('password') else 'code')
        self.secret.grab_focus()
        self.remote_hint.set_text('请输入对方的长期密码' if device.get('password') else
                                  '配对码前缀 ' + device['index'] if device.get('index') else
                                  '请先在对方的「被控」页生成一次性配对码')

    def end_session(self, *_):
        if self.viewer:
            self.viewer.close()
        elif self.peer_ip:
            self.disconnect()
        else:
            self.stop()

    def connect_remote(self, *_):
        if self.viewer:
            self.viewer.window.present()
            return
        if self.locked or self.stopping or self.prompt or self.editing or self.peer_ip or (
                self.child and not self.standby):
            self.remote_hint.set_text('请先解锁并结束当前配对或被控会话')
            return
        ip, mode = self.target_ip.get_text().strip(), self.auth.get_active_id()
        value = self.secret.get_text()
        if mode == 'code':
            value = value.replace('-', '').replace(' ', '')
            if len(value) != 8 or not value.isascii() or not value.isdigit():
                self.remote_hint.set_text('请输入 8 位数字配对码')
                return
        elif not ip or not value:
            self.remote_hint.set_text('请输入设备 IP 和长期密码')
            return
        if self.child:
            self.after_stop = self.connect_remote
            self.stop()
            return
        self.secret.set_text('')
        self.retry = None
        try:
            self.viewer = remote_view.Viewer(self, dict(ip=ip, mode=mode, code=value))
        except (ImportError, ValueError, OSError, GLib.Error, RuntimeError):
            self.remote_hint.set_text('无法启动远控，请检查安装及 GStreamer 组件')
            self.maintain()
            return
        self.action.set_sensitive(False)
        self.start_remote.set_label('查看会话')
        self.remote_hint.set_text('远控期间暂停本机被控监听')
        self.tray_state('正在远控')

    def viewer_done(self, viewer, message):
        if self.viewer is not viewer:
            return False
        self.viewer = None
        self.action.set_sensitive(True)
        self.start_remote.set_label('连接')
        self.remote_hint.set_text(message)
        self.sync_access()
        if not self.exiting:
            self.maintain()
            self.remote_tab.set_active(True)
            self.window.show_all()
            self.window.present()
        return False

    def discover(self, *_):
        if not self.refresh.get_sensitive():
            return
        self.refresh.set_sensitive(False)
        self.show_peers([], '正在查找局域网设备…')
        def scan():
            try:
                devices = access_settings.helper('--nearby')
                message = '未发现其他设备'
            except (OSError, ValueError, subprocess.SubprocessError):
                devices, message = [], '查找失败，请检查网络后刷新'
            GLib.idle_add(self.finish_discovery, devices, message)
        threading.Thread(target=scan, daemon=True).start()

    def finish_discovery(self, devices, message):
        self.refresh.set_sensitive(True)
        self.show_peers(devices, message)
        return False

    def show_peers(self, devices, message):
        for child in self.peers.get_children():
            child.destroy()
        if not devices:
            self.peers.pack_start(Gtk.Label(label=message, name='detail'), True, False, 0)
        for device in devices:
            row = Gtk.Box(name='peer', spacing=10)
            label = Gtk.Label(label=device.get('name') or '远程电脑', xalign=0,
                              max_width_chars=18, ellipsize=Pango.EllipsizeMode.END)
            row.pack_start(label, True, True, 0)
            row.pack_start(Gtk.Label(label=device['ip'], selectable=True), False, False, 0)
            choose = Gtk.Button(label='选择',name='link')
            choose.connect('clicked', self.choose_peer, device)
            row.pack_end(choose, False, False, 0)
            kind = '待配对' if device.get('index') else '长期密码' if device.get('password') else '仅限可信设备'
            row.pack_end(Gtk.Label(label=kind, name='detail'), False, False, 0)
            self.peers.pack_start(row, False, False, 0)
        self.peers.show_all()

    def show_info(self, label, value, detail='', mode=None):
        style = self.info.get_style_context()
        style.remove_class('invite')
        style.remove_class('peer')
        if mode:
            style.add_class(mode)
        self.info_label.set_text(label)
        self.code.set_text(value)
        self.detail.set_text(detail)

    def make_caption(self):
        bar = Gtk.HeaderBar(name='caption')
        bar.set_show_close_button(False)
        icon = Gtk.Image.new_from_icon_name('mini-remote', Gtk.IconSize.LARGE_TOOLBAR)
        if not Gtk.IconTheme.get_default().has_icon('mini-remote'):
            try:
                icon.set_from_pixbuf(GdkPixbuf.Pixbuf.new_from_file_at_scale(
                    str(access_settings.HOST.with_name('mini-remote.svg')), 26, 26, True))
            except GLib.Error:
                icon.set_from_icon_name('computer-symbolic', Gtk.IconSize.LARGE_TOOLBAR)
        bar.pack_start(icon)
        bar.pack_start(Gtk.Label(label='mini-remote'))
        update = Gtk.Button(label='检查更新', name='link')
        update.set_tooltip_text(f'当前版本 {updates.CURRENT}，从 GitHub 检查新版本期间暂停常驻访问')
        update.connect('clicked', self.check_update)
        bar.pack_start(update)
        for icon, label, action in (
            ('window-close-symbolic', '关闭窗口，取消等待中的配对', self.close),
            ('window-minimize-symbolic', '最小化到托盘，保留配对码或当前连接', self.hide_to_tray),
        ):
            if Gtk.IconTheme.get_default().has_icon(icon):
                button = Gtk.Button.new_from_icon_name(icon, Gtk.IconSize.BUTTON)
            else:
                button = Gtk.Button(label='×' if 'close' in icon else '−')
            button.set_relief(Gtk.ReliefStyle.NONE)
            button.get_accessible().set_name(label)
            button.set_tooltip_text(label)
            button.connect('clicked', action)
            if 'minimize' in icon:
                self.minimize_button = button
            bar.pack_end(button)
        self.window.set_titlebar(bar)

    def check_update(self, *_):
        if self.editing or self.exiting:
            return
        if self.viewer or self.locked or self.stopping or self.peer_ip or self.prompt or (
                self.child and not self.standby):
            self.update_notice('暂时无法更新', '请先解锁并结束配对或远控会话。')
            return
        # A listener must not accept a new session while the installer is opening.
        if self.child:
            self.after_stop = self.check_update
            self.stop()
            return
        self.editing = True
        try:
            release = self.update_task('正在从 GitHub 检查更新…', lambda _: updates.check())
            if release is None:
                self.update_notice('已是最新版本', f'当前版本 {updates.CURRENT}')
                return
            dialog = access_settings.ask(self.window, f'发现新版本 {release.version}',
                f'当前版本 {updates.CURRENT}。将从 GitHub 下载并校验 ARM64 安装包'
                f'（{release.size / 1048576:.1f} MB）。\n打开系统安装器后将退出托盘，安装完成后请重新启动。', '下载并安装')
            response = dialog.run()
            dialog.destroy()
            if response != Gtk.ResponseType.OK or self.locked or self.exiting:
                return
            directory = Path(GLib.get_user_cache_dir()) / 'mini-remote/updates'
            path = self.update_task('正在下载并校验安装包…',
                                    lambda cancel: updates.download(release, directory, cancel))
            if self.locked or self.viewer or self.child or self.exiting:
                return
            try:
                if Gio.AppInfo.launch_default_for_uri(path.as_uri(), None):
                    self.exit_app()
                    return
            except GLib.Error:
                pass
            self.update_notice('无法打开系统安装器', f'已通过校验。请退出托盘后手动安装：\n{path}')
        except InterruptedError:
            pass
        except ValueError:
            self.update_notice('更新失败', '无法从 GitHub 获取有效的更新信息或安装包。请稍后重试，当前版本未更改。')
        finally:
            self.editing = False
            self.maintain()

    def update_notice(self, title, message):
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True, text=title,
                                   buttons=Gtk.ButtonsType.CLOSE)
        dialog.format_secondary_text(message)
        dialog.run()
        dialog.destroy()

    def update_task(self, title, task):
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True, text=title,
                                   buttons=Gtk.ButtonsType.CANCEL)
        dialog.format_secondary_text(f'当前版本 {updates.CURRENT} · 更新期间暂停远程访问')
        cancelled = threading.Event()
        result = []

        def complete(value):
            if not cancelled.is_set():
                result.append(value)
                dialog.response(Gtk.ResponseType.OK)
            return False

        def worker():
            try:
                value = task(cancelled)
            except Exception as error:
                value = error
            GLib.idle_add(complete, value)

        threading.Thread(target=worker, daemon=True).start()
        response = dialog.run()
        cancelled.set()
        dialog.destroy()
        if response != Gtk.ResponseType.OK or self.locked or self.exiting:
            raise InterruptedError()
        if isinstance(result[0], Exception):
            raise ValueError('Update failed') from result[0]
        return result[0]

    def hide_to_tray(self, *_):
        # Keep the process, pairing deadline and mDNS publication untouched.
        self.window.hide()

    def make_tray(self):
        self.menu=Gtk.Menu()
        self.item=Gtk.MenuItem(label='mini-remote · 未开启')
        self.item.set_sensitive(False)
        self.show_item=Gtk.MenuItem(label='打开配对窗口')
        self.show_item.connect('activate', self.show_window)
        self.cancel_pairing = Gtk.MenuItem(label='停止配对')
        self.cancel_pairing.connect('activate', self.stop)
        self.clients_item = Gtk.MenuItem(label='客户端')
        clients = Gtk.Menu()
        self.clients_item.set_submenu(clients)
        self.client_address = Gtk.MenuItem(label='暂无连接的客户端')
        self.client_status = Gtk.MenuItem()
        self.client_address.set_sensitive(False)
        self.client_status.set_sensitive(False)
        self.end_item = Gtk.MenuItem(label='断开连接')
        self.end_item.connect('activate', self.disconnect)
        self.client_separator = Gtk.SeparatorMenuItem()
        for item in (self.client_address, self.client_status, self.client_separator, self.end_item):
            clients.append(item)
        self.auto_menu=Gtk.CheckMenuItem(label='开机自启动')
        settings_item = Gtk.MenuItem(label='远程访问设置')
        settings_item.connect('activate', self.configure)
        self.pause_menu = Gtk.MenuItem(label='暂停远控')
        self.pause_menu.connect('activate', self.pause_access)
        exit_item=Gtk.MenuItem(label='退出 mini-remote')
        exit_item.connect('activate', self.exit_app)
        for item in (self.item, self.show_item, self.clients_item, self.cancel_pairing, Gtk.SeparatorMenuItem(),
                     settings_item, self.pause_menu, self.auto_menu, exit_item):
            self.menu.append(item)
        self.menu.show_all()
        self.update_clients('')
        # XEmbed delivers actual button presses on Deepin X11. AppIndicator
        # exposes a menu instead and does not forward primary double-clicks.
        self.tray = Gtk.StatusIcon.new_from_icon_name('mini-remote')
        self.tray.set_title('mini-remote')
        self.tray.set_tooltip_text('mini-remote · 双击打开配对窗口，右键打开菜单')
        self.tray.connect('button-press-event', self.tray_press)
        self.tray.connect('popup-menu', self.tray_menu)
        self.tray.connect('notify::embedded', self.embedded_changed)
        self.tray.set_visible(True)
        GLib.timeout_add(1800, self.check_tray)

    def tray_press(self, icon, event):
        if event.button != 1:
            self.last_tray_press = None
            return False
        if event.type != Gdk.EventType.BUTTON_PRESS:
            return True
        now = time.monotonic()
        interval = Gtk.Settings.get_default().get_property('gtk-double-click-time') / 1000
        if self.last_tray_press is not None and now - self.last_tray_press <= interval:
            self.last_tray_press = None
            self.show_window()
        else:
            self.last_tray_press = now
        return True

    def tray_menu(self, icon, button, when):
        self.sync_autostart()
        self.menu.popup(None, None, Gtk.StatusIcon.position_menu, icon, button, when)

    def embedded_changed(self, *_):
        GLib.timeout_add(500, self.check_tray)

    def check_tray(self):
        if self.tray.is_embedded():
            if self.fallback:
                self.fallback.set_status(Indicator.IndicatorStatus.PASSIVE)
        else:
            if not self.fallback:
                self.fallback = Indicator.Indicator.new_with_path(
                    'mini-remote', 'mini-remote', Indicator.IndicatorCategory.APPLICATION_STATUS,
                    '/usr/share/icons/hicolor/scalable/apps')
                self.fallback.set_title('mini-remote')
                self.fallback.set_menu(self.menu)
                self.fallback.set_secondary_activate_target(self.show_item)
            self.fallback.set_icon_full(self.tray.get_icon_name(), self.item.get_label())
            self.fallback.set_status(Indicator.IndicatorStatus.ACTIVE)
        return False

    def update_clients(self, text):
        live = self.peer_ip is not None
        addresses = '\n'.join('IP  ' + ip for ip, _, _ in self.members.values())
        self.client_address.set_label(addresses if live else '暂无连接的客户端')
        self.client_status.set_label(text if live else '')
        for item in (self.client_status, self.client_separator, self.end_item):
            item.set_visible(live)
        self.end_item.set_sensitive(live and not self.stopping)
        self.cancel_pairing.set_visible(bool(self.child) and not live and not self.standby)
        self.cancel_pairing.set_sensitive(not self.stopping)

    def tray_state(self, text):
        if self.viewer:
            self.status.set_text('●  正在远控')
            self.session_action.set_label('断开连接')
            self.session_action.set_sensitive(True)
            self.session_action.show()
            self.item.set_label('mini-remote · 正在远控')
            self.show_item.set_label('查看远控窗口')
            self.tray.set_tooltip_text('mini-remote · 正在远控')
            return
        live = self.peer_ip is not None
        self.status.set_text('●  被控 · ' + text)
        self.session_info.set_text(f'{len(self.members)} 台设备' if len(self.members) > 1 else self.peer_ip or '')
        self.session_action.set_visible(bool(self.child) and (live or not self.standby))
        self.session_action.set_sensitive(not self.stopping)
        end = '断开全部' if len(self.members) > 1 else '断开连接'
        self.end_item.set_label(end)
        self.bar.disconnect_button.set_label(end)
        self.session_action.set_label(end if live else '停止配对')
        self.add_peer.set_visible(0 < len(self.members) < 16 and self.connected_at is not None
                                  and not self.stopping and not self.until and not self.prompt)
        status_style = self.status.get_style_context()
        status_style.remove_class('waiting')
        status_style.remove_class('live')
        if self.child and not self.stopping:
            status_style.add_class('live' if self.connected_at is not None else 'waiting')
        hint_style = self.hint.get_style_context()
        if live:
            hint_style.add_class('live')
        else:
            hint_style.remove_class('live')
        self.local_ip.set_text(self.listen_ip if self.child else '')
        self.address_view.set_visible_child_name('active' if self.child else 'choose')
        self.update_clients(text)
        self.item.set_label('mini-remote · '+text)
        self.show_item.set_label('查看当前连接' if live else '打开配对窗口')
        name = 'mini-remote-live' if live else 'mini-remote'
        self.tray.set_from_icon_name(name)
        if live:
            text += ' · ' + (self.peer_ip if len(self.members) <= 2 else f'{len(self.members)} 台设备')
        self.tray.set_tooltip_text('mini-remote · '+text+' · 双击'+self.show_item.get_label())
        if self.fallback:
            self.fallback.set_icon_full(name, text)

    def sync_autostart(self):
        self.syncing=True
        try:
            value=autostart.enabled()
            self.autostart.set_active(value)
            self.auto_menu.set_active(value)
        except (GLib.Error,OSError):
            self.hint.set_text('无法读取开机自启动配置。')
        finally:
            self.syncing=False

    def toggle_autostart(self,source):
        if self.syncing:
            return
        try:
            autostart.save(source.get_active())
        except (GLib.Error,OSError):
            self.show_window()
            self.hint.set_text('无法保存开机自启动设置，请检查配置目录权限。')
        self.sync_autostart()

    interfaces = staticmethod(interfaces)

    def unlocked(self):
        if not self.proxy or self.locked:
            return False
        active = self.proxy.get_cached_property('Active')
        locked = self.proxy.get_cached_property('LockedHint')
        return bool(self.proxy.get_name_owner() and active is not None and active.unpack()
                    and locked is not None and not locked.unpack())

    def session_changed(self, proxy, changes, invalidated):
        if not self.unlocked():
            if self.viewer:
                self.viewer.close()
            self.retry = None
            self.stop()
        else:
            self.maintain()

    def lock(self, proxy, sender, event, args):
        if event == 'Lock':
            self.locked = True
            if self.viewer:
                self.viewer.close()
            self.retry = None
            self.stop()
        elif event == 'Unlock':
            self.locked = False
            self.maintain()

    def sync_access(self):
        paused = self.settings.data.get('paused', False)
        self.pause_menu.set_label('恢复远控' if paused else '暂停远控')
        if paused and not self.child:
            self.tray_state('已暂停')
            self.show_info('远程访问', '已暂停', '恢复后可接受连接')
            self.hint.set_text('暂停期间不会接受远程连接')
            self.action.set_label('恢复远控')
        elif not self.child:
            self.action.set_label('生成一次性配对码')
            self.show_info('远程访问', '未开启', '暂无连接的客户端')
            self.tray_state('未开启')
            if self.settings.error:
                self.hint.set_text('读取访问设置失败，常驻访问已关闭。')
            elif self.settings.data.get('blocked'):
                self.hint.set_text('已暂停的可信设备可在「远程访问设置」中恢复。')

    def pause_access(self, *_):
        cfg = self.settings.data
        self.retry = None
        try:
            self.settings.save(dict(cfg, paused=not cfg.get('paused')))
            if cfg.get('paused'):
                self.hint.set_text('配对后对方可查看并操作本机的所有显示器')
        except OSError:
            self.settings.error = True
            self.hint.set_text('保存失败，已停止常驻访问。')
        self.stop()
        self.sync_access()
        self.maintain()

    def configure(self, *_):
        if self.viewer or self.editing or self.stopping:
            return
        if self.child:
            self.after_stop = self.configure
            self.stop()
            return
        self.retry = None
        self.editing = True
        self.show_window()
        try:
            access_settings.edit(self)
        except (OSError, ValueError, subprocess.SubprocessError):
            self.hint.set_text('设置未保存，请检查配置文件和程序版本。')
        finally:
            self.editing = False
        self.sync_access()
        self.maintain()

    def maintain(self):
        if self.viewer or self.exiting or self.editing or self.stopping:
            return True
        if self.child and not self.standby:
            return True
        if self.settings.error or not self.settings.enabled():
            return True
        if not self.unlocked():
            if self.child:
                self.stop()
            else:
                self.hint.set_text('常驻访问等待本机解锁并确认登录状态。')
            return True
        try:
            ips = self.interfaces()
        except (OSError, subprocess.SubprocessError):
            ips = {}
        name = self.settings.data.get('interface')
        ip = next((ip for ip, interface in ips.items() if interface == name), None)
        if self.child:
            if self.listen_ip != ip:
                self.stop()
        elif ip:
            self.update_ips()
            self.addr.set_active_id(ip)
            self.launch(ip, True)
        else:
            self.hint.set_text('等待所选网卡接入局域网。')
        return True

    def request_access(self, child, fields):
        kind, ip, key, *names, request = fields
        self.until = None
        self.add_peer.hide()
        if self.peer_ip:
            self.show_info('本机确认', '等待确认', ip)
        elif kind != 'bind':
            self.show_info('远程访问', '等待确认', ip)
        binding = kind == 'bind'
        if binding:
            self.until = None
            self.show_info('可信设备申请', '等待确认', ip)
            self.tray_state('等待确认')
            self.hint.set_text('一次性码已使用，请核对申请绑定的电脑。')
            title = '允许这台电脑今后免码连接？'
            detail = f'{names[0]}  ·  {ip}  ·  {key[:8]}\n同意后将开启可信设备访问，登录并解锁时可控制本机。'
        else:
            title = '允许对方加入并共同控制本机？' if self.peer_ip else '允许本次远程控制？'
            source = self.settings.data.get('devices', {}).get(key, '长期密码' if key == 'password' else '一次性配对码')
            detail = f'{source}  ·  {ip}\n对方可查看并控制所有显示器。'
        dialog = access_settings.ask(self.window, title, detail, '允许并信任' if binding else '允许本次')
        self.prompt = dialog

        def reply(_, response):
            if self.prompt is not dialog:
                return
            self.prompt = None
            dialog.destroy()
            if self.child is not child or self.stopping:
                return
            ok = response == Gtk.ResponseType.OK and self.unlocked()
            try:
                if ok and binding:
                    cfg = self.settings.data
                    devices = dict(cfg.get('devices', {}))
                    devices[key] = names[0]
                    interface = self.interfaces()[self.listen_ip]
                    self.settings.save(dict(cfg, devices=devices, trust=True, interface=interface))
                    self.method = key
                decision = 'YES' if ok else 'NO'
                child.stdin.write(f'{decision} {request}\n'.encode())
            except (OSError, KeyError, subprocess.SubprocessError):
                self.stop()

        def expire():
            if self.prompt is dialog:
                dialog.response(Gtk.ResponseType.CANCEL)
            return False

        dialog.connect('response', reply)
        GLib.timeout_add_seconds(45, expire)
        dialog.show_all()
        dialog.present()

    def disconnect(self, *_):
        trusted = {method for _, method, _ in self.members.values()
                   if method in self.settings.data.get('devices', {})}
        if trusted:
            cfg = self.settings.data
            try:
                self.settings.save(dict(cfg, blocked=sorted(set(cfg.get('blocked', [])) | trusted)))
            except OSError:
                self.settings.error = True
        self.stop()

    def stop(self, *_):
        if not self.child or self.stopping or self.child.poll() is not None:
            return
        self.stopping=True
        if self.prompt:
            self.prompt.destroy()
            self.prompt = None
        self.until=None
        self.child.terminate()
        # Pairing and ICE can block until their own network timeouts.
        GLib.timeout_add(1500, self.force_stop, self.child)
        self.action.set_sensitive(False)
        self.bar.disconnect_button.set_sensitive(False)
        if self.peer_ip:
            self.bar.status.set_text('正在断开连接…')
            self.detail.set_text('正在断开连接…')
        else:
            self.show_info('远程访问', '正在停止')
        self.hint.set_text('正在结束远程控制…')
        self.tray_state('正在断开' if self.peer_ip else '正在停止')

    def force_stop(self, child):
        if self.child is child and child.poll() is None:
            child.kill()
        return False

    def close(self,*_):
        self.secret.set_text('')
        # A close cancels the pending invitation. Existing sessions may be
        # managed via the tray while the window is hidden.
        if self.child and not self.peer_ip and not self.standby:
            self.stop()
        self.window.hide()
        return True

    def exit_app(self,*_):
        self.exiting = True
        if self.viewer:
            self.viewer.close()
        if self.child:
            self.stop()
            return
        self.tray.set_visible(False)
        if self.fallback:
            self.fallback.set_status(Indicator.IndicatorStatus.PASSIVE)
        self.quit()

    def toggle(self, *_):
        if self.viewer or self.editing:
            return
        if self.peer_ip:
            self.disconnect()
            return
        if self.settings.data.get('paused'):
            self.pause_access()
            return
        if self.child:
            if self.standby:
                self.after_stop = self.toggle
            self.stop()
            return
        ip = self.addr.get_active_id()
        if not ip:
            self.hint.set_text('未找到局域网地址，请检查网络。')
            return
        if self.locked:
            self.hint.set_text('请先解锁本机。')
            return
        self.launch(ip, False)

    def launch(self, ip, standby):
        self.listen_ip = ip
        self.standby = standby
        self.method = None
        self.addr.set_sensitive(False)
        self.stopping = False
        try:
            if not self.settings.error and not self.settings.data.get('keys') and access_settings.HOST.is_file():
                self.settings.save(dict(self.settings.data, keys=access_settings.helper('--keys')))
            policy = self.settings.policy(standby)
            if standby:
                policy["retry"] = self.retry
            self.retry = None
            self.child = subprocess.Popen([access_settings.HOST, ip, '--access' if standby else '--invite'],
                                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            self.child.stdin.write(json.dumps(policy).encode()+b'\n')
        except (OSError, ValueError, subprocess.SubprocessError):
            if self.child:
                self.child.kill()
                self.child.wait()
                self.child = None
            self.addr.set_sensitive(True)
            self.hint.set_text('无法启动远控，请检查安装和配置权限。')
            return
        self.action.set_name('action' if standby else 'cancel')
        self.action.set_label('生成一次性配对码' if standby else '停止配对')
        self.show_info('远程访问', '正在启动')
        self.hint.set_text('正在启动远控…')
        self.tray_state('正在启动')
        GLib.io_add_watch(self.child.stdout,GLib.IO_IN|GLib.IO_HUP,self.read,self.child)
        GLib.timeout_add(250,self.tick)

    def invite_again(self, *_):
        if not self.child or not 0 < len(self.members) < 16 or self.stopping or self.until or self.prompt:
            return
        self.add_peer.hide()
        try:
            self.child.stdin.write(b'INVITE\n')
        except OSError:
            self.hint.set_text('无法发出邀请，请检查连接。')

    def show_members(self):
        self.peer_ip = '、'.join(ip for ip, _, _ in self.members.values())
        self.method = next(iter(self.members.values()))[1]
        self.connected_at = min((t for _, _, t in self.members.values() if t), default=None)
        multiple = len(self.members) > 1
        label = f'{len(self.members)} 台设备' if multiple else self.peer_ip
        pending = any(not t for _, _, t in self.members.values())
        state = '正在连接' if pending else '远程控制中'
        if not self.until and not self.prompt:
            self.show_info('共享桌面' if multiple else '当前客户端 IP', label,
                           '正在建立连接…' if pending else '', 'peer')
            self.hint.set_text(self.peer_ip if multiple else '对方可查看并操作本机的所有显示器')
        self.action.set_name('stop')
        self.action.set_label('断开全部' if multiple else '断开连接')
        if not self.bar.is_visible():
            self.bar.start(label)
            self.window.hide()
        self.bar.status.set_text(f'{state}  ·  {label}')
        self.tray_state(state)
        if self.connected_at:
            self.update_elapsed()

    def read(self,stream,cond,child):
        if self.child is not child:
            return False
        line=stream.readline().decode('ascii').split()
        if not line or self.stopping:
            return False
        if line[0] == 'READY':
            self.show_info('常驻访问', '等待连接', '暂无连接的客户端')
            text = '已启用常驻访问，关闭窗口仍可连接。'
            if self.settings.data.get('blocked'):
                text = '部分设备已暂停，可在远程访问设置中恢复。'
            self.hint.set_text(text)
            self.tray_state('等待连接')
        elif line[0] == 'APPROVE':
            self.request_access(child, line[1:])
        elif line[0]=='PAIR':
            self.until=time.monotonic()+120
            self.show_info('追加一次性配对码' if self.peer_ip else '一次性配对码',
                           line[1][:2]+'-'+line[1][2:], '剩余 02:00', 'invite')
            self.hint.set_text('仅向信任的人提供配对码')
            self.tray_state('正在被控 · 等待配对' if self.peer_ip else '等待配对')
        elif line[0] == 'PAIRED':
            self.until = None
            _, ip, session, method = line
            self.members[session] = (ip, method, None)
            self.show_members()
        elif line[0] == 'CONNECTED':
            ip, method, _ = self.members[line[1]]
            self.members[line[1]] = (ip, method, time.monotonic())
            self.show_members()
        elif line[0] == 'LEFT':
            self.members.pop(line[1])
            self.show_members()
        elif line[0] in ('REJECTED', 'EXPIRED', 'INVITE_FAILED'):
            self.until = None
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            if self.members:
                self.show_members()
                if line[0] == 'INVITE_FAILED':
                    self.hint.set_text('邀请失败，请检查本机网卡和端口。')
            elif self.standby:
                self.show_info('常驻访问', '等待连接', '暂无连接的客户端')
                self.tray_state('等待连接')
        return True

    def update_elapsed(self):
        minutes, seconds = divmod(int(time.monotonic() - self.connected_at), 60)
        duration = f'{minutes//60:02d}:{minutes%60:02d}:{seconds:02d}'
        self.bar.elapsed.set_text(duration)
        if not self.until and not self.prompt:
            status = '正在连接' if any(not t for _, _, t in self.members.values()) else '远程控制中'
            self.client_status.set_label(f'{status} · {duration}')
            self.detail.set_text(f'已连接 {duration}' if status == '远程控制中' else '正在建立连接…')

    def tick(self):
        if self.child and self.child.poll() is not None:
            failed=not self.stopping and self.child.returncode not in (0,-signal.SIGTERM)
            if failed and self.connected_at is not None and self.method in self.settings.data.get('devices', {}):
                self.retry = self.method
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            self.child.stdin.close()
            self.child.stdout.close()
            self.child=None
            self.standby=False
            self.bar.hide()
            self.bar.status.set_text('')
            self.bar.elapsed.set_text('')
            self.members.clear()
            self.peer_ip=None
            self.connected_at=None
            self.until=None
            self.addr.set_sensitive(True)
            self.action.set_sensitive(True)
            self.action.set_name('action')
            self.hint.set_text('连接失败，请检查日志。' if failed else '远程控制已结束。')
            self.stopping=False
            self.sync_access()
            if self.exiting:
                self.exit_app()
            elif self.after_stop:
                action, self.after_stop = self.after_stop, None
                action()
            elif not failed or self.retry:
                self.maintain()
            return False
        if self.connected_at is not None and not self.stopping:
            self.update_elapsed()
        if self.until:
            left=max(0,int(self.until-time.monotonic()+0.99))
            self.detail.set_text(f'剩余 {left//60:02d}:{left%60:02d}')
            self.session_info.set_text(self.detail.get_text())
            if not left and not self.members:
                self.stop()
        return True

if __name__=='__main__':
    os.umask(0o077)
    raise SystemExit(Pairing().run(sys.argv))
