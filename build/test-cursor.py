"""Run with GDK_BACKEND=x11 xvfb-run -a python3 build/test-cursor.py."""
import base64
import os
from pathlib import Path
import subprocess
import sys

import gi
gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GLib, GdkPixbuf
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
from remote_view import Viewer, CURSORS

# Use a real X11 pointer on the private test display.
assert os.environ.get('GDK_BACKEND') == 'x11'
assert os.environ.get('XAUTHORITY', '').find('xvfb-run') >= 0
rgba = bytes([255, 0, 0, 128, 0, 0, 255, 255]) + bytes(4*32*32-8)
if '--serve' in sys.argv:
    # Provide a real application-owned pointer for the two-viewer lab.
    popup = Gtk.Window(type=Gtk.WindowType.POPUP)
    popup.move(0,0)
    popup.set_default_size(640,480)
    popup.show_all()
    pixbuf = GdkPixbuf.Pixbuf.new_from_bytes(GLib.Bytes.new(rgba),GdkPixbuf.Colorspace.RGB,True,8,32,32,128)
    popup.get_window().set_cursor(Gdk.Cursor.new_from_pixbuf(popup.get_display(),pixbuf,9,13))
    GLib.timeout_add(2000,Gtk.main_quit)
    Gtk.main()
    sys.exit(0)
win = Gtk.Window()
v = Viewer.__new__(Viewer)
v.area = Gtk.EventBox()
v.area.add(Gtk.DrawingArea())
win.add(v.area)
win.set_default_size(400, 300)
win.show_all()
while Gtk.events_pending():
    Gtk.main_iteration()
v.enabled = True
v.watch = False
v.control = dict(mode='owner', version=1, owner=1)
v.layout = (20, 10, 360, 280)
v.target = v.view = v.epoch = 1
v.cursor = Gtk.Image()
v.pointer = (1, 0, 0)
window = v.area.get_window()
display = window.get_display()
_, ox, oy = window.get_origin()
subprocess.run(['xdotool', 'mousemove', str(ox+120), str(oy+140)], check=True)
display.sync()
while Gtk.events_pending():
    Gtk.main_iteration()

def show(shape, bitmap=None):
    v.event(dict(t='cursor_shape', id=1, epoch=1, shape=shape, bitmap=bitmap))
    display.sync()
    assert window.get_cursor() == v.shape

for name in CURSORS:
    show(name)
    assert v.shape is not None, name

show('hidden')
assert not v.cursor.get_visible()
show('arrow', dict(w=32, h=32, x=9, y=13, rgba=base64.b64encode(rgba)))
assert v.cursor.get_visible()
assert v.cursor.get_pixbuf().get_width() == 23
assert v.cursor.get_pixbuf().get_height() == 19
assert v.hotspot == (9,13)
# At 1:1 and above the source can start well outside the window.
v.layout = (-320, -240, 1280, 960)
v.move_cursor()
assert not v.cursor.get_visible() and v.pointer is not None
v.pointer = (1, 16384, 16384)
v.move_cursor()
assert v.cursor.get_visible()
assert v.cursor.get_margin_start() == v.cursor.get_margin_top() == 0
v.pointer = (1, 65535, 65535)
v.move_cursor()
assert not v.cursor.get_visible()
v.layout = (20, 10, 360, 280)
v.pointer = (1, 0, 0)
v.move_cursor()
if '--capture' in sys.argv:
    subprocess.run(['cargo','test','--offline','--locked','-p','mini-host','--lib',
                    'xfixes_capture_gtk_cursor','--','--ignored'],check=True)
v.apply_shape(-1,10)
assert window.get_cursor() is None
v.view = 0
v.apply_shape(181,10)
assert window.get_cursor() is None
v.apply_shape(10,10)
assert window.get_cursor() == v.shape
v.event(dict(t='cursor_shape',epoch=0,shape='hidden',id=1,bitmap=None))
assert not v.shape_hidden
v.set_shape()
assert window.get_cursor() is None
win.destroy()
print('GTK cursor types, hidden, RGBA, hotspot, edge clipping, dual view and reset passed')
