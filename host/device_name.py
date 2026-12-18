"""Public device label. Discovery, validation and storage live in mini-core."""
import socket
import subprocess

from gi.repository import Gtk

import access_settings


def display(app, name):
    app.device_name = name
    for label in (app.machine, app.name_detail):
        label.set_text(name or '本机')
        label.set_tooltip_text(name)


def load(app):
    try:
        local = access_settings.helper('--local-desktop')
        app.hostname = local['hostname']
        display(app, local['name'])
    except (OSError, ValueError, subprocess.SubprocessError):
        app.hostname = socket.gethostname()
        display(app, app.hostname)


def edit(app):
    if app.locked or app.prompt:
        return
    if app.name_dialog:
        app.name_dialog.present()
        return
    dialog = Gtk.Dialog(title='设备名称', transient_for=app.window, modal=True, destroy_with_parent=True)
    app.name_dialog = dialog
    dialog.set_name('device-name')
    dialog.set_default_size(420, -1)
    dialog.add_buttons('取消', Gtk.ResponseType.CANCEL, '保存', Gtk.ResponseType.OK)
    dialog.get_widget_for_response(Gtk.ResponseType.OK).set_name('save-name')
    dialog.set_default_response(Gtk.ResponseType.OK)
    box = dialog.get_content_area()
    box.set_border_width(16)
    box.set_spacing(10)
    box.add(Gtk.Label(label='局域网内的设备可以看到此名称。留空使用系统主机名。', xalign=0, wrap=True))
    row = Gtk.Box(spacing=8)
    entry = Gtk.Entry(placeholder_text=app.hostname, max_length=32, activates_default=True)
    entry.get_accessible().set_name('设备名称')
    row.pack_start(entry, True, True, 0)
    suggest = Gtk.Button(label='随机生成', name='suggest-name', width_request=96,
                         tooltip_text='随机选一个名字，尽量避开已用过的动物')
    row.add(suggest)
    box.add(row)
    hint = Gtk.Label(label='最多 32 个字符，可用中英文、数字、单个空格和 . _ -', xalign=0, wrap=True)
    box.add(hint)
    reset = dialog.add_button('恢复主机名', Gtk.ResponseType.APPLY)
    reset.set_tooltip_text('恢复为 ' + app.hostname)
    if isinstance(reset.get_parent(), Gtk.ButtonBox):
        reset.get_parent().set_child_secondary(reset, True)
    error = Gtk.Label(name='name-error', xalign=0, wrap=True, no_show_all=True)
    box.add(error)

    def changed(*_):
        error.hide()
        reset.set_sensitive(bool(entry.get_text().strip()))

    def preview(value):
        entry.set_text(value)
        entry.grab_focus()
        entry.select_region(0, -1)

    suggestions = []

    def generate(*_):
        rows = (app.peer_snapshot[0] if app.peer_snapshot else []) + app.chat.nearby
        taken = [app.device_name, entry.get_text().strip(), *suggestions] + [r['name'] for r in rows if r.get('name')]
        try:
            name = access_settings.helper('--suggest-device-name', taken)
            suggestions.append(name)
            preview(name)
            suggest.set_label('换一个')
        except (OSError, ValueError, subprocess.SubprocessError):
            error.set_text('无法生成名称，请重试或手动输入。')
            error.show()

    def respond(_, response):
        if response == Gtk.ResponseType.APPLY:
            preview('')
            return
        if response == Gtk.ResponseType.OK:
            name = entry.get_text().strip()
            try:
                result = access_settings.helper('--save-device-name', '' if name == app.hostname else name)
            except (OSError, ValueError, subprocess.SubprocessError):
                result = {'error': '无法保存设备名称，请重试。'}
            if 'error' in result:
                error.set_text(result['error'])
                error.show()
                return
            display(app, result['name'])
            if app.cli:
                app.cli.publish()
        dialog.destroy()

    entry.connect('changed', changed)
    suggest.connect('clicked', generate)
    dialog.connect('response', respond)
    dialog.connect('destroy', lambda _: setattr(app, 'name_dialog', None))
    dialog.show_all()
    preview('' if app.device_name == app.hostname else app.device_name)
    changed()
