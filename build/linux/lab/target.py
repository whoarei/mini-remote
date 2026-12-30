"""Visible test target in the disposable guest. No synthetic video frames."""
import json
import os
from pathlib import Path
import signal
import time
import gi
gi.require_version('Gtk', '3.0')
gi.require_version('GdkX11', '3.0')
from gi.repository import Gtk, GLib, GdkX11

assert Path('/etc/systemd/system/lab-net.service').is_file() and Path.home() == Path('/home/lab')
path = Path.home()/'test-window.json'
window = Gtk.Window(title='mini-remote X11 check')
window.set_decorated(False)
window.set_keep_above(True)
window.set_default_size(520, 340)
window.move(160, 135)
box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
window.add(box)
canvas = Gtk.DrawingArea()
canvas.set_size_request(500, 164)
button = Gtk.Button(label='Click to focus the input')
entry = Gtk.Entry()
for widget in (canvas, button, entry):
    box.pack_start(widget, True, True, 0)
clicks = 0
frame = 0


def click(*_):
    global clicks
    clicks += 1
    button.set_label(f'Clicks received   {clicks}')
    entry.grab_focus()
    update()


def update(*_):
    if not window.get_mapped():
        return
    _, x, y = window.get_window().get_origin()
    bx, by = button.translate_coordinates(window, 0, 0)
    value = dict(clicks=clicks, text=entry.get_text(), frame=frame,
                 x=x + bx + button.get_allocated_width()//2,
                 y=y + by + button.get_allocated_height()//2)
    staging = path.with_suffix('.tmp')
    staging.write_text(json.dumps(value))
    os.replace(staging, path)
    return True


def stall_display():
    # In the disposable guest only, model an X client holding a server grab
    # past the software reader deadline but below the session deadline.
    display = window.get_display()
    assert isinstance(display, GdkX11.X11Display)
    display.grab()
    try:
        display.sync()
        time.sleep(2.9)
    finally:
        display.ungrab()
        display.flush()
    return True


def draw(widget, context):
    global frame
    frame += 1
    context.set_source_rgb(.04, .15, .23)
    context.paint()
    context.set_source_rgb(.08, .84, .65)
    context.rectangle(0, 117, (time.monotonic()*160) % widget.get_allocated_width(), 32)
    context.fill()
    context.set_source_rgb(.95, .97, .99)
    context.set_font_size(32)
    context.move_to(28, 80)
    context.show_text(f'X11     {frame:07d}')
    return True


button.connect('clicked', click)
entry.connect('changed', update)
canvas.connect_after('draw', draw)
window.connect('destroy', Gtk.main_quit)
window.show_all()
window.present()
GLib.timeout_add(33, lambda: (canvas.queue_draw(), True)[1])
GLib.timeout_add(250, update)
GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, stall_display)
Gtk.main()
