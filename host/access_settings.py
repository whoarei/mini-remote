"""Per-desktop-user access policy. The GTK process owns all mutations."""
import hashlib
import json
import os
from pathlib import Path
import secrets
import string
import subprocess
import time
from tempfile import NamedTemporaryFile
from gi.repository import GLib, Gtk
import appearance
import login_screen

HOST = Path(__file__).resolve().with_name('mini-host')

class DeviceHistory:
    """Keep one missed scan per page, never stale addresses or changed modes."""
    def __init__(self):
        self.previous = []
        self.stamp = 0

    def update(self, rows):
        now = time.monotonic()
        result = list(rows)
        if now - self.stamp < 15:
            for index, old in enumerate(self.previous):
                if not any(row['ip'] == old['ip'] or old.get('id') and row.get('id') == old['id']
                           for row in rows):
                    result.insert(index, dict(old, checking=True))
        self.previous = [dict(row) for row in rows]
        self.stamp = now
        return result

def fingerprint(key):
    return hashlib.sha256(key.encode()).hexdigest()[:16]


def helper(action, value=None):
    output = subprocess.check_output([HOST, action], input=json.dumps(value).encode()+b'\n',
                                     timeout=3 if action in ('--permissions','--diagnostics','--local-desktop','--needs-direct','--direct-peers',
                                                             '--suggest-device-name','--save-device-name') else 10,
                                     stderr=subprocess.DEVNULL)
    return json.loads(output)


def needs_direct(address):
    try:
        return helper('--needs-direct', address) is True
    except (OSError, ValueError, subprocess.SubprocessError):
        # The connection worker still enforces the inbound and outbound rules.
        return False


class Settings:
    def __init__(self):
        self.path = Path(GLib.get_user_config_dir()) / 'mini-remote' / 'access.json'
        self.data = {}
        self.error = False
        try:
            if self.path.exists():
                data = json.loads(self.path.read_text(encoding='utf-8'))
                if (not isinstance(data, dict) or not isinstance(data.get('devices', {}), dict)
                        or not isinstance(data.get('blocked', []), list)
                        or not all(isinstance(k, str) for k in data.get('blocked', []))
                        or not all(isinstance(n, str) for n in data.get('devices', {}).values())
                        or not all(isinstance(data.get(k, False), bool) for k in ('confirm', 'paused', 'trust'))):
                    raise ValueError()
                self.data = data
        except (ValueError, OSError):
            self.error = True

    def save(self, data):
        self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with NamedTemporaryFile(mode='w', dir=self.path.parent, encoding='utf-8',
                               delete=False) as tmp:
            try:
                json.dump(data, tmp)
                tmp.flush()
                os.fsync(tmp.fileno())
                os.replace(tmp.name, self.path)
            finally:
                Path(tmp.name).unlink(missing_ok=True)
        self.data = data
        self.error = False

    def permissions(self):
        # The shared Rust rules need no password record, private key or interface.
        return {k: self.data[k] for k in ('trust', 'paused', 'devices', 'blocked')
                if k in self.data}

    def edit(self, change, **fields):
        if self.error:
            raise ValueError('access settings unreadable')
        rules = helper('--permissions', [self.permissions(), change])
        self.save(dict(self.data, **rules, **fields))

    def policy(self, standby):
        cfg = self.data
        return dict(keys=cfg.get('keys'), permissions=self.permissions(),
                    password=cfg.get('password') if standby and not cfg.get('paused') else None)

    def enabled(self):
        cfg = self.data
        return bool(not self.error and not cfg.get('paused') and (cfg.get('password') or
                    (cfg.get('trust') and set(cfg.get('devices', {})).difference(cfg.get('blocked', [])))))


def ask(parent, message, detail, accept):
    dialog = Gtk.MessageDialog(transient_for=parent, modal=True, text=message,
                               message_type=Gtk.MessageType.QUESTION)
    dialog.format_secondary_text(detail)
    dialog.add_buttons('取消', Gtk.ResponseType.CANCEL, accept, Gtk.ResponseType.OK)
    dialog.set_default_response(Gtk.ResponseType.CANCEL)
    return dialog


def editor(app):
    """Edit a copy. Commit changes only after the user presses Save."""
    cfg = dict(app.settings.data)
    devices = dict(cfg.get('devices', {}))
    blocked = set(cfg.get('blocked', []))
    page = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14,
                   margin_top=32, margin_start=38, margin_end=38, margin_bottom=22)
    page.add(Gtk.Label(label='远程访问设置', name='title', xalign=0))
    viewport = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
    page.pack_start(viewport, True, True, 0)
    box = appearance.card('access-form', 12)
    box.set_valign(Gtk.Align.START)
    viewport.add(box)
    box.add(Gtk.Label(label='配对码验证通过后可直接控制本机。可信设备或持有长期密码的人还可连接锁屏界面。解锁仍需系统验证。',
                      name='detail', xalign=0, wrap=True))
    interface = Gtk.ComboBoxText()
    interface.get_accessible().set_name('允许连接的网卡')
    addresses = app.interfaces()
    for ip, name in addresses.items():
        interface.append(name, f'{name}    {ip}')
    if not interface.set_active_id(cfg.get('interface', '')):
        if not cfg.get('interface'):
            interface.set_active_id(addresses.get(app.addr.get_active_id(), ''))
    box.add(interface)
    trust = Gtk.CheckButton(label='允许可信设备免码连接')
    trust.set_active(bool(cfg.get('trust')))
    password = Gtk.CheckButton(label='允许长期密码连接')
    password.set_active(bool(cfg.get('password')))
    entry = Gtk.Entry(visibility=False, max_length=128)
    page.connect('destroy', lambda _: entry.set_text(''))
    entry.set_input_purpose(Gtk.InputPurpose.PASSWORD)
    entry.set_placeholder_text('留空保留原密码' if cfg.get('password') else '至少 6 个字符')
    row = Gtk.Box(spacing=6)
    row.pack_start(entry, True, True, 0)
    generate = Gtk.Button(label='生成密码')
    show = Gtk.CheckButton(label='显示')
    show.connect('toggled', lambda w: entry.set_visibility(w.get_active()))

    def random_password(*_):
        entry.set_text(''.join(secrets.choice(string.ascii_letters+string.digits) for _ in range(22)))
        show.set_active(True)

    generate.connect('clicked', random_password)
    row.add(generate)
    row.add(show)
    def password_changed(toggle):
        if toggle.get_active():
            row.show()
        else:
            show.set_active(False)
            entry.set_text('')
            row.hide()

    password.connect('toggled', password_changed)
    row.show_all()
    row.set_no_show_all(True)
    row.set_visible(password.get_active())
    for widget in (trust, password, row, Gtk.Separator(),
                   Gtk.Label(label='可信设备', name='heading', xalign=0)):
        box.add(widget)
    rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    box.add(rows)
    warning = Gtk.Label(name='danger', xalign=0, wrap=True)
    page.add(warning)

    def redraw():
        for child in rows.get_children():
            child.destroy()
        if not devices:
            rows.add(Gtk.Label(label='首次连接时，在控制端勾选「申请成为可信设备」。', name='detail', xalign=0))
        for key, name in devices.items():
            line = Gtk.Box(spacing=6)
            line.pack_start(Gtk.Label(label=f'{name[:20]} · {fingerprint(key)[:8]}', xalign=0), True, True, 0)
            if key in blocked:
                resume = Gtk.Button(label='恢复连接')
                resume.connect('clicked', lambda _, k=key: (blocked.discard(k), redraw()))
                line.add(resume)
            else:
                pause = Gtk.Button(label='暂停')
                pause.connect('clicked', lambda _, k=key: (blocked.add(k), redraw()))
                line.add(pause)
            remove = Gtk.Button(label='移除')
            remove.connect('clicked', remove_device, key)
            line.add(remove)
            rows.add(line)
        rows.show_all()

    def remove_device(_, key):
        devices.pop(key)
        blocked.discard(key)
        if password.get_active():
            warning.set_text('知道长期密码的人仍能连接，建议同时改密。')
        redraw()

    redraw()
    def save(_):
        if app.settings.error:
            warning.set_text('无法读取原配置，请先撤销桌面访问再重新设置。')
            return
        if (password.get_active() or trust.get_active()) and not interface.get_active_id():
            warning.set_text('请选择允许连接的网卡。')
            return
        changes = dict(cfg)
        try:
            if password.get_active():
                value = entry.get_text()
                if value or not cfg.get('password'):
                    if len(value) < 6 or not value.strip():
                        warning.set_text('密码至少需要 6 个字符，不能全为空格。')
                        return
                    changes['password'] = helper('--password', value)
            else:
                changes.pop('password', None)
            if (trust.get_active() or password.get_active()) and not changes.get('keys'):
                changes['keys'] = helper('--keys')
            edits = []
            for key in cfg.get('devices', {}):
                if key not in devices:
                    action = 'remove'
                elif (key in blocked) != (key in cfg.get('blocked', [])):
                    action = 'pause' if key in blocked else 'resume'
                else:
                    continue
                edits.append(dict(id=fingerprint(key), action=action))
            if edits:
                changes.update(helper('--permissions', [app.settings.permissions(), dict(op='batch', edits=edits)]))
            else:
                changes.update(devices=devices, blocked=sorted(blocked))
            changes.update(trust=trust.get_active(),
                           interface=interface.get_active_id())
            if app.access_page is not page or app.locked:
                return
            app.settings.save(changes)
        except (OSError, ValueError, subprocess.SubprocessError):
            warning.set_text('设置未保存，请检查配置目录权限和程序版本。')
            return
        app.finish_access()

    def revoke(_):
        confirm_reset = ask(app.window, '撤销桌面访问？', '删除当前用户的可信设备和长期密码。登录前远控需单独关闭。', '全部撤销')
        ok = confirm_reset.run() == Gtk.ResponseType.OK
        confirm_reset.destroy()
        if ok and app.access_page is page:
            try:
                app.settings.save({})
            except OSError:
                warning.set_text('未能撤销访问，请检查配置目录权限。')
                return
            app.finish_access()

    box.add(Gtk.Separator())
    login = Gtk.Button(label='管理登录前远控…')
    login.connect('clicked', lambda button: login_screen.manage(app, button, warning))
    box.add(login)
    box.add(Gtk.Label(label='系统服务单独保存。暂停或撤销桌面访问不会关闭登录前远控。',
                      name='detail', xalign=0, wrap=True))
    actions = Gtk.Box(spacing=12)
    reset = Gtk.Button(label='撤销桌面访问', name='danger')
    reset.connect('clicked', revoke)
    if cfg.get('devices') or cfg.get('password') or app.settings.error:
        actions.add(reset)
    apply = Gtk.Button(label='保存', name='action', width_request=96)
    apply.connect('clicked', save)
    actions.pack_end(apply, False, False, 0)
    cancel = Gtk.Button(label='取消')
    cancel.connect('clicked', lambda _: app.finish_access())
    actions.pack_end(cancel, False, False, 0)
    page.add(actions)
    return page
