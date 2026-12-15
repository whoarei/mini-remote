#!/usr/bin/python3
"""Small GTK shell. Only an explicit click opens pairing on one interface."""
import os
import json
import ipaddress
import signal
import subprocess
import time
import sys
import autostart
import gi
gi.require_version('Gtk', '3.0')
gi.require_version('AyatanaAppIndicator3', '0.1')
from gi.repository import Gtk, GLib, Gdk, Gio
from gi.repository import AyatanaAppIndicator3 as Indicator

CSS = b"""
window { background:#f3f6fb; color:#1c2e47; }
#title { font-size:21px; font-weight:bold; }
#code { padding:20px; border-radius:12px; background:#e2ecff; color:#164cbe;
        font: bold 30px monospace; }
#action { background:#235fe4; color:white; padding:10px; border:0; }
#stop { background:#b23545; color:white; padding:10px; border:0; }
#caption button { min-width:26px; min-height:26px; padding:2px; margin:3px 0; }
"""
def addresses():
    data = subprocess.check_output(['/usr/sbin/ip','-j','-4','addr','show','up'])
    lans = [ipaddress.ip_network(n) for n in ('10.0.0.0/8','172.16.0.0/12','192.168.0.0/16','169.254.0.0/16')]
    for interface in json.loads(data):
        for a in interface['addr_info']:
            if any(ipaddress.ip_address(a['local']) in net for net in lans):
                yield a['local']

class Pairing(Gtk.Application):
    def __init__(self):
        super().__init__(application_id='com.mini.Remote',
                         flags=Gio.ApplicationFlags.HANDLES_COMMAND_LINE)
        self.child = None
        self.until = None
        self.window = None
        self.syncing = False
        self.stopping = False
        self.connected = False
        self.last_tray_press = None
        self.fallback = None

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
        if not self.child:
            self.update_ips()
        self.sync_autostart()
        self.window.show_all()
        self.window.deiconify()
        self.window.present()

    def update_ips(self):
        old = self.addr.get_active_id()
        self.addr.remove_all()
        for ip in addresses():
            self.addr.append(ip, '本机地址    '+ip)
        if not old or not self.addr.set_active_id(old):
            self.addr.set_active(0)

    def prepare(self):
        if self.window is not None:
            return
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), provider, 600)
        self.window = Gtk.ApplicationWindow(application=self,title='mini-remote')
        self.window.set_icon_name('mini-remote')
        self.window.set_position(Gtk.WindowPosition.CENTER)
        self.window.set_resizable(False)
        self.window.connect('delete-event', self.close)
        self.make_caption()
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
        box.set_border_width(24)
        self.window.add(box)
        self.title = Gtk.Label(label='远程控制',name='title',xalign=0)
        self.addr = Gtk.ComboBoxText()
        self.code = Gtk.Label(label='未开启',name='code')
        self.hint = Gtk.Label(label='配对后对方可查看并操作此电脑的所有显示器。')
        self.action = Gtk.Button(label='开启远控',name='action')
        self.action.connect('clicked',self.toggle)
        self.autostart = Gtk.CheckButton(label='开机自启动（登录后驻留托盘）')
        for item in (self.title,self.addr,self.code,self.hint,self.action,self.autostart):
            box.pack_start(item,False,False,0)
        self.make_tray()
        self.sync_autostart()
        self.autostart.connect('toggled',self.toggle_autostart)
        self.auto_menu.connect('toggled',self.toggle_autostart)
        try:
            proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SYSTEM,0,None,
                'org.freedesktop.login1','/org/freedesktop/login1/session/auto',
                'org.freedesktop.login1.Session',None)
            proxy.connect('g-signal', self.lock)
            self.proxy=proxy
        except GLib.Error:
            self.proxy=None

    def make_caption(self):
        bar = Gtk.HeaderBar(title='mini-remote', name='caption')
        bar.set_show_close_button(False)
        for icon, label, action in (
            ('window-close-symbolic', '关闭窗口，取消等待中的配对', self.close),
            ('window-minimize-symbolic', '最小化到托盘，保留当前配对码', self.hide_to_tray),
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

    def hide_to_tray(self, *_):
        # Keep the process, pairing deadline and mDNS publication untouched.
        self.window.hide()

    def make_tray(self):
        self.menu=Gtk.Menu()
        self.item=Gtk.MenuItem(label='mini-remote · 未开启')
        self.item.set_sensitive(False)
        self.show_item=Gtk.MenuItem(label='打开配对窗口')
        self.show_item.connect('activate', self.show_window)
        self.end_item=Gtk.MenuItem(label='停止配对')
        self.end_item.connect('activate', lambda *_: self.stop())
        self.end_item.set_sensitive(False)
        self.auto_menu=Gtk.CheckMenuItem(label='开机自启动')
        exit_item=Gtk.MenuItem(label='退出 mini-remote')
        exit_item.connect('activate', self.exit_app)
        for item in (self.item, self.show_item, self.end_item, Gtk.SeparatorMenuItem(),
                     self.auto_menu, exit_item):
            self.menu.append(item)
        self.menu.show_all()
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

    def tray_state(self, text, live=False):
        self.item.set_label('mini-remote · '+text)
        name = 'mini-remote-live' if live else 'mini-remote'
        self.tray.set_from_icon_name(name)
        self.tray.set_tooltip_text(self.item.get_label()+' · 双击打开配对窗口')
        if self.fallback:
            self.fallback.set_icon_full(name, text)
        self.end_item.set_sensitive(bool(self.child) and not self.stopping)
        self.end_item.set_label('断开连接' if live else '停止配对')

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

    def lock(self,proxy,sender,event,args):
        if event=='Lock':
            self.stop()

    def stop(self):
        if self.child and self.child.poll() is None:
            self.stopping=True
            self.tray_state('正在停止')
            self.action.set_sensitive(False)
            self.child.terminate()
        self.code.set_text('未开启')
        self.until=None

    def close(self,*_):
        # A close cancels the pending invitation. Existing sessions may be
        # managed via the tray while the window is hidden.
        if self.child and not self.connected:
            self.stop()
        self.window.hide()
        return True

    def exit_app(self,*_):
        self.stop()
        self.tray.set_visible(False)
        if self.fallback:
            self.fallback.set_status(Indicator.IndicatorStatus.PASSIVE)
        self.quit()

    def toggle(self,*_):
        if self.child:
            self.action.set_sensitive(False)
            self.stop()
            return
        ip=self.addr.get_active_id()
        if not ip:
            self.hint.set_text('未找到局域网地址，请检查网络。')
            return
        self.addr.set_sensitive(False)
        self.action.set_name('stop')
        self.action.set_label('停止配对')
        self.hint.set_text('正在准备配对…')
        self.stopping=False
        self.child=subprocess.Popen([os.path.join(os.path.dirname(os.path.abspath(__file__)),'mini-host'),ip],
                                    stdout=subprocess.PIPE, text=True)
        self.tray_state('等待配对')
        GLib.io_add_watch(self.child.stdout,GLib.IO_IN|GLib.IO_HUP,self.read,self.child)
        GLib.timeout_add(250,self.tick)

    def read(self,stream,cond,child):
        if self.child is not child:
            return False
        line=stream.readline().strip().split()
        if not line or self.stopping:
            return False
        if line[0]=='PAIR':
            self.title.set_text('一次性配对码')
            self.code.set_text(line[1][:2]+'-'+line[1][2:])
            self.until=time.monotonic()+120
        elif line[0]=='PAIRED':
            self.until=None
            self.connected=True
            self.title.set_text('正在连接')
            self.hint.set_text('配对码已失效')
            self.code.set_text(line[1])
            self.action.set_label('断开连接')
            self.tray_state('正在连接',True)
            self.window.hide()
        elif line[0]=='CONNECTED':
            self.title.set_text('正在远程控制')
            self.tray_state('已连接',True)
            self.hint.set_text('对方可操作本机。点击下方按钮即可断开。')
        return True

    def tick(self):
        if self.child and self.child.poll() is not None:
            failed=self.child.returncode not in (0,-signal.SIGTERM)
            self.child.stdout.close()
            self.child=None
            self.connected=False
            self.until=None
            self.addr.set_sensitive(True)
            self.action.set_sensitive(True)
            self.action.set_name('action')
            self.action.set_label('重新开启')
            self.title.set_text('远程控制')
            self.code.set_text('未开启')
            self.hint.set_text('连接失败，请检查日志。' if failed else '远程控制已结束，重新连接需新码。')
            self.stopping=False
            self.tray_state('未开启')
            return False
        if self.until:
            left=max(0,int(self.until-time.monotonic()+0.99))
            self.hint.set_text(f'仅向信任的人提供此码    ·    剩余 {left//60:02d}:{left%60:02d}')
            if not left:
                self.stop()
        return True

if __name__=='__main__':
    os.umask(0o077)
    raise SystemExit(Pairing().run(sys.argv))
