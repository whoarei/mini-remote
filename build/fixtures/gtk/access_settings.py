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
from gi.repository import GLib, Gtk, Pango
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

    def policy(self):
        cfg = self.data
        return dict(keys=cfg.get('keys'), permissions=self.permissions(),
                    password=cfg.get('password') if not cfg.get('paused') else None)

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


def editor(app, addresses):
    """Edit a copy. Commit changes only after the user presses Save."""
    cfg = dict(app.settings.data)
    devices = dict(cfg.get('devices', {}))
    blocked = set(cfg.get('blocked', []))
    page = appearance.card('access-form', 10)
    page.source = app.settings.data
    page.addresses = addresses
    box = page
    page.viewer_note = Gtk.Label(label='正在控制其他设备，结束远控后可修改设置。', name='pending',
                                 xalign=0, wrap=True, no_show_all=True)
    box.add(page.viewer_note)
    interface = Gtk.ComboBoxText()
    interface.get_accessible().set_name('允许连接的网卡')
    for ip, name in addresses.items():
        interface.append(name, f'{name}    {ip}')
    if not interface.set_active_id(cfg.get('interface', '')):
        if not cfg.get('interface'):
            interface.set_active_id(addresses.get(app.addr.get_active_id(), ''))
    source = Gtk.Box(spacing=8)
    source.pack_start(Gtk.Label(label='允许连接的网卡', xalign=0), True, True, 0)
    source.add(interface)
    box.add(source)
    trust = Gtk.CheckButton(label='允许可信设备免码连接')
    trust.set_active(bool(cfg.get('trust')))
    password = Gtk.CheckButton(label='允许长期密码连接')
    password.set_active(bool(cfg.get('password')))
    entry = Gtk.Entry(visibility=False, max_length=128, width_chars=10)
    page.connect('destroy', lambda _: entry.set_text(''))
    entry.set_input_purpose(Gtk.InputPurpose.PASSWORD)
    entry.set_placeholder_text('留空保留原密码' if cfg.get('password') else '至少 6 个字符')
    row = Gtk.Box(spacing=6)
    row.pack_start(entry, True, True, 0)
    generate = Gtk.Button(label='生成密码')
    eye = Gtk.EntryIconPosition.SECONDARY

    def update_eye(visible=False):
        live = not generate.get_sensitive()
        enabled = bool(entry.get_text()) and not live
        visible = enabled and visible
        entry.set_visibility(visible)
        entry.set_icon_from_icon_name(eye, 'view-conceal-symbolic' if visible else 'view-reveal-symbolic')
        entry.set_icon_sensitive(eye, enabled)
        title = '隐藏密码' if visible else '显示密码'
        entry.set_icon_tooltip_text(eye, title if enabled else
                                    '被控或分享期间不能显示密码' if live else '只能查看本次输入或生成的密码')

    def toggle_eye(_, position, event):
        if position == eye and entry.get_icon_sensitive(eye):
            update_eye(not entry.get_visibility())

    entry.connect('icon-press', toggle_eye)
    entry.connect('changed', lambda field: update_eye(field.get_visibility()))
    update_eye()

    def random_password(*_):
        entry.set_text(''.join(secrets.choice(string.ascii_letters+string.digits) for _ in range(22)))
        update_eye(True)

    generate.connect('clicked', random_password)
    row.add(generate)
    def password_changed(toggle):
        if toggle.get_active():
            row.show()
        else:
            entry.set_text('')
            row.hide()

    password.connect('toggled', password_changed)
    row.show_all()
    row.set_no_show_all(True)
    row.set_visible(password.get_active())
    for widget in (password, row, trust,
                   Gtk.Label(label='验证通过后可直接操作所有屏幕。仅凭 IP 请求控制和新增绑定需要你确认。',
                             name='detail', xalign=0, wrap=True),
                   Gtk.Label(label='可信设备', name='heading', xalign=0)):
        box.add(widget)
    rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
    box.add(rows)
    warning = Gtk.Label(name='danger', xalign=0, wrap=True)
    warning.set_no_show_all(True)
    warning.connect('notify::label', lambda w, *_: w.set_visible(bool(w.get_text())))
    if app.settings.error:
        warning.set_text('无法读取原配置，请先撤销桌面访问再重新设置。')

    def redraw():
        for child in rows.get_children():
            child.destroy()
        if not devices:
            rows.add(Gtk.Label(label='暂无绑定。对方申请时可选择「允许并信任」。', name='detail', xalign=0, wrap=True))
        for key, name in devices.items():
            line = Gtk.Box(spacing=6)
            line.pack_start(Gtk.Label(label=f'{name[:20]} · {fingerprint(key)[:8]}', xalign=0, ellipsize=Pango.EllipsizeMode.END), True, True, 0)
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
        changed()

    def remove_device(_, key):
        devices.pop(key)
        blocked.discard(key)
        if password.get_active():
            warning.set_text('知道长期密码的人仍能连接，建议同时改密。')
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
        except (OSError, ValueError, subprocess.SubprocessError):
            warning.set_text('设置未保存，请检查配置目录权限和程序版本。')
            return
        app.save_access(page, changes, warning)

    box.add(warning)
    actions = Gtk.Box(spacing=6)
    if cfg.get('devices') or cfg.get('password') or app.settings.error:
        reset = Gtk.Button(label='撤销桌面访问', name='danger')
        reset.connect('clicked', lambda _: app.save_access(page, {}, warning, revoke=True))
        actions.add(reset)
    apply = Gtk.Button(label='保存桌面设置', name='action')
    apply.connect('clicked', save)
    actions.pack_end(apply, False, False, 0)
    cancel = Gtk.Button(label='放弃修改', no_show_all=True)
    def discard(_):
        app.clear_access()
        app.refresh_access()
    cancel.connect('clicked', discard)
    actions.pack_end(cancel, False, False, 0)
    box.add(actions)

    initial_interface = interface.get_active_id()

    def changed(*_):
        dirty = (interface.get_active_id() != initial_interface
                 or bool(entry.get_text()) or password.get_active() != bool(cfg.get('password'))
                 or trust.get_active() != bool(cfg.get('trust'))
                 or devices != cfg.get('devices', {}) or blocked != set(cfg.get('blocked', [])))
        changed_network = cfg.get('interface') and interface.get_active_id() != cfg['interface']
        apply.set_sensitive(bool((dirty or changed_network) and not app.settings.error))
        cancel.set_visible(dirty)

    for item, event in ((interface, 'changed'), (password, 'toggled'),
                        (trust, 'toggled'), (entry, 'changed')):
        item.connect(event, changed)
    redraw()
    box.add(Gtk.Separator())
    login = login_screen.controls(app, page, addresses)
    box.add(login)

    def sharing(live):
        generate.set_sensitive(not live)
        update_eye(entry.get_visibility())
        login.set_sensitive(not live)
    page.sharing = sharing
    return page
