#!/usr/bin/python3
"""Small GTK shell. One-time invitations and opt-in access on one LAN interface."""
import os
import json
import ipaddress
import subprocess
import threading
import time
import sys
from concurrent.futures import Future
from pathlib import Path
import user_store
import autostart
import updates
import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
gi.require_version('AyatanaAppIndicator3', '0.1')
import appearance
import access_settings
import audio_settings
from viewer_controls import ViewerControls, remote_view
import session_bar
import cli_server
from host_session import HostSession
from host_access import HostAccess
import conversation
import diagnostics
import device_name
import direct_devices
from window_state import MAIN_ZOOM, WindowState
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

class Pairing(HostAccess, HostSession, ViewerControls, Gtk.Application):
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
        self.login_dialog = None
        self.syncing = False
        self.stopping = False
        self.members = {}
        self.stream_stats = {}
        self.cli_stopped = False
        self.peer_ip = None
        self.connected_at = None
        self.exiting = False
        self.confirmation = None
        self.diagnostics_dialog = None
        self.name_dialog = None
        self.direct_dialog = None
        self.direct_editor = None
        self.listen_failures = 0
        self.listen_next = 0
        self.installing = False
        self.background_check = None
        user_store.optional("initialize")
        self.check_path = Path(GLib.get_user_cache_dir()) / 'mini-remote/update-check.json'
        self.last_check, self.newer_version = updates.read_check(self.check_path)
        self.last_tray_press = None
        self.fallback = None
        self.settings = access_settings.Settings()
        self.standby = self.editing = False
        self.proxy = self.dde_session = None
        self.lock_pending = False
        self.access_page = None
        self.after_stop = self.method = self.prompt = self.retry = None
        self.cli = None
        self.viewer_error = self.host_error = None
        self.pending_sid = None
        self.pending_view = self.pending_invite = None
        self.pending_grant = None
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

    def show_window(self, *_, tab=None):
        if self.prompt:
            self.host_tab.set_active(True)
        elif tab is not None:
            tab.set_active(True)
        elif not self.window.get_realized():
            (self.remote_tab if self.viewer else self.host_tab if self.child and not self.standby
             else self.tabs.get(self.window_state.page, self.chat_tab)).set_active(True)
        elif self.chat_tab.get_active():
            self.chat.refresh()
        elif self.remote_tab.get_active():
            self.discover()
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
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, 600)
        self.window = Gtk.ApplicationWindow(application=self,title='mini-remote',name='main')
        self.window_state = WindowState(self.window, 'main', (950, 600))
        self.appearance = appearance.Appearance(self.window_state.zoom)
        self.window.connect('key-press-event', self.help_key)
        self.theme_picker = appearance.ThemePicker(self)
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
            flags = Gio.DBusProxyFlags.GET_INVALIDATED_PROPERTIES
            proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM, flags, None,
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
                proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM, flags, None,
                    'org.freedesktop.login1', path, 'org.freedesktop.login1.Session', None)
            proxy.connect('g-signal', self.lock)
            proxy.connect('g-properties-changed', self.session_changed)
            proxy.connect('notify::g-name-owner', self.session_changed)
            self.proxy=proxy
        except GLib.Error:
            self.proxy=None
        # Deepin can report a lock through its desktop session independently
        # of logind. Never start a session manager on a non-Deepin desktop.
        try:
            self.dde_session = Gio.DBusProxy.new_for_bus_sync(
                Gio.BusType.SESSION, flags | Gio.DBusProxyFlags.DO_NOT_AUTO_START, None,
                'org.deepin.dde.SessionManager1', '/org/deepin/dde/SessionManager1',
                'org.deepin.dde.SessionManager1', None)
            self.dde_session.connect('g-properties-changed', self.session_changed)
            self.dde_session.connect('g-signal', self.dde_signal)
        except GLib.Error:
            self.dde_session = None
        self.sync_access()
        self.maintain_presence()
        GLib.timeout_add_seconds(3, self.maintain_presence)
        self.maintain()
        GLib.timeout_add_seconds(1, self.maintain)
        GLib.timeout_add_seconds(5, self.refresh_visible)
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

    def zoom_key(self, key):
        if key in (Gdk.KEY_plus, Gdk.KEY_equal, Gdk.KEY_KP_Add):
            zoom = self.window_state.zoom + MAIN_ZOOM.step
        elif key in (Gdk.KEY_minus, Gdk.KEY_KP_Subtract):
            zoom = self.window_state.zoom - MAIN_ZOOM.step
        elif key in (Gdk.KEY_0, Gdk.KEY_KP_0):
            zoom = 100
        else:
            return False
        if zoom in MAIN_ZOOM and zoom != self.window_state.zoom:
            self.window_state.zoom = self.appearance.zoom = zoom
            self.appearance.apply()
            self.window_state.schedule()
        return True

    def help_key(self, _, event):
        modifiers = event.state & Gtk.accelerator_get_default_mod_mask()
        ctrl = Gdk.ModifierType.CONTROL_MASK
        if event.keyval == Gdk.KEY_plus:
            modifiers &= ~Gdk.ModifierType.SHIFT_MASK
        if modifiers == ctrl and self.zoom_key(event.keyval):
            return True
        if modifiers == ctrl and Gdk.KEY_1 <= event.keyval <= Gdk.KEY_4:
            if not self.editing:
                page, tab = list(self.tabs.items())[event.keyval-Gdk.KEY_1]
                tab.set_active(True)
                self.remember_tab(page)
                tab.grab_focus()
            return True
        if not modifiers and event.keyval == Gdk.KEY_F5:
            if not self.editing:
                if self.chat_tab.get_active():
                    self.chat.refresh()
                elif self.remote_tab.get_active():
                    self.discover()
                elif self.host_tab.get_active():
                    self.update_ips()
                else:
                    self.sync_autostart()
            return True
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
        self.tabs = {}
        self.chat_tab = self.make_tab(rail, '设备', 'conversations', None)
        self.remote_tab = self.make_tab(rail, '连接', 'controller', self.chat_tab)
        self.host_tab = self.make_tab(rail, '本机', 'host', self.remote_tab)
        self.settings_tab = self.make_tab(rail, '设置', 'settings', self.remote_tab)
        self.help_button = Gtk.Button(tooltip_text='使用帮助 · F1 查看当前页面说明')
        self.help_button.get_accessible().set_name('使用帮助')
        help_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
        self.help_icon = appearance.symbol('help-about', 22)
        help_box.add(self.help_icon)
        help_box.add(Gtk.Label(label='帮助'))
        self.help_button.add(help_box)
        self.help_button.connect('clicked', lambda _: self.open_help())
        rail.pack_end(self.help_button, False, False, 0)
        self.make_preferences()
        self.make_discovery()
        self.make_host()
        self.chat = conversation.Conversations(self)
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
                       margin_top=20, margin_start=38, margin_end=38, margin_bottom=20)
        scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        scroll.add(page)
        self.pages.add_named(scroll, 'settings')
        heading = Gtk.Box(spacing=10)
        heading.pack_start(Gtk.Label(label='设置', name='title', xalign=0), True, True, 0)
        self.diagnose = Gtk.Button(label='运行诊断', name='diagnose', width_request=108)
        self.diagnose.connect('clicked', lambda _: diagnostics.open_dialog(self))
        direct = Gtk.Button(label='直连设备', name='diagnose')
        direct.connect('clicked', self.edit_direct)
        heading.add(direct)
        import data_panel
        data = Gtk.Button(label='数据与存储', name='diagnose')
        data.connect('clicked', lambda _: data_panel.open_panel(self))
        heading.add(data)
        heading.add(self.diagnose)
        page.add(heading)
        self.preferences = appearance.card('preferences', 0)
        page.add(self.preferences)

        def option(icon, label, widget, detail=None):
            row = Gtk.Box(name='option', spacing=14, height_request=58)
            row.add(appearance.symbol(icon, 18))
            title = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
            caption = Gtk.Box(spacing=1)
            caption.add(Gtk.Label(label=label, name='heading', xalign=0))
            topic = {'主界面外观':'tray', '设备名称':'host', '开机自启动':'tray', '命令行管理':'cli-setup',
                     '共享文本剪贴板':'share', '远程访问设置':'trust', '远程声音':'allow-sound',
                     '软件更新':'update'}[label]
            tip = Gtk.Button(name='topic', tooltip_text=label+'帮助')
            tip.add(appearance.symbol('dialog-information', 14))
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
        self.name_button = Gtk.Button(label='修改名称', name='quick', width_request=108)
        self.name_button.connect('clicked', lambda _: device_name.edit(self))
        self.name_detail = option('computer', '设备名称', self.name_button, '本机')
        self.name_detail.set_line_wrap(False)
        self.name_detail.set_ellipsize(Pango.EllipsizeMode.END)
        self.autostart = Gtk.Switch()
        option('system-run', '开机自启动', self.autostart, '登录后自动驻留托盘')
        self.cli_enabled = Gtk.Switch(active=True)
        option('utilities-terminal', '命令行管理', self.cli_enabled, '允许本机程序管理连接、截取远端画面和操作键鼠。重启后开启')
        self.clipboard_enabled = Gtk.Switch()
        self.clipboard_enabled.connect('notify::active', self.clipboard_changed)
        option('edit-paste', '共享文本剪贴板', self.clipboard_enabled, '允许已授权控制端读写剪贴板。中文输入使用粘贴并替换剪贴板。')
        self.access_button = Gtk.Button(label='管理权限', name='quick', width_request=108)
        self.access_button.connect('clicked', self.configure)
        option('changes-prevent', '远程访问设置', self.access_button, '管理可信设备和长期密码。配对或被控期间需先确认断开。')
        audio = Gtk.Button(label='管理音源', name='quick', width_request=108)
        audio.connect('clicked', lambda _: audio_settings.edit(self))
        option('audio-volume-high', '远程声音', audio, '选择允许共享的输出设备，并为显示器绑定音源。')
        update = Gtk.Button(label='检查更新', name='quick', width_request=108)
        update.set_tooltip_text('从 GitHub 检查新版本，不中断远程连接')
        update.connect('clicked', self.check_update)
        self.version_detail = option('view-refresh', '软件更新', update, '当前版本 ' + updates.CURRENT)
        self.preferences_notice = Gtk.Label(name='danger', xalign=0, wrap=True)
        page.add(self.preferences_notice)

    def edit_direct(self, *_, origin='settings', address=''):
        if self.locked or self.prompt or self.exiting:
            return
        if self.direct_dialog:
            self.direct_dialog.present()
        else:
            direct_devices.Editor(self, origin, address)

    def refresh_appearance(self):
        self.theme_picker.refresh()
        self.zoom_label.set_text(f'{self.appearance.zoom}%')
        self.zoom_label.set_visible(self.appearance.zoom != 100)
        self.help_icon.set_pixel_size(self.appearance.px(22))
        try:
            self.brand.set_from_pixbuf(self.appearance.icon(self.appearance.px(28)))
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
        self.machine = Gtk.Label(name='machine', xalign=0, ellipsize=Pango.EllipsizeMode.END)
        device_name.load(self)
        address.pack_start(self.machine, False, False, 0)
        self.edit_name = Gtk.Button(tooltip_text='修改设备名称', halign=Gtk.Align.START)
        self.edit_name.add(appearance.symbol('document-edit'))
        self.edit_name.get_accessible().set_name('修改设备名称')
        self.edit_name.connect('clicked', lambda _: device_name.edit(self))
        address.pack_start(self.edit_name, True, True, 0)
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

        access = Gtk.Box(spacing=10)
        self.access_summary = Gtk.Label(name='detail', xalign=0, wrap=True)
        access.pack_start(self.access_summary, True, True, 0)
        self.host_access_button = Gtk.Button(label='管理权限', name='quick')
        self.host_access_button.connect('clicked', self.configure)
        access.add(self.host_access_button)
        box.add(access)
        self.recovery = Gtk.Box(spacing=8)
        self.recovery_hint = Gtk.Label(name='pending', wrap=True, xalign=0)
        self.recovery.pack_start(self.recovery_hint, True, True, 0)
        self.host_retry = Gtk.Button(label='立即重试')
        self.host_retry.connect('clicked', self.retry_listener)
        self.recovery.add(self.host_retry)
        self.recovery.show_all()
        self.recovery.set_no_show_all(True)
        self.recovery.hide()
        box.add(self.recovery)

        self.details = Gtk.Stack()
        box.pack_start(self.details, True, True, 0)
        help_box = Gtk.Box(spacing=10, margin_top=6, valign=Gtk.Align.START)
        shield = appearance.symbol('changes-prevent')
        shield.set_valign(Gtk.Align.START)
        help_box.add(shield)
        help_box.add(Gtk.Label(label='持有配对码的人可直接控制本机，请仅发给信任的人。\n最多 16 人可查看所有屏幕并操作键鼠。',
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

    def remember_tab(self, page):
        if self.window_state.page != page:
            self.window_state.page = page
            self.window_state.schedule()

    def make_tab(self, rail, label, page, group):
        button = Gtk.RadioButton.new_from_widget(group) if group else Gtk.RadioButton()
        self.tabs[page] = button
        button.set_mode(False)
        button.get_accessible().set_name(label)
        content = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=5, valign=Gtk.Align.CENTER)
        paths = {
            'conversations': 'M11 16H4q-2 0-2-2V5q0-2 2-2h14q2 0 2 2v1M6 20h5m-2-4v4M15 9h6q1 0 1 1v10q0 1-1 1h-6q-1 0-1-1V10q0-1 1-1ZM18 18h.1',
            'controller': 'M10 13a5 5 0 0 0 7 0l3-3a5 5 0 1 0-7-7l-2 2M14 11a5 5 0 0 0-7 0l-3 3a5 5 0 0 0 7 7l2-2',
            'host': 'M12 2 3 6v5q0 7 9 11 9-4 9-11V6ZM8 12l3 3 5-6'
        }
        icon = appearance.symbol('emblem-system', 22) if page == 'settings' else Gtk.Image()
        def draw(active):
            if page == 'settings':
                icon.set_pixel_size(self.appearance.px(22))
                return
            color = self.appearance.color('accent' if active else 'subtle')
            svg = f"""<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"
                fill="none" stroke="{color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
                <path d="{paths[page]}"/></svg>"""
            try:
                icon.set_from_pixbuf(appearance.render_svg(svg, self.appearance.px(21)))
            except GLib.Error:
                icon.set_from_icon_name('computer-symbolic', Gtk.IconSize.LARGE_TOOLBAR)
        def switch(tab):
            draw(tab.get_active())
            if tab.get_active():
                if self.access_page is not None:
                    self.finish_access()
                self.pages.set_visible_child_name(page)
                # Ignore initial selection and changes requested by workers or CLI.
                if self.window.get_mapped() and Gtk.get_current_event() is not None:
                    self.remember_tab(page)
                if page == 'controller':
                    self.discover()
                else:
                    self.secret.set_text('')
                    if page == 'conversations':
                        if self.chat.current:
                            self.chat.select(self.chat.current)
                        self.chat.refresh()
                    elif page == 'settings':
                        self.sync_autostart()
                    elif page == 'host' and hasattr(self, 'hint'):
                        self.update_ips()
        self.appearance.icon_updates.append(lambda: draw(button.get_active()))
        draw(button.get_active())
        content.pack_start(icon, False, False, 0)
        caption = Gtk.Label(label=label)
        if page == 'conversations':
            self.chat_label = caption
        content.pack_start(caption, False, False, 0)
        button.add(content)
        button.connect('toggled', switch)
        if page == 'settings':
            rail.pack_end(button, False, False, 0)
        else:
            rail.pack_start(button, False, False, 0)
        return button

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
        icon = 'window-minimize-symbolic'
        self.minimize_button = (Gtk.Button.new_from_icon_name(icon, Gtk.IconSize.BUTTON)
                                if Gtk.IconTheme.get_default().has_icon(icon) else Gtk.Button(label='−'))
        self.minimize_button.set_relief(Gtk.ReliefStyle.NONE)
        self.minimize_button.get_accessible().set_name('最小化到托盘')
        self.minimize_button.set_tooltip_text('最小化到托盘，保留配对码或当前连接')
        self.minimize_button.connect('clicked', self.hide_to_tray)
        bar.pack_end(self.minimize_button)
        self.palette = Gtk.Button(name='palette', tooltip_text='主题与配色 · 按住 Ctrl，按 + 放大、- 缩小、0 还原')
        self.palette.get_accessible().set_name('主题与配色')
        self.palette.add(appearance.symbol('applications-graphics', 20))
        self.palette.connect('clicked', self.theme_picker.open)
        bar.pack_end(self.palette)
        self.zoom_label = Gtk.Label(name='detail', no_show_all=True)
        bar.pack_end(self.zoom_label)
        self.window.set_titlebar(bar)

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
            user_store.mirror(self.check_path)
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
                    self.window_state.flush()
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

    def close_auxiliary_dialogs(self):
        if self.direct_dialog:
            self.direct_dialog.destroy()
        if self.login_dialog:
            self.login_dialog.destroy()
        if self.diagnostics_dialog:
            self.diagnostics_dialog.destroy()
        if self.name_dialog:
            self.name_dialog.destroy()

    def hide_to_tray(self, *_):
        self.close_auxiliary_dialogs()
        self.finish_access()
        if self.password_mode:
            self.secret.set_text('')
        # Keep the process, pairing deadline and mDNS publication untouched.
        self.window.hide()

    def make_tray(self):
        self.menu=Gtk.Menu()
        self.item=Gtk.MenuItem(label='mini-remote · 未开启')
        self.item.set_sensitive(False)
        self.show_item=Gtk.MenuItem(label='打开主窗口')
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
        exit_item.connect('activate', self.request_exit)
        for item in (self.item, self.show_item, self.clients_item, self.cancel_pairing, Gtk.SeparatorMenuItem(),
                     self.help_item, settings_item, self.pause_menu, self.auto_menu, exit_item):
            self.menu.append(item)
        self.menu.show_all()
        self.update_clients('')
        # XEmbed delivers actual button presses on Deepin X11. AppIndicator
        # exposes a menu instead and does not forward primary double-clicks.
        self.tray = Gtk.StatusIcon.new_from_icon_name('mini-remote')
        self.tray.set_title('mini-remote')
        self.tray.set_tooltip_text('mini-remote · 双击打开主窗口，右键打开菜单')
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
        self.host_access_button.set_sensitive(not self.viewer and not self.stopping)
        if self.viewer:
            self.session_info.set_text('')
            self.status.set_text(('●  仅观看' if getattr(self.viewer,'watch',False) else '●  远控中')+f' · {len(self.viewers)}')
            self.session_action.set_label('断开连接')
            self.session_action.set_sensitive(True)
            self.session_action.show()
            self.item.set_label('mini-remote · 正在远控')
            self.tray.set_tooltip_text('mini-remote · 正在远控')
            return
        live = self.peer_ip is not None
        self.status.set_text('●  ' + ('常驻访问 · 等待连接' if text == '等待连接' else text))
        self.session_info.set_text('关闭主窗口后仍会保持连接' if live else '')
        active = bool(self.child) and (live or not self.standby)
        self.action.set_visible(not active)
        self.session_action.set_visible(bool(self.child))
        self.session_action.set_sensitive(not self.stopping)
        end = '断开全部' if len(self.members) > 1 else '断开连接'
        self.end_item.set_label(end)
        self.session_action.set_label('停止分享' if self.watch else end if live else '暂停访问' if self.standby else '停止配对')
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
            self.preferences_notice.set_text('无法读取开机自启动配置。')
        finally:
            self.syncing=False

    def toggle_autostart(self, source, *_):
        if self.syncing:
            return
        try:
            autostart.save(source.get_active())
        except (GLib.Error,OSError):
            self.show_window(tab=self.settings_tab)
            self.preferences_notice.set_text('无法保存开机自启动设置，请检查配置目录权限。')
        self.sync_autostart()

    interfaces = staticmethod(interfaces)

    def close(self,*_):
        self.close_auxiliary_dialogs()
        self.finish_access()
        self.secret.set_text('')
        # An invitation may still be queued behind an idle listener's shutdown.
        if self.pending_invite or self.after_stop == self.toggle:
            self.pending_invite = self.after_stop = None
        # A close cancels the pending invitation. Existing sessions may be
        # managed via the tray while the window is hidden.
        if self.child and not self.peer_ip and not self.standby and not self.stopping:
            try:
                self.child.stdin.write(b'CLOSE_WINDOW\n')
            except OSError:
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

    def confirm_action(self, title, detail, accept):
        if self.confirmation:
            self.confirmation.present()
            return False
        self.confirmation = access_settings.ask(self.window, title, detail, accept)
        try:
            return self.confirmation.run() == Gtk.ResponseType.OK
        finally:
            self.confirmation.destroy()
            self.confirmation = None

    def request_exit(self, *_):
        if self.exiting:
            return
        if not self.installing and (self.viewer or self.child or self.pending_view or self.pending_invite):
            if not self.confirm_action('确定退出 mini-remote 吗？',
                                       '退出将停止配对、远程访问和屏幕分享，并断开当前连接。', '退出'):
                return
        self.exit_app()

    def exit_app(self,*_):
        if self.installing:
            self.window.present()
            return
        self.exiting = True
        self.window_state.flush()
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

if __name__=='__main__':
    os.umask(0o077)
    raise SystemExit(Pairing().run(sys.argv))
