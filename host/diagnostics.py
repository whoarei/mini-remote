"""Local diagnostics. Only the Rust-generated summary may be copied."""
import subprocess
import threading
from gi.repository import Gdk, GLib, Gtk
import access_settings
from host_session import host_status


def snapshot(app):
    host = host_status(app)
    return dict(receiver=app.chat.receiver, host=host['state'], clients=len(app.viewers),
                peers=host['sessions'], paused=host['paused'], policy_readable=not app.settings.error,
                retry_seconds=app.retry_seconds())


def collect(state):
    # Called outside the GTK loop. A broken/missing helper must not block the UI.
    try:
        report = access_settings.helper('--diagnostics', state)
        if (isinstance(report, dict) and report.get('schema') == 1
                and isinstance(report.get('summary'), str)
                and isinstance(report.get('checks'), list) and isinstance(report.get('events'), list)
                and all(isinstance(c, dict) and isinstance(c.get('label'), str)
                        and isinstance(c.get('value'), str) and isinstance(c.get('warning'), bool)
                        for c in report['checks'])
                and all(isinstance(e, dict) and isinstance(e.get('age'), str)
                        and isinstance(e.get('message'), str) for e in report['events'])):
            return report
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    return None


def open_dialog(app):
    if app.diagnostics_dialog:
        app.diagnostics_dialog.present()
        return
    dialog = Gtk.Dialog(title='运行诊断', transient_for=app.window, modal=True,
                        destroy_with_parent=True)
    app.diagnostics_dialog = dialog
    dialog.set_name('diagnostics')
    dialog.set_default_size(446, 466)
    dialog.add_button('关闭', Gtk.ResponseType.CLOSE)
    copy = dialog.add_button('复制摘要', Gtk.ResponseType.APPLY)
    copy.set_name('diag-copy')
    box = dialog.get_content_area()
    box.set_border_width(16)
    box.set_spacing(12)
    top = Gtk.Box(spacing=12)
    title = Gtk.Label(xalign=0)
    title.set_markup('<big><b>运行诊断</b></big>')
    top.pack_start(title, True, True, 0)
    refresh = Gtk.Button(label='重新检查')
    top.add(refresh)
    box.add(top)
    scroll = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER)
    rows = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=9)
    scroll.add(rows)
    box.pack_start(scroll, True, True, 0)
    message = Gtk.Label(name='diag-muted', wrap=True, xalign=0)
    box.add(message)
    summary = ''

    def row(parent, label, value, warning=False):
        line = Gtk.Box(spacing=16)
        line.add(Gtk.Label(name='diag-muted',label=label, xalign=0, width_chars=11))
        detail = Gtk.Label(label=value, xalign=0 if parent is rows else 1, wrap=True)
        if warning:
            detail.get_style_context().add_class('warning')
        line.pack_start(detail, True, True, 0)
        parent.add(line)

    def display(report):
        nonlocal summary
        if app.diagnostics_dialog is not dialog:
            return False
        refresh.set_sensitive(True)
        if not report:
            message.set_text('诊断暂时不可用，请重新检查。')
            return False
        checks = Gtk.Box(name='diag-checks', orientation=Gtk.Orientation.VERTICAL, spacing=12)
        rows.add(checks)
        for check in report['checks']:
            row(checks, check['label'], check['value'], check['warning'])
        heading = Gtk.Label(xalign=0)
        heading.set_markup('<b>最近 24 小时的事件</b>')
        rows.add(heading)
        for event in report['events']:
            row(rows, event['age'], event['message'])
        if not report['events']:
            rows.add(Gtk.Label(label='暂无可用记录', xalign=0))
        rows.show_all()
        message.set_text('摘要不含设备名、IP、配对码、密码或会话内容。')
        summary = report['summary']
        copy.set_sensitive(True)
        return False

    def check(*_):
        nonlocal summary
        summary = ''
        state = snapshot(app)
        refresh.set_sensitive(False)
        copy.set_sensitive(False)
        for item in rows.get_children():
            item.destroy()
        message.set_text('正在检查本机状态…')
        threading.Thread(target=lambda: GLib.idle_add(display, collect(state)), daemon=True).start()

    def response(_, action):
        if action == Gtk.ResponseType.APPLY:
            if summary:
                Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(summary, -1)
                message.set_text('诊断摘要已复制')
        else:
            dialog.destroy()

    refresh.connect('clicked', check)
    dialog.connect('destroy', lambda _: setattr(app, 'diagnostics_dialog', None))
    dialog.connect('response', response)
    dialog.connect('key-press-event', lambda _, e: (app.open_help('faq') or True) if e.keyval == Gdk.KEY_F1 else False)
    dialog.show_all()
    check()
