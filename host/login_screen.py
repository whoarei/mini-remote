"""Manage the LightDM service locally."""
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


def controls(app, page, addresses):
    """Independent system settings, kept separate from the desktop draft."""
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=10)
    header = Gtk.Box(spacing=8)
    header.pack_start(Gtk.Label(label='Deepin 登录前远控', name='access-title', xalign=0), True, True, 0)
    state = Gtk.Label(label='正在检查…', name='detail', xalign=1)
    header.add(state)
    box.add(header)
    box.add(Gtk.Label(label='使用独立密码接入同网段的登录界面，登录后断开。此项需管理员授权，撤销桌面访问不会关闭它。',
                      name='detail', xalign=0, wrap=True))
    interface = Gtk.ComboBoxText()
    interface.get_accessible().set_name('登录前允许连接的网卡')
    for ip, name in addresses.items():
        if any(ipaddress.ip_address(ip) in net for net in LAN):
            interface.append(name, f'{name}    {ip}')
    interface.set_active(0)
    box.add(interface)
    fields = []
    for label in ('独立远控密码，至少 12 个字符', '再次输入，请勿使用系统密码'):
        entry = Gtk.Entry(visibility=False, max_length=128, placeholder_text=label)
        entry.set_input_purpose(Gtk.InputPurpose.PASSWORD)
        entry.connect('destroy', lambda field: field.set_text(''))
        entry.get_accessible().set_name(label)
        fields.append(entry)
        box.add(entry)
    notice = Gtk.Label(name='detail', wrap=True, xalign=0, no_show_all=True)
    notice.connect('notify::label', lambda w, *_: w.set_visible(bool(w.get_text())))
    box.add(notice)
    actions = Gtk.Box(spacing=6)
    disable = Gtk.Button(label='关闭并清除密码', name='danger')
    enable = Gtk.Button(label='开启或更换密码', name='quick')
    actions.add(disable)
    actions.pack_end(enable, False, False, 0)
    box.add(actions)

    def refresh(value):
        if app.access_page is page:
            state.set_text(value)
            actions.set_sensitive(not app.login_busy)
        return False

    actions.set_sensitive(not app.login_busy)
    threading.Thread(target=lambda: GLib.idle_add(refresh, status()), daemon=True).start()

    def submit(_, activate):
        if app.login_busy or app.locked or app.access_page is not page:
            return
        request = dict(action='disable')
        if activate:
            secret = fields[0].get_text()
            if not interface.get_active_id():
                notice.set_text('请选择已连接的局域网网卡。')
                return
            if len(secret) < 12 or not secret.strip() or not secret.isprintable():
                notice.set_text('请输入 12 至 128 个可见字符。')
                return
            if secret != fields[1].get_text():
                notice.set_text('两次输入的密码不一致。')
                return
            request = dict(action='enable', interface=interface.get_active_id(), secret=secret)
        if not app.confirm_action('更改登录前远控？',
                                  '同网段内持有独立密码的人将能控制登录界面。' if activate else '将停用系统服务并删除登录前远控密码。',
                                  '开启或更换密码' if activate else '关闭并清除密码'):
            return
        if app.locked or app.access_page is not page or not box.is_sensitive() or app.prompt:
            return
        for field in fields:
            field.set_text('')
        app.login_busy = True
        actions.set_sensitive(False)
        notice.set_text('请完成系统管理员验证。')
        threading.Thread(target=apply, args=(request,), daemon=True).start()

    def done(message, value):
        app.login_busy = False
        if app.access_page is page:
            refresh(value)
            notice.set_text(message)
        elif app.access_page:
            app.access_page.refresh_login(value)
        return False

    def apply(request):
        try:
            result = subprocess.run(['/usr/bin/pkexec', HELPER, 'configure'],
                                    input=json.dumps(request, ensure_ascii=False).encode(),
                                    timeout=120, stderr=subprocess.DEVNULL)
            if result.returncode == 0:
                message = '登录前远控设置已独立保存。'
            elif result.returncode in (126, 127):
                message = '未获得管理员授权。'
            else:
                message = '操作失败，请检查 LightDM、网卡和系统服务。'
        except (OSError, subprocess.SubprocessError):
            message = '无法完成管理员验证，请检查系统授权服务。'
        GLib.idle_add(done, message, status())

    page.refresh_login = refresh
    enable.connect('clicked', submit, True)
    disable.connect('clicked', submit, False)
    return box
