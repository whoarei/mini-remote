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
from concurrent.futures import Future
from pathlib import Path
import autostart
import updates
import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
gi.require_version('AyatanaAppIndicator3', '0.1')
import appearance
import access_settings
import audio_settings
import remote_view
import session_bar
import cli_server
import clipboard_text
import conversation
from gi.repository import Gtk, GLib, Gdk, Gio, Pango
from gi.repository import AyatanaAppIndicator3 as Indicator

BASE = Path(__file__).resolve().parent
MANUAL = (BASE.parent.parent / 'share/doc/mini-remote/help.html' if (BASE / 'VERSION').is_file()
          else BASE.parent / 'dist/mini-remote-help.html')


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

class Pairing(Gtk.Application):
    def __init__(self):
        super().__init__(application_id='com.mini.Remote',
                         flags=Gio.ApplicationFlags.HANDLES_COMMAND_LINE)
        self.child = None
        self.presence = None
        self.watch = None
        self.viewers = {}
        self.next_client = 1
        self.selected_client = None
        self.until = None
        self.window = None
        self.syncing = False
        self.stopping = False
        self.members = {}
        self.stream_stats = {}
        self.cli_stopped = False
        self.peer_ip = None
        self.connected_at = None
        self.exiting = False
        self.installing = False
        self.background_check = None
        self.check_path = Path(GLib.get_user_cache_dir()) / 'mini-remote/update-check.json'
        self.last_check, self.newer_version = updates.read_check(self.check_path)
        self.last_tray_press = None
        self.fallback = None
        self.settings = access_settings.Settings()
        self.standby = self.locked = self.editing = False
        self.access_page = None
        self.after_stop = self.method = self.prompt = self.retry = None
        self.cli = None
        self.viewer_error = self.host_error = None
        self.pending_sid = None
        self.pending_view = self.pending_invite = None
        self.request_info = None
        self.session_prefix = ''

    def do_command_line(self, command):
        if '--tray' in command.get_arguments():
            self.prepare()
        else:
            self.activate()
        if self.cli is None:
            try:
                self.cli = cli_server.Server(self)
            except OSError:
                self.cli_enabled.set_active(False)
                self.cli_enabled.set_sensitive(False)
                self.cli_enabled.set_tooltip_text('无法创建当前用户的命令行接口')
        return 0

    def do_activate(self):
        self.prepare()
        self.show_window()

    def show_window(self, *_):
        (self.remote_tab if self.viewer else self.host_tab if self.child else self.chat_tab).set_active(True)
        if not self.child:
            self.update_ips()
        self.sync_autostart()
        self.window.show_all()
        self.window.deiconify()
        self.window.present()

    def update_ips(self):
        if self.child:
            return
        old = self.addr.get_active_id()
        try:
            addresses = self.interfaces()
        except (OSError, ValueError, subprocess.SubprocessError):
            addresses = {}
        if not addresses:
            self.hint.set_text('未找到局域网地址，请检查网络。')
        elif self.hint.get_text() in ('未找到局域网地址，请检查网络。', '请使用与对方在同一局域网的地址。', ''):
            self.hint.set_text('请使用与对方在同一局域网的地址。' if len(addresses) > 1 else '')
        self.addr.remove_all()
        for ip in addresses:
            self.addr.append(ip, ip)
        if not old or not self.addr.set_active_id(old):
            self.addr.set_active(0)
        self.update_address()

    def prepare(self):
        if self.window is not None:
            return
        provider = Gtk.CssProvider()
        provider.load_from_data(session_bar.CSS)
        self.appearance = appearance.Appearance()
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, 600)
        self.window = Gtk.ApplicationWindow(application=self,title='mini-remote',name='main')
        self.window.connect('key-press-event', self.help_key)
        self.window.set_default_size(760, 550)
        self.theme_picker = appearance.ThemePicker(self)
        self.window.set_position(Gtk.WindowPosition.CENTER)
        self.window.connect('delete-event', self.close)
        self.make_caption()
        self.make_content()
        self.bar = session_bar.SessionBar(self)
        self.make_tray()
        self.appearance.icon_updates.append(self.refresh_appearance)
        self.refresh_appearance()
        self.sync_autostart()
        self.autostart.connect('notify::active', self.toggle_autostart)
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
        self.maintain_presence()
        GLib.timeout_add_seconds(3, self.maintain_presence)
        self.maintain()
        GLib.timeout_add_seconds(3, self.maintain)
        self.show_version()
        self.check_if_due()
        GLib.timeout_add_seconds(3600, self.check_if_due)

    def maintain_presence(self):
        # Separate from the control listener, including in tray and viewer mode.
        if self.exiting:
            return False
        self.chat.start()
        if self.presence is not None:
            if self.presence.poll() is None:
                return True
            self.presence.stdin.close()
            self.presence = None
        try:
            self.presence = subprocess.Popen([access_settings.HOST, '--presence'], stdin=subprocess.PIPE)
        except OSError:
            # Discovery is optional. Retry on the next timer tick.
            pass
        return True

    def open_help(self, topic='top'):
        try:
            if not MANUAL.is_file():
                raise FileNotFoundError('找不到离线手册，请重新安装 mini-remote。')
            uri = MANUAL.as_uri() + '#' + topic
            # Request a URI-aware handler to keep the chapter fragment.
            browser = Gio.AppInfo.get_default_for_type('text/html', True)
            if browser:
                browser.launch_uris([uri], self.window.get_display().get_app_launch_context())
            else:
                Gtk.show_uri_on_window(self.window, uri, Gtk.get_current_event_time())
        except (GLib.Error, OSError) as exc:
            self.update_notice('无法打开使用帮助', str(exc))

    def help_key(self, _, event):
        if event.keyval != Gdk.KEY_F1 or event.state & Gtk.accelerator_get_default_mod_mask():
            return False
        page = self.pages.get_visible_child_name()
        self.open_help('trust' if page == 'access' else page)
        return True

    def make_content(self):
        layout = Gtk.Box()
        self.window.add(layout)
        rail = Gtk.Box(name='rail', orientation=Gtk.Orientation.VERTICAL, spacing=9)
        layout.pack_start(rail, False, False, 0)
        self.pages = Gtk.Stack(transition_type=Gtk.StackTransitionType.CROSSFADE,
                               transition_duration=140)
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        layout.pack_start(content, True, True, 0)
        content.pack_start(self.pages, True, True, 0)
        self.chat_tab = Gtk.RadioButton()
        chat_box=Gtk.Box(orientation=Gtk.Orientation.VERTICAL,spacing=5,valign=Gtk.Align.CENTER)
        self.chat_label=Gtk.Label(label='设备')
        chat_box.add(appearance.symbol('computer',22))
        chat_box.add(self.chat_label)
        self.chat_tab.add(chat_box)
        self.chat_tab.set_mode(False)
        self.chat_tab.set_size_request(-1,56)
        rail.pack_start(self.chat_tab,False,False,0)
        self.remote_tab = self.make_tab(rail, '连接', 'controller', self.chat_tab)
        self.host_tab = self.make_tab(rail, '本机', 'host', self.remote_tab)
        self.settings_tab = self.make_tab(rail, '设置', 'settings', self.remote_tab)
        self.help_button = Gtk.Button(tooltip_text='使用帮助 · F1 查看当前页面说明')
        self.help_button.get_accessible().set_name('使用帮助')
        help_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
        help_box.add(appearance.symbol('help-about', 22))
        help_box.add(Gtk.Label(label='帮助'))
        self.help_button.add(help_box)
        self.help_button.connect('clicked', lambda _: self.open_help())
        rail.pack_end(self.help_button, False, False, 0)
        self.make_preferences()
        self.make_discovery()
        self.make_host()
        self.chat = conversation.Conversations(self)
        self.chat_tab.connect('toggled',self.select_chat)
        bottom = Gtk.Box(name='bottom', spacing=10)
        content.pack_end(bottom, False, False, 0)
        self.bottom = bottom
        self.status = Gtk.Label(name='status')
        bottom.pack_start(self.status, False, False, 0)
        self.session_action = Gtk.Button(name='danger', no_show_all=True)
        self.session_action.connect('clicked', self.end_session)
        bottom.pack_end(self.session_action, False, False, 0)
        self.viewer_picker = Gtk.ComboBoxText(no_show_all=True)
        self.viewer_picker.get_accessible().set_name('选择远控会话')
        self.viewer_picker.connect('changed', self.select_viewer)
        self.view_button = Gtk.Button(label='查看', no_show_all=True)
        self.view_button.connect('clicked', self.show_viewer)
        bottom.pack_start(self.viewer_picker, False, False, 0)
        bottom.pack_start(self.view_button, False, False, 0)
        self.session_info = Gtk.Label(name='detail', xalign=1, ellipsize=Pango.EllipsizeMode.END)
        bottom.pack_end(self.session_info, True, True, 0)
        bottom.show_all()
        bottom.set_no_show_all(True)
        self.pages.show_all()
        self.host_tab.set_active(True)

    def make_preferences(self):
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16,
                       margin_top=32, margin_start=38, margin_end=38, margin_bottom=22)
        self.pages.add_named(page, 'settings')
        page.add(Gtk.Label(label='设置', name='title', xalign=0))
        self.preferences = appearance.card('preferences', 0)
        page.add(self.preferences)

        def option(icon, label, widget, detail=None):
            row = Gtk.Box(name='option', spacing=14, height_request=66)
            row.add(appearance.symbol(icon, 20))
            title = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
            caption = Gtk.Box(spacing=5)
            caption.add(Gtk.Label(label=label, name='heading', xalign=0))
            topic = {'主界面外观':'tray', '开机自启动':'tray', '命令行管理':'cli-setup',
                     '共享文本剪贴板':'share', '远程访问设置':'trust', '远程声音':'allow-sound',
                     '软件更新':'update'}[label]
            tip = Gtk.Button(name='topic', tooltip_text=label+'帮助')
            tip.add(appearance.symbol('dialog-information', 16))
            tip.get_accessible().set_name(label+'帮助')
            tip.connect('clicked', lambda _: self.open_help(topic))
            caption.add(tip)
            title.add(caption)
            if detail:
                description = Gtk.Label(label=detail, name='detail', xalign=0, wrap=True)
                title.add(description)
            row.pack_start(title, True, True, 0)
            widget.set_valign(Gtk.Align.CENTER)
            widget.get_accessible().set_name(label)
            row.add(widget)
            self.preferences.add(row)
            if detail:
                return description

        self.theme = Gtk.Button(name='theme')
        self.theme.connect('clicked', self.theme_picker.open)
        option('display-brightness', '主界面外观', self.theme)
        self.autostart = Gtk.Switch()
        option('system-run', '开机自启动', self.autostart, '登录后自动驻留托盘')
        self.cli_enabled = Gtk.Switch(active=True)
        option('utilities-terminal', '命令行管理', self.cli_enabled, '允许本机程序管理连接、截取远端画面和操作键鼠。重启后开启')
        self.clipboard_enabled = Gtk.Switch()
        self.clipboard_enabled.connect('notify::active', self.clipboard_changed)
        option('edit-paste', '共享文本剪贴板', self.clipboard_enabled, '允许已授权控制端读写剪贴板。中文输入使用粘贴并替换剪贴板。')
        self.access_button = Gtk.Button(label='管理权限', name='quick', width_request=108)
        self.access_button.connect('clicked', self.configure)
        option('changes-prevent', '远程访问设置', self.access_button, '管理可信设备和长期密码。进入后会结束当前邀请或被控连接。')
        audio = Gtk.Button(label='声音设置', name='quick', width_request=108)
        audio.connect('clicked', lambda _: audio_settings.edit(self))
        option('audio-volume-high', '远程声音', audio, '选择允许共享的输出设备，并为显示器绑定音源。')
        update = Gtk.Button(label='检查更新', name='quick', width_request=108)
        update.set_tooltip_text('从 GitHub 检查新版本，不中断远程连接')
        update.connect('clicked', self.check_update)
        self.version_detail = option('view-refresh', '软件更新', update, '当前版本 ' + updates.CURRENT)
        self.preferences_notice = Gtk.Label(name='danger', xalign=0, wrap=True)
        page.add(self.preferences_notice)

    def refresh_appearance(self):
        self.theme_picker.refresh()
        try:
            self.brand.set_from_pixbuf(self.appearance.icon(28))
            icon = self.appearance.icon(128)
            Gtk.Window.set_default_icon(icon)
            self.window.set_icon(icon)
        except (OSError, GLib.Error):
            self.brand.set_from_icon_name('computer-symbolic', Gtk.IconSize.LARGE_TOOLBAR)
            Gtk.Window.set_default_icon_name('mini-remote')
            self.window.set_icon_name('mini-remote')
        self.refresh_tray_icon()

    def refresh_tray_icon(self):
        live = self.peer_ip is not None
        name = 'mini-remote-live' if live else 'mini-remote'
        try:
            self.tray.set_from_pixbuf(self.appearance.icon(self.tray.get_size() or 24, live))
            if self.fallback:
                name = self.appearance.indicator_icon(live)
        except (OSError, GLib.Error):
            self.tray.set_from_icon_name(name)
        if self.fallback:
            self.fallback.set_icon_full(name, self.item.get_label())

    def copy_button(self, label, read, optional=False):
        button = Gtk.Button(tooltip_text=label, no_show_all=optional, valign=Gtk.Align.CENTER)
        button.get_accessible().set_name(label)
        icon = appearance.symbol('edit-copy')
        button.add(icon)
        icon.show()
        timer = None

        def restore():
            nonlocal timer
            timer = None
            icon.set_from_icon_name('edit-copy-symbolic', Gtk.IconSize.BUTTON)
            return False

        def copy(_):
            nonlocal timer
            text = read()
            if text:
                Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(text, -1)
                icon.set_from_icon_name('object-select-symbolic', Gtk.IconSize.BUTTON)
                if timer:
                    GLib.source_remove(timer)
                timer = GLib.timeout_add(1400, restore)

        button.connect('clicked', copy)
        return button

    def make_host(self):
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16,
                      margin_top=32, margin_bottom=22, margin_start=38, margin_end=38)
        self.pages.add_named(box, 'host')
        heading = Gtk.Box(spacing=8)
        heading.add(Gtk.Label(label='允许控制本机', name='title'))
        self.local_refresh = appearance.refresh_button('刷新本机地址')
        self.local_refresh.connect('clicked', lambda _: self.update_ips())
        heading.pack_end(self.local_refresh, False, False, 0)
        box.add(heading)
        self.info = appearance.card('info', 10)
        address = Gtk.Box(spacing=8)
        address.pack_start(Gtk.Label(label=socket.gethostname(), name='machine', xalign=0,
                                     ellipsize=Pango.EllipsizeMode.END), True, True, 0)
        address.add(Gtk.Label(label='本机 IP', name='detail'))
        self.addr = Gtk.ComboBoxText()
        self.addr.get_accessible().set_name('本机 IP')
        self.local_ip = Gtk.Label(name='local', xalign=1)
        self.address_view = Gtk.Stack(homogeneous=False)
        self.address_view.add_named(self.addr, 'choose')
        self.address_view.add_named(self.local_ip, 'active')
        address.add(self.address_view)
        self.copy_ip = self.copy_button('复制本机 IP', lambda: self.listen_ip if self.child else self.addr.get_active_id())
        address.add(self.copy_ip)
        box.add(address)

        self.info_label = Gtk.Label(name='heading', xalign=0)
        self.code = Gtk.Label(name='code', xalign=0, selectable=True)
        self.detail = Gtk.Label(name='detail', xalign=0, wrap=True)
        self.copy_code = self.copy_button('复制配对码', self.current_code, optional=True)
        digits = Gtk.Box(spacing=10, height_request=46)
        self.digits = digits
        digits.set_no_show_all(True)
        self.code.show()
        digits.add(self.code)
        digits.add(self.copy_code)
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
        content.add(self.info_label)
        content.add(digits)
        content.add(self.detail)
        self.action = Gtk.Button(label='生成配对码', name='action', no_show_all=True, valign=Gtk.Align.CENTER)
        self.action.connect('clicked', self.toggle)
        self.add_peer = Gtk.Button(label='邀请更多人', name='action', no_show_all=True, valign=Gtk.Align.CENTER)
        self.add_peer.connect('clicked', self.invite_again)
        actions = Gtk.Box(spacing=8)
        actions.pack_start(content, True, True, 0)
        actions.add(self.add_peer)
        actions.add(self.action)
        self.info.add(actions)
        self.progress = Gtk.ProgressBar(no_show_all=True)
        self.info.add(self.progress)
        box.add(self.info)

        self.details = Gtk.Stack()
        box.pack_start(self.details, True, True, 0)
        help_box = Gtk.Box(spacing=10, margin_top=6, valign=Gtk.Align.START)
        shield = appearance.symbol('changes-prevent')
        shield.set_valign(Gtk.Align.START)
        help_box.add(shield)
        help_box.add(Gtk.Label(label='仅向信任的人提供配对码。\n最多 16 人可查看所有屏幕并操作键鼠。',
                               name='explanation', wrap=True, xalign=0))
        help_box.set_name('help')
        self.details.add_named(help_box, 'help')
        clients = appearance.card('clients', 6)
        clients.add(Gtk.Label(label='当前连接', name='heading', xalign=0))
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        self.connections = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.member_rows = {}
        scroll.add(self.connections)
        clients.pack_start(scroll, True, True, 0)
        self.details.add_named(clients, 'clients')
        self.hint = Gtk.Label(name='hint', xalign=0, wrap=True)
        box.add(self.hint)

    def current_code(self):
        if self.until and self.until > time.monotonic() and not self.stopping:
            return self.code.get_text().replace('-', '')
        return None

    def update_address(self):
        ip = self.listen_ip if self.child else self.addr.get_active_id()
        self.copy_ip.set_sensitive(bool(ip))
        self.local_refresh.set_sensitive(not self.child)
        single = self.child or len(self.addr.get_model()) <= 1
        self.local_ip.set_text((ip or '暂无地址') if single else '')
        self.address_view.set_visible_child_name('active' if single else 'choose')

    def select_chat(self, tab):
        if tab.get_active():
            if self.access_page is not None:
                self.finish_access()
            self.secret.set_text('')
            self.pages.set_visible_child_name('conversations')
            if self.chat.current:
                self.chat.select(self.chat.current)
            self.chat.refresh()

    def make_tab(self, rail, label, page, group):
        button = Gtk.RadioButton.new_from_widget(group)
        button.set_mode(False)
        button.get_accessible().set_name(label)
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
        arrow = 'M12 13V7m-3 3 3-3 3 3' if page == 'controller' else 'M12 7v6m-3-3 3 3 3-3'
        icon = appearance.symbol('emblem-system', 22) if page == 'settings' else Gtk.Image()
        def draw(active):
            if page == 'settings':
                return
            color = self.appearance.color('accent' if active else 'subtle')
            svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"
                fill="none" stroke="{color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                <rect x="2" y="3" width="20" height="14" rx="2"/>
                <path d="M8 21h8m-4-4v4{arrow}"/></svg>"""
            try:
                icon.set_from_pixbuf(appearance.render_svg(svg, 24))
            except GLib.Error:
                icon.set_from_icon_name('go-up-symbolic' if page == 'controller' else 'go-down-symbolic',
                                        Gtk.IconSize.LARGE_TOOLBAR)
        def switch(tab):
            draw(tab.get_active())
            if tab.get_active():
                if self.access_page is not None:
                    self.finish_access()
                self.pages.set_visible_child_name(page)
                if page == 'controller':
                    self.discover()
                else:
                    self.secret.set_text('')
        self.appearance.icon_updates.append(lambda: draw(button.get_active()))
        draw(button.get_active())
        content.pack_start(icon, False, False, 0)
        content.pack_start(Gtk.Label(label=label), False, False, 0)
        button.add(content)
        button.connect('toggled', switch)
        if page == 'settings':
            rail.pack_end(button, False, False, 0)
        else:
            rail.pack_start(button, False, False, 0)
        return button

    def make_discovery(self):
        page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=16,
                       margin_top=32, margin_start=38, margin_end=38, margin_bottom=22)
        self.pages.add_named(page, 'controller')
        page.add(Gtk.Label(label='控制其他设备', name='title', xalign=0))
        form = appearance.card('form', 9)
        entry = Gtk.Box(spacing=10)
        self.pair_index = ''
        self.selected_ip = None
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
        self.can_enroll = False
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
            self.selected_ip = None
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
        self.start_remote.set_label('下一步' if self.address_entry() else '连接')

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

    def choose_peer(self, _, device):
        self.secret.set_text('')
        self.target_ip.set_text(device['ip'])
        self.selected_ip = device['ip']
        self.can_enroll = bool(device.get('enroll_v2') and device.get('id') not in self.known)
        self.enroll_password = bool(device.get('password'))
        self.pair_index = device.get('index') or ''
        self.set_auth(bool(device.get('password')))
        if not self.password_mode and not self.pair_index:
            self.remote_hint.set_text('请先在对方的「被控」页生成一次性配对码')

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
        if self.viewer and not self.viewer.closed:
            self.viewer.window.present()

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
        if mode == 'code':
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
        if self.child:
            self.after_stop = self.connect_remote
            self.stop()
            return
        self.secret.set_text('')
        if self.enroll.get_visible() and self.enroll.get_active():
            mode = 'enroll_' + mode
            self.enroll.set_active(False)
        self.start_viewer(dict(ip=ip, mode=mode, code=value))

    def trusted_view(self, _, device):
        if self.peer_ip or self.prompt or self.until or self.stopping:
            self.remote_hint.set_text('请先结束被控连接或配对')
            return
        if self.child:
            self.after_stop = lambda: self.trusted_view(None, device)
            self.stop()
            return
        self.start_viewer(dict(ip=device['ip'], mode='trusted', id=device['id'], code=''))

    def forget_view(self, _, device):
        try:
            access_settings.helper('--forget',device['id'])
            self.discover()
        except (OSError,ValueError,subprocess.SubprocessError):
            self.remote_hint.set_text('无法清除绑定')

    def start_viewer(self, request, sid=None):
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

    def viewer_done(self, viewer, message):
        sid = next((key for key, item in self.viewers.items() if item is viewer), None)
        if sid is None:
            return False
        del self.viewers[sid]
        self.refresh_viewers()
        if message != '远程会话已结束':
            self.viewer_error = 'connection_failed'
        if self.viewers:
            self.remote_hint.set_text(f'{sid} · {message}')
            self.troubleshoot.set_visible(message != '远程会话已结束')
            self.tray_state('正在远控')
            return False
        if self.exiting:
            self.exit_app()
            return False
        self.action.set_sensitive(True)
        self.start_remote.set_label('连接')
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
        if self.selected_ip and any(d['ip'] == self.selected_ip and d.get('idle') for d in devices):
            self.target_ip.set_text('')
            self.set_auth(False)
            self.remote_hint.set_text('对方在线，未开启被控')
        self.refresh.set_sensitive(True)
        self.show_peers(devices, message)
        return False

    def show_peers(self, devices, message):
        try:
            self.known = set(access_settings.helper('--known')) if devices else set()
        except (OSError,ValueError,subprocess.SubprocessError,TypeError):
            self.known = set()
        for child in self.peers.get_children():
            child.destroy()
        self.count.set_text(str(len(devices)))
        self.count.set_visible(bool(devices))
        if not devices:
            self.peers.add(Gtk.Label(label=message, name='detail', height_request=90))
        for device in devices:
            row = Gtk.Box(name='peer', spacing=10)
            row.add(appearance.device_icon(device.get('os')))
            identity = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3, valign=Gtk.Align.CENTER)
            name = device.get('name') or '远程电脑'
            identity.add(Gtk.Label(label=name, name='heading', xalign=0, tooltip_text=name,
                                   ellipsize=Pango.EllipsizeMode.END))
            prefix = device.get('index')
            address = device['ip'] + (' · 配对码 ' + prefix + '…' if prefix else '')
            identity.add(Gtk.Label(label=address, name='detail', xalign=0))
            if device.get('idle'):
                identity.set_name('select-peer')
                row.pack_start(identity, True, True, 0)
                row.add(Gtk.Label(label='●  在线 · 未开启被控', name='online'))
            else:
                select = Gtk.Button(name='select-peer')
                select.add(identity)
                select.get_accessible().set_name('选择 ' + name + ' ' + device['ip'])
                select.connect('clicked', self.choose_peer, device)
                row.pack_start(select, True, True, 0)
                saved = device.get('id') in self.known
                trusted = saved and device.get('trusted')
                kind = '已绑定' if trusted else '待配对' if prefix else '长期密码' if device.get('password') else '仅限可信设备'
                row.add(Gtk.Label(label='●  ' + kind, name='pending' if prefix else 'online', width_chars=12, xalign=0))
                choose = Gtk.Button(label='配对' if prefix else '选择', name='quick', valign=Gtk.Align.CENTER)
                if trusted:
                    choose.set_label('连接')
                choose.connect('clicked', self.trusted_view if trusted else self.choose_peer, device)
                row.add(choose)
                if saved:
                    forget = Gtk.Button(label='忘记')
                    forget.connect('clicked',self.forget_view,device)
                    row.add(forget)
            row.add(self.copy_button('复制 IP', lambda ip=device['ip']: ip))
            self.peers.add(row)
        self.peers.show_all()

    def refresh_members(self):
        self.details.set_visible_child_name('clients' if self.members else 'help')
        for sid in self.member_rows.keys() - self.members.keys():
            self.member_rows.pop(sid)[0].destroy()
        for sid, (ip, _, start) in self.members.items():
            if sid not in self.member_rows:
                row = Gtk.Box(name='member', spacing=16)
                row.pack_start(Gtk.Label(label='●  ' + ip, name='online', xalign=0), True, True, 0)
                elapsed = Gtk.Label(name='elapsed')
                row.add(elapsed)
                stop = Gtk.Button(label='断开', name='danger')
                stop.connect('clicked', self.disconnect_peer, sid)
                row.add(stop)
                self.connections.add(row)
                row.show_all()
                self.member_rows[sid] = row, elapsed, stop
            self.member_rows[sid][1].set_text(session_bar.duration(start) if start else '连接中')

    def show_info(self, label, value, detail='', mode=None):
        style = self.info.get_style_context()
        style.remove_class('invite')
        style.remove_class('peer')
        if mode:
            style.add_class(mode)
        self.copy_code.set_visible(mode == 'invite')
        self.progress.set_visible(mode == 'invite')
        if mode == 'invite':
            self.progress.set_fraction(1)
        self.digits.set_visible(bool(value))
        self.info_label.set_text(label)
        self.code.set_text(value)
        self.detail.set_text(detail)

    def make_caption(self):
        bar = Gtk.HeaderBar(name='caption')
        bar.set_show_close_button(False)
        self.brand = Gtk.Image()
        bar.pack_start(self.brand)
        bar.pack_start(Gtk.Label(label='mini-remote', name='brand'))
        self.version_button = Gtk.Button(name='version', valign=Gtk.Align.CENTER)
        version = Gtk.Box(spacing=6)
        version.add(Gtk.Label(label='v' + updates.CURRENT))
        self.update_dot = Gtk.Box(name='update-dot', valign=Gtk.Align.CENTER, no_show_all=True)
        version.add(self.update_dot)
        self.version_button.add(version)
        self.version_button.connect('clicked', self.check_update)
        bar.pack_start(self.version_button)
        for icon, label, action in (
            ('window-close-symbolic', '关闭窗口，取消等待中的配对', self.close),
            ('window-maximize-symbolic', '最大化或还原', self.toggle_maximize),
            ('window-minimize-symbolic', '最小化到托盘，保留配对码或当前连接', self.hide_to_tray),
        ):
            if Gtk.IconTheme.get_default().has_icon(icon):
                button = Gtk.Button.new_from_icon_name(icon, Gtk.IconSize.BUTTON)
            else:
                button = Gtk.Button(label='×' if 'close' in icon else '□' if 'maximize' in icon else '−')
            button.set_relief(Gtk.ReliefStyle.NONE)
            button.get_accessible().set_name(label)
            button.set_tooltip_text(label)
            button.connect('clicked', action)
            if 'minimize' in icon:
                self.minimize_button = button
            bar.pack_end(button)
        self.palette = Gtk.Button(name='palette', tooltip_text='主题与配色')
        self.palette.get_accessible().set_name('主题与配色')
        self.palette.add(appearance.symbol('applications-graphics', 20))
        self.palette.connect('clicked', self.theme_picker.open)
        bar.pack_end(self.palette)
        self.window.set_titlebar(bar)

    def toggle_maximize(self, *_):
        if self.window.is_maximized():
            self.window.unmaximize()
        else:
            self.window.maximize()

    def update_needs_disconnect(self):
        return bool(self.viewer or self.peer_ip or self.prompt or self.until or
                    (self.child and not self.standby))

    def show_version(self):
        latest = self.newer_version
        current = '当前版本 ' + updates.CURRENT
        hint = f'可更新至 v{latest}，点击查看' if latest else '点击检查更新'
        self.version_button.set_tooltip_text(hint)
        self.version_button.get_accessible().set_name(current + '，' + hint)
        self.update_dot.set_visible(bool(latest))
        self.version_detail.set_text(current + (f' · 可更新至 {latest}' if latest else ''))

    def save_check(self):
        self.last_check = int(time.time())
        data = dict(current=updates.CURRENT, checked=self.last_check, latest=self.newer_version)
        try:
            self.check_path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
            GLib.file_set_contents(str(self.check_path), json.dumps(data).encode())
        except (OSError, GLib.Error):
            pass  # Keep the in-memory schedule even if the cache is unwritable.

    def record_release(self, release):
        self.newer_version = release.version if release else None
        self.save_check()
        self.show_version()

    def check_if_due(self):
        if self.exiting:
            return False
        if self.editing or self.background_check or 0 <= time.time() - self.last_check < updates.WEEK:
            return True
        self.save_check()
        self.background_check = pending = Future()

        def complete():
            self.background_check = None
            if not self.exiting and pending.exception() is None:
                self.record_release(pending.result())
            return False

        def worker():
            try:
                pending.set_result(updates.check())
            except Exception as error:
                pending.set_exception(error)
            GLib.idle_add(complete)

        threading.Thread(target=worker, daemon=True).start()
        return True

    def check_update(self, *_):
        if self.editing or self.exiting or self.stopping:
            return
        if self.locked:
            self.update_notice('暂时无法更新', '请先解锁桌面。')
            return

        def confirm(title, detail, button):
            dialog = access_settings.ask(self.window, title, detail, button)
            response = dialog.run()
            dialog.destroy()
            return response == Gtk.ResponseType.OK and not (self.locked or self.exiting or self.stopping)

        self.editing = True
        try:
            pending = self.background_check
            release = self.update_task('正在从 GitHub 检查更新…',
                                       lambda _: pending.result() if pending else updates.check())
            if not pending:
                self.record_release(release)
            if release is None:
                self.update_notice('已是最新版本', f'当前版本 {updates.CURRENT}')
                return
            confirm_install = self.update_needs_disconnect()
            install_info = '系统将请求管理员授权。安装成功后自动重启到托盘，取消授权会保留当前程序。'
            detail = (f'当前版本 {updates.CURRENT}。将从 GitHub 下载并校验 ARM64 安装包'
                      f'（{release.size / 1048576:.1f} MB）。\n')
            detail += '下载不会断开连接，安装前会再次确认。' if confirm_install else install_info
            if not confirm(f'发现新版本 {release.version}', detail, '下载更新' if confirm_install else '下载并安装'):
                return
            directory = Path(GLib.get_user_cache_dir()) / 'mini-remote/updates'
            path = self.update_task('正在下载并校验安装包…',
                                    lambda cancel: updates.download(release, directory, cancel))
            active = self.update_needs_disconnect()
            if active or confirm_install:
                detail = ('安装将停止配对并断开全部远程连接。\n' if active else '') + install_info
                if not confirm(f'现在安装 {release.version}？', detail, '断开并安装' if active else '立即安装'):
                    return
                if not active and self.update_needs_disconnect():
                    self.update_notice('暂未安装', '有新的远程连接，请重新确认更新。')
                    return
            if self.stopping:
                return
            # Wait for the viewer or host (including an idle listener) to exit.
            if self.viewer or self.child:
                self.after_stop = lambda: self.open_installer(release, path)
                if self.viewer:
                    self.close_viewers()
                else:
                    self.stop()
            else:
                self.open_installer(release, path)
        except InterruptedError:
            pass
        except ValueError:
            self.update_notice('更新失败', '无法从 GitHub 获取有效的更新信息或安装包。请稍后重试，当前版本未更改。')
        finally:
            self.editing = self.installing
            self.maintain()

    def open_installer(self, release, path):
        if self.locked or self.viewer or self.child or self.exiting:
            self.maintain()
            return
        self.installing = self.editing = True
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True,
                                   text=f'正在安装 mini-remote {release.version}…')
        dialog.format_secondary_text('请在系统提示中授权。安装成功后程序将自动重启到托盘。')
        dialog.set_deletable(False)
        dialog.show_all()

        def complete(error):
            dialog.destroy()
            if error is None:
                try:
                    self.stop_presence()
                    updates.restart()
                    return False
                except OSError:
                    error = '新版本已安装，但自动重启失败。请退出托盘后重新启动。'
            self.installing = self.editing = False
            self.maintain_presence()
            self.maintain()
            self.update_notice('更新未完成', f'{error}\n安装包保留在 {path}')
            return False

        def worker():
            error = None
            try:
                updates.install(release, path)
            except updates.InstallError as exc:
                error = str(exc)
            except Exception as exc:
                print(f'Update error: {exc}', file=sys.stderr)
                error = '无法完成安装，请检查系统授权服务和软件包状态。'
            GLib.idle_add(complete, error)

        threading.Thread(target=worker, daemon=True).start()

    def update_notice(self, title, message):
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True, text=title,
                                   buttons=Gtk.ButtonsType.CLOSE)
        dialog.format_secondary_text(message)
        dialog.run()
        dialog.destroy()

    def update_task(self, title, task):
        dialog = Gtk.MessageDialog(transient_for=self.window, modal=True, text=title,
                                   buttons=Gtk.ButtonsType.CANCEL)
        dialog.format_secondary_text(f'当前版本 {updates.CURRENT} · 检查和下载不会断开远程连接')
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
        self.finish_access()
        # Keep the process, pairing deadline and mDNS publication untouched.
        self.window.hide()

    def make_tray(self):
        self.menu=Gtk.Menu()
        self.item=Gtk.MenuItem(label='mini-remote · 未开启')
        self.item.set_sensitive(False)
        self.show_item=Gtk.MenuItem(label='打开配对窗口')
        self.show_item.connect('activate', self.show_window)
        self.help_item = Gtk.MenuItem(label='使用帮助')
        self.help_item.connect('activate', lambda _: self.open_help())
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
                     self.help_item, settings_item, self.pause_menu, self.auto_menu, exit_item):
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
        self.tray.connect('size-changed', lambda *_: self.refresh_tray_icon())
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
            self.refresh_tray_icon()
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
        if self.cli:
            self.cli.publish()
        self.clipboard_enabled.set_sensitive(self.clipboard_enabled.get_active() or not (self.members or self.prompt))
        self.bottom.set_visible(bool(self.viewer or self.child or text != '未开启'))
        self.access_button.set_sensitive(not self.viewer and not self.stopping)
        if self.viewer:
            self.session_info.set_text('')
            self.status.set_text(('●  仅观看' if getattr(self.viewer,'watch',False) else '●  远控中')+f' · {len(self.viewers)}')
            self.session_action.set_label('断开连接')
            self.session_action.set_sensitive(True)
            self.session_action.show()
            self.item.set_label('mini-remote · 正在远控')
            self.show_item.set_label('管理远控会话')
            self.tray.set_tooltip_text('mini-remote · 正在远控')
            return
        live = self.peer_ip is not None
        self.status.set_text('●  ' + ('常驻访问 · 等待连接' if text == '等待连接' else text))
        self.session_info.set_text('关闭主窗口后仍会保持连接' if live else '')
        active = bool(self.child) and (live or not self.standby)
        self.action.set_visible(not active)
        self.session_action.set_visible(active)
        self.session_action.set_sensitive(not self.stopping)
        end = '断开全部' if len(self.members) > 1 else '断开连接'
        self.end_item.set_label(end)
        self.session_action.set_label('停止分享' if self.watch else end if live else '停止配对')
        self.add_peer.set_visible(not self.watch and 0 < len(self.members) < 16 and self.connected_at is not None
                                  and not self.stopping and not self.until and not self.prompt)
        status_style = self.status.get_style_context()
        status_style.remove_class('waiting')
        status_style.remove_class('live')
        if self.child and not self.stopping:
            status_style.add_class('live' if self.connected_at is not None else 'waiting')
        self.update_address()
        self.update_clients(text)
        self.item.set_label('mini-remote · '+text)
        self.show_item.set_label('查看当前连接' if live else '打开配对窗口')
        self.refresh_tray_icon()
        if live:
            text += ' · ' + (self.peer_ip if len(self.members) <= 2 else f'{len(self.members)} 台设备')
        self.tray.set_tooltip_text('mini-remote · '+text+' · 双击'+self.show_item.get_label())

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

    def toggle_autostart(self, source, *_):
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
            self.chat.stop()
            self.finish_access(resume=False)
            self.close_viewers()
            self.retry = None
            self.stop()
        else:
            self.chat.start()
            self.maintain()

    def lock(self, proxy, sender, event, args):
        if event == 'Lock':
            self.locked = True
            self.chat.stop()
            self.finish_access(resume=False)
            self.close_viewers()
            self.retry = None
            self.stop()
        elif event == 'Unlock':
            self.locked = False
            self.chat.start()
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
            self.action.set_label('生成配对码')
            self.show_info('一次性配对码', '', '2 分钟内有效，仅可使用一次')
            self.tray_state('未开启')
            if self.settings.error:
                self.hint.set_text('读取访问设置失败，常驻访问已关闭。')
            elif self.settings.data.get('blocked'):
                self.hint.set_text('可在「设置 → 远程访问设置」中恢复已暂停的可信设备。')

    def pause_access(self, *_):
        self.finish_access(resume=False)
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
        if self.viewer or self.editing or self.stopping or self.exiting:
            return
        if self.child:
            self.after_stop = self.configure
            self.stop()
            return
        self.retry = None
        self.settings_tab.set_active(True)
        self.window.show_all()
        self.window.deiconify()
        self.window.present()
        self.preferences_notice.set_text('')
        try:
            self.access_page = access_settings.editor(self)
        except (OSError, ValueError, subprocess.SubprocessError):
            self.preferences_notice.set_text('无法读取访问设置，请检查网卡和程序版本。')
            self.maintain()
            return
        self.editing = True
        self.pages.add_named(self.access_page, 'access')
        self.access_page.show_all()
        self.pages.set_visible_child_name('access')

    def finish_access(self, resume=True):
        if self.access_page is None:
            return
        self.pages.set_visible_child_name('settings')
        self.access_page.destroy()
        self.access_page = None
        self.editing = False
        self.sync_access()
        if resume:
            self.maintain()

    def maintain(self):
        if self.viewer or self.exiting or self.editing or self.stopping or self.cli_stopped:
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
        binding = kind in ('bind', 'bind_code', 'bind_password')
        allow_once = kind in ('bind_code', 'bind_password')
        deadline = time.monotonic() + 45
        self.request_info = dict(id=f'r{self.session_prefix}-{request}', ip=ip)
        self.until = None
        self.add_peer.hide()
        if self.peer_ip:
            self.show_info('本机确认', '等待确认', ip)
        elif not binding:
            self.show_info('远程访问', '等待确认', ip)
        if binding:
            self.until = None
            self.show_info('可信设备申请', '等待确认', ip)
            self.tray_state('等待确认')
            method = '长期密码' if kind == 'bind_password' else '一次性配对码'
            self.hint.set_text(f'{method}已验证，请核对申请绑定的电脑。')
            title = '允许这台电脑控制本机并成为可信设备？'
            policy = ('以后每次连接仍需你确认。' if self.settings.data.get('confirm') else
                      '以后登录并解锁时，对方可直接控制本机，无需再次确认。')
            detail = (f'{names[0]}  ·  {ip}  ·  {key[:8]}\n{method}验证通过。对方可查看并操作所有显示器。'
                      f'\n允许并信任后，对方无需再输入配对码或密码。{policy}')
        else:
            title = '允许对方加入并共同控制本机？' if self.peer_ip else '允许本次远程控制？'
            source = self.settings.data.get('devices', {}).get(key, '长期密码' if key == 'password' else '一次性配对码')
            detail = f'{source}  ·  {ip}\n对方可查看并控制所有显示器。'
        dialog = access_settings.ask(self.window, title, detail, '允许并信任' if binding else '允许本次')
        if allow_once:
            dialog.add_button('仅允许本次控制', Gtk.ResponseType.APPLY)
        self.prompt = dialog

        def reply(_, response):
            if self.prompt is not dialog:
                return
            self.prompt = None
            dialog.destroy()
            if self.child is not child or self.stopping:
                return
            once = allow_once and response == Gtk.ResponseType.APPLY
            ok = (once or response == Gtk.ResponseType.OK) and time.monotonic() < deadline and self.unlocked()
            try:
                if ok and binding and not once:
                    cfg = self.settings.data
                    devices = dict(cfg.get('devices', {}))
                    blocked = set(cfg.get('blocked', []))
                    # Enabling trust for one computer must not reactivate unrelated grants.
                    if not cfg.get('trust'):
                        blocked.update(devices)
                    blocked.discard(key)
                    devices[key] = names[0]
                    interface = self.interfaces()[self.listen_ip]
                    self.settings.save(dict(cfg, devices=devices, blocked=sorted(blocked),
                                            trust=True, interface=interface))
                    self.method = key
                decision = ('TRUST' if allow_once and not once else 'YES') if ok else 'NO'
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

    def disconnect_peer(self, button, session):
        if self.stopping or session not in self.members or not self.child:
            return
        self.pause_trusted([self.members[session]])
        try:
            self.child.stdin.write(f'DISCONNECT {session}\n'.encode())
            for rows in (self.member_rows, self.bar.rows):
                if session in rows:
                    rows[session][2].set_sensitive(False)
                    rows[session][2].set_label('正在断开')
        except OSError:
            self.bar.status.set_text('断开失败，请重试')

    def disconnect(self, *_):
        self.pause_trusted(self.members.values())
        self.stop()

    def pause_trusted(self, members):
        trusted = {method for _, method, _ in members
                   if method in self.settings.data.get('devices', {})}
        if trusted:
            cfg = self.settings.data
            try:
                self.settings.save(dict(cfg, blocked=sorted(set(cfg.get('blocked', [])) | trusted)))
            except OSError:
                self.settings.error = True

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
        self.bar.set_sensitive(False)
        self.connections.set_sensitive(False)
        self.copy_code.hide()
        self.progress.hide()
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
        self.finish_access()
        self.secret.set_text('')
        # A close cancels the pending invitation. Existing sessions may be
        # managed via the tray while the window is hidden.
        if self.child and not self.peer_ip and not self.standby:
            self.stop()
        self.window.hide()
        return True

    def stop_presence(self):
        if self.presence is not None:
            # EOF also stops the helper if the GTK process dies unexpectedly.
            self.presence.stdin.close()
            try:
                self.presence.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.presence.kill()
                self.presence.wait()
            self.presence = None

    def exit_app(self,*_):
        if self.installing:
            self.window.present()
            return
        self.exiting = True
        self.chat.stop()
        self.stop_presence()
        if self.viewer:
            self.close_viewers()
            return
        if self.child:
            self.stop()
            return
        self.tray.set_visible(False)
        if self.fallback:
            self.fallback.set_status(Indicator.IndicatorStatus.PASSIVE)
        self.quit()

    def toggle(self, *_):
        if self.viewer or self.editing or self.stopping or self.peer_ip or self.prompt:
            return
        self.cli_stopped = False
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

    def clipboard_changed(self, *_):
        enabled = self.clipboard_enabled.get_active()
        if enabled and (self.members or self.prompt):
            self.clipboard_enabled.set_active(False)
            return
        self.clipboard_enabled.set_sensitive(enabled or not (self.members or self.prompt))
        if self.child and not self.stopping:
            try:
                self.child.stdin.write(b'CLIPBOARD ON\n' if enabled else b'CLIPBOARD OFF\n')
            except OSError:
                self.stop()

    def launch(self, ip, standby, watch=None):
        self.watch=watch
        self.session_prefix = os.urandom(4).hex()
        self.host_error = None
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
            if watch:
                policy=dict(remote=watch['room']['ip'],screen=watch['screen'])
            self.child = subprocess.Popen([access_settings.HOST, ip, '--watch' if watch else '--access' if standby else '--invite'],
                                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            self.child.stdin.write(json.dumps(policy).encode()+b'\n')
            if not watch and self.clipboard_enabled.get_active():
                self.child.stdin.write(b'CLIPBOARD ON\n')
        except (OSError, ValueError, subprocess.SubprocessError):
            self.watch=None
            self.host_error = 'host_failed'
            if self.child:
                self.child.kill()
                self.child.wait()
                self.child = None
            self.addr.set_sensitive(True)
            self.hint.set_text('无法启动远控，请检查安装和配置权限。')
            return
        self.show_info('远程访问', '正在启动')
        self.hint.set_text('')
        self.tray_state('正在启动')
        GLib.io_add_watch(self.child.stdout,GLib.IO_IN|GLib.IO_HUP,self.read,self.child)
        GLib.timeout_add(250,self.tick)

    def invite_again(self, *_):
        if self.watch:
            return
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
        self.refresh_members()
        label = f'{len(self.members)} 台设备'
        pending = any(not t for _, _, t in self.members.values())
        state = '正在连接' if pending else '仅观看' if self.watch else '远程控制中'
        if not self.until and not self.prompt:
            self.show_info('共享桌面', label,
                           '正在建立连接…' if pending else '', 'peer')
            self.hint.set_text('')
        if not self.watch and not self.bar.is_visible():
            self.window.hide()
        self.bar.update(self.members)
        self.tray_state(state)
        if self.connected_at:
            self.update_elapsed()

    def read(self,stream,cond,child):
        if self.child is not child:
            return False
        raw = stream.readline().decode('utf8')
        if raw.startswith('CLIP '):
            clipboard_text.host_request(self, child, raw)
            return True
        line=raw.split()
        if not line or self.stopping:
            return False
        if line[0]=='WATCH_READY' and self.watch:
            self.chat.send('ticket',self.watch['room'],id=self.watch['id'],key=line[1])
            self.show_info('仅观看','等待连接','等待对方打开画面')
        elif line[0] == 'STATS':
            _, sid, view, fps, kbps, age, codec = line
            if sid in self.members:
                self.stream_stats[sid] = dict(view=int(view), fps=int(fps), kbps=int(kbps),
                                              heartbeat_age_ms=int(age), codec=codec)
        elif line[0] == 'READY':
            self.show_info('常驻访问', '等待连接', '关闭窗口后仍可连接')
            text = ''
            if self.settings.data.get('blocked'):
                text = '部分设备已暂停，可在「设置 → 远程访问设置」中恢复。'
            self.hint.set_text(text)
            self.tray_state('等待连接')
        elif line[0] == 'APPROVE':
            self.request_access(child, line[1:])
        elif line[0]=='PAIR':
            self.until=time.monotonic()+120
            self.show_info('追加一次性配对码' if self.peer_ip else '一次性配对码',
                           line[1][:2]+'-'+line[1][2:], '剩余 02:00', 'invite')
            self.hint.set_text('' if not self.peer_ip else '仅向信任的人提供配对码。')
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
            self.stream_stats.pop(line[1], None)
            self.members.pop(line[1])
            self.show_members()
        elif line[0] in ('REJECTED', 'EXPIRED', 'INVITE_CANCELLED', 'INVITE_FAILED'):
            self.until = None
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            if self.members:
                self.show_members()
                if line[0] == 'INVITE_FAILED':
                    self.host_error = 'invite_failed'
                    self.hint.set_text('邀请失败，请检查本机网卡和端口。')
            elif self.standby:
                self.show_info('常驻访问', '等待连接', '关闭窗口后仍可连接')
                self.tray_state('等待连接')
        if self.cli and line[0]!='STATS':
            self.cli.publish()
        return True

    def update_elapsed(self):
        duration = session_bar.duration(self.connected_at)
        self.bar.update_elapsed(self.members)
        for sid, (_, _, start) in self.members.items():
            if start:
                self.member_rows[sid][1].set_text(session_bar.duration(start))
        if not self.until and not self.prompt:
            status = '正在连接' if any(not t for _, _, t in self.members.values()) else '远程控制中'
            self.client_status.set_label(f'{status} · {duration}')
            self.detail.set_text('对方可操作本机所有显示器' if status == '远程控制中' else '正在建立连接…')
            if self.watch:
                self.client_status.set_label('仅观看 · '+duration)
                self.detail.set_text('仅分享显示器 '+str(self.watch['screen']['id']))

    def tick(self):
        if self.child and self.child.poll() is not None:
            failed=not self.stopping and self.child.returncode not in (0,-signal.SIGTERM)
            if failed:
                self.host_error = 'host_failed'
            if failed and self.connected_at is not None and self.method in self.settings.data.get('devices', {}):
                self.retry = self.method
            if self.prompt:
                self.prompt.destroy()
                self.prompt = None
            self.child.stdin.close()
            self.child.stdout.close()
            self.child=None
            self.watch=None
            self.standby=False
            self.bar.clear()
            self.members.clear()
            self.stream_stats.clear()
            self.refresh_members()
            self.connections.set_sensitive(True)
            self.peer_ip=None
            self.connected_at=None
            self.until=None
            self.addr.set_sensitive(True)
            self.action.set_sensitive(True)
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
            self.progress.set_fraction(min(1, left / 120))
            if not left:
                self.copy_code.hide()
                self.code.set_text('已过期')
            self.detail.set_text(f'剩余 {left//60:02d}:{left%60:02d}')
            self.session_info.set_text('' if self.host_tab.get_active() else self.detail.get_text())
            if not left and not self.members:
                self.stop()
        return True

if __name__=='__main__':
    os.umask(0o077)
    raise SystemExit(Pairing().run(sys.argv))
