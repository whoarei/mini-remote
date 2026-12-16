"""Edit only the local host's output-device policy through mini-host."""
import json
import subprocess
from gi.repository import Gtk, Pango
import access_settings


class Editor(Gtk.Dialog):
    def __init__(self, parent, settings):
        super().__init__(title='远程声音设置', transient_for=parent, modal=True, destroy_with_parent=True)
        self.add_buttons('取消', Gtk.ResponseType.CANCEL, '保存', Gtk.ResponseType.OK)
        self.set_default_size(490, 410)
        body = self.get_content_area()
        body.set_border_width(16)
        body.set_spacing(12)
        cfg = settings['config']
        self.mapping = cfg['mapping'].copy()
        self.devices = {dev['id']: dev['name'] for dev in settings['devices']}
        self.default = next(iter(self.devices), None)
        self.enabled = Gtk.CheckButton(label='允许共享系统声音')
        self.enabled.set_active(cfg['enabled'])
        body.add(self.enabled)
        body.add(Gtk.Label(label='只共享勾选的输出设备。不会采集麦克风或更改应用的输出。', xalign=0,
                           wrap=True, max_width_chars=42))
        viewport = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
        body.pack_start(viewport, True, True, 0)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=9, margin_end=6)
        viewport.add(box)
        box.add(Gtk.Label(label='显示器音频映射', xalign=0))
        self.screens = {}
        for display in settings['displays']:
            screen = str(display['id'])
            title = '显示器 ' + screen + ('（主屏）' if display['primary'] else '')
            row = Gtk.Box(spacing=8)
            row.add(Gtk.Label(label=title, xalign=0, width_chars=13))
            choice = Gtk.ComboBoxText()
            cell = choice.get_cells()[0]
            cell.set_property('ellipsize', Pango.EllipsizeMode.END)
            cell.set_property('max-width-chars', 30)
            choice.get_accessible().set_name(title + '音源')
            choice.append('default', '系统默认')
            for key, name in self.devices.items():
                choice.append(key, name)
            value = self.mapping.get(screen, 'default')
            if not choice.set_active_id(value):
                choice.append(value, '原设备已离线')
                choice.set_active_id(value)
            choice.connect('changed', self.hint)
            self.screens[screen] = choice
            row.pack_start(choice, True, True, 0)
            box.add(row)
        box.add(Gtk.Separator())
        box.add(Gtk.Label(label='允许共享的输出设备', xalign=0))
        self.checks = {}
        if not self.devices:
            box.add(Gtk.Label(label='未检测到可用的输出设备', xalign=0))
        for key in dict.fromkeys([*self.devices, *cfg['allowed']]):
            label = self.devices.get(key, '已离线 · ' + key) + ('（系统默认）' if key == self.default else '')
            check = Gtk.CheckButton(label=label, tooltip_text=label)
            check.get_child().set_ellipsize(Pango.EllipsizeMode.END)
            check.get_child().set_max_width_chars(44)
            check.set_active(key in cfg['allowed'])
            check.connect('toggled', self.hint)
            self.checks[key] = check
            box.add(check)
        self.notice = Gtk.Label(xalign=0, wrap=True, max_width_chars=42)
        body.add(self.notice)
        self.enabled.connect('toggled', self.hint)
        self.hint()
        body.show_all()

    def config(self):
        mapping = self.mapping.copy()
        mapping.update({key: choice.get_active_id() for key, choice in self.screens.items()})
        return dict(enabled=self.enabled.get_active(), mapping=mapping,
                    allowed=[key for key, check in self.checks.items() if check.get_active()])

    def hint(self, *_):
        cfg = self.config()
        ids = [cfg['mapping'][i] for i in self.screens]
        devices = [self.default if key == 'default' else key for key in ids]
        if not cfg['enabled']:
            text = '声音共享已关闭。保存后生效。'
        elif any(key not in self.devices or key not in cfg['allowed'] for key in devices):
            text = '部分屏幕绑定的设备未共享或已离线，跟随这些屏幕时将暂停收听。'
        elif len(set(devices)) < len(devices):
            text = '绑定同一设备的屏幕会共享混合声音。'
        else:
            text = '跟随屏幕时，控制端将接收绑定设备播放的所有声音。'
        self.notice.set_text(text)


def edit(app):
    app.preferences_notice.set_text('')
    try:
        settings = access_settings.helper('--audio-settings')
        dialog = Editor(app.window, settings)
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError):
        app.preferences_notice.set_text('无法读取远程声音设置，请检查程序版本和系统声音服务。')
        return
    try:
        while dialog.run() == Gtk.ResponseType.OK:
            try:
                subprocess.run([access_settings.HOST, '--audio-save'], check=True, timeout=5,
                               input=json.dumps(dialog.config()).encode()+b'\n', stderr=subprocess.DEVNULL)
                return
            except (OSError, subprocess.SubprocessError):
                dialog.notice.set_text('保存失败，请检查配置目录权限或重新打开声音设置。')
    finally:
        dialog.destroy()
