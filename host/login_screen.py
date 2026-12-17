"""Manage the LightDM service locally, and open native Windows sign-in."""
import ipaddress
import json
import subprocess
import threading

from gi.repository import GLib, Gtk

HELPER = '/usr/lib/mini-remote/login_service.py'
UNIT = 'mini-remote-login.service'
LAN = tuple(map(ipaddress.ip_network, ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16')))


def status():
    try:
        out = subprocess.check_output(
            ['/usr/bin/systemctl', 'show', UNIT, '-p', 'UnitFileState', '-p', 'ActiveState'],
            stderr=subprocess.DEVNULL, timeout=2, text=True)
    except (OSError, subprocess.SubprocessError):
        return '无法读取服务状态'
    if 'UnitFileState=enabled' in out.splitlines():
        return '已开启' if 'ActiveState=active' in out.splitlines() else '已启用，服务未运行'
    if 'ActiveState=active' in out.splitlines():
        return '正在运行，未启用自启动'
    return '已关闭' if 'UnitFileState=disabled' in out.splitlines() else '未安装服务'


def prompt(app, title, detail):
    dialog = Gtk.Dialog(title=title, transient_for=app.window, modal=True, destroy_with_parent=True)
    dialog.set_resizable(False)
    box = dialog.get_content_area()
    box.set_border_width(16)
    box.set_spacing(12)
    box.add(Gtk.Label(label=detail, max_width_chars=40, xalign=0, wrap=True))
    app.login_dialog = dialog
    dialog.connect('destroy', lambda *_: setattr(app, 'login_dialog', None))
    dialog.add_button('取消', Gtk.ResponseType.CANCEL)
    return dialog, box


def manage(app, button, notice):
    if app.locked or app.child or not app.editing:
        return
    dialog, box = prompt(app, '登录前远控 · ' + status(),
                         '重启或注销后，允许同一局域网内持有独立密码的人控制登录界面。'
                         '系统仍会验证账户，登录后本次连接断开。此设置对整台电脑生效，需管理员确认。')
    interface = Gtk.ComboBoxText()
    interface.get_accessible().set_name('登录前允许连接的网卡')
    for ip, name in app.interfaces().items():
        if any(ipaddress.ip_address(ip) in net for net in LAN):
            interface.append(name, f'{name}    {ip}')
    interface.set_active(0)
    box.add(interface)
    fields = []
    for label in ('独立远控密码，至少 12 个字符', '再次输入，请勿使用系统密码'):
        entry = Gtk.Entry(visibility=False, max_length=128, placeholder_text=label)
        entry.set_input_purpose(Gtk.InputPurpose.PASSWORD)
        entry.connect('destroy', lambda field: field.set_text(''))
        fields.append(entry)
        box.add(entry)
    error = Gtk.Label(name='danger', wrap=True, xalign=0)
    box.add(error)
    dialog.add_button('关闭并清除密码', Gtk.ResponseType.REJECT)
    dialog.add_button('开启或更换密码', Gtk.ResponseType.OK)
    dialog.show_all()
    try:
        while True:
            response = dialog.run()
            if response == Gtk.ResponseType.REJECT:
                request = dict(action='disable')
                break
            if response != Gtk.ResponseType.OK:
                return
            secret = fields[0].get_text()
            if not interface.get_active_id():
                error.set_text('请选择已连接的局域网网卡。')
            elif len(secret) < 12 or not secret.strip() or not secret.isprintable():
                error.set_text('请输入 12 至 128 个可见字符。')
            elif secret != fields[1].get_text():
                error.set_text('两次输入的密码不一致。')
            else:
                request = dict(action='enable', interface=interface.get_active_id(), secret=secret)
                break
    finally:
        dialog.destroy()
    if app.locked or app.child or not app.editing:
        return
    button.set_sensitive(False)
    notice.set_text('请完成系统管理员验证。')

    def done(message):
        if not button.in_destruction() and button.get_parent() is not None:
            button.set_sensitive(True)
            notice.set_text(message)

    def apply():
        try:
            result = subprocess.run(['/usr/bin/pkexec', HELPER, 'configure'],
                                    input=json.dumps(request, ensure_ascii=False).encode(),
                                    timeout=120, stderr=subprocess.DEVNULL)
            if result.returncode == 0:
                message = '登录前远控' + status() + '，已独立保存。'
            elif result.returncode in (126, 127):
                message = '未获得管理员授权。'
            else:
                message = '操作失败，请检查 LightDM、网卡和系统服务。'
        except (OSError, subprocess.SubprocessError):
            message = '无法完成管理员验证，请检查系统授权服务。'
        GLib.idle_add(done, message)

    threading.Thread(target=apply, daemon=True).start()


def rdp_address(value):
    ip = ipaddress.IPv4Address(value)
    data = subprocess.check_output(['/usr/sbin/ip', '-j', '-4', 'addr', 'show', 'up'], timeout=2)
    local = [entry for dev in json.loads(data) for entry in dev['addr_info']]
    if (any(ip in net for net in LAN) and all(ip != ipaddress.ip_address(a['local']) for a in local)
            and any(a['prefixlen'] and ip in ipaddress.ip_interface(
                (a['local'], a['prefixlen'])).network for a in local)):
        return str(ip)
    raise ValueError()


def windows(app):
    if app.locked or app.members or app.prompt or app.until:
        return
    dialog, box = prompt(app, '登录 Windows',
                         '通过 Remmina 连接已开启系统远程桌面的电脑。核对证书后在远程桌面客户端输入 Windows 账户。连接可能锁定对方的本地屏幕。')
    field = Gtk.Entry(max_length=15, placeholder_text='Windows 电脑的局域网 IPv4 地址')
    if app.address_entry():
        field.set_text(app.secret.get_text().strip())
    elif app.target_ip.get_visible():
        field.set_text(app.target_ip.get_text().strip())
    box.add(field)
    error = Gtk.Label(name='danger', xalign=0, wrap=True, max_width_chars=40)
    box.add(error)
    dialog.add_button('打开远程桌面', Gtk.ResponseType.OK)
    dialog.set_default_response(Gtk.ResponseType.OK)
    field.set_activates_default(True)
    dialog.show_all()
    field.grab_focus()
    try:
        while (dialog.run() == Gtk.ResponseType.OK and not app.locked
               and not app.members and not app.prompt and not app.until):
            try:
                ip = rdp_address(field.get_text().strip())
                subprocess.Popen(['/usr/bin/remmina', '-c', 'rdp://' + ip])
                return
            except ValueError:
                error.set_text('请输入同一局域网内其他电脑的 IPv4 地址。')
            except (OSError, subprocess.SubprocessError):
                error.set_text('请安装 remmina 和 remmina-plugin-rdp 后重试。')
    finally:
        dialog.destroy()
