"""Synthetic Linux viewport, frame alignment and CLI readback, without a desktop peer."""
import base64
from pathlib import Path
import sys
import threading
import tempfile
from unittest.mock import patch

import gi
gi.require_version('Gtk', '3.0')
gi.require_version('Gdk', '3.0')
gi.require_version('Gst', '1.0')
from gi.repository import GLib, Gst, Gtk
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
from display_menu import anchored_offset, edge_step, step_zoom
from video_output import Converter, Readback, Renderer, SourceFrame, layout_for, tile
from viewer_commands import encode_frame
from remote_view import MouseGate
import user_store
from window_state import WindowState

Gst.init(None)


def geometry():
    assert step_zoom(950, 1) == step_zoom(1030, -1) == 1000
    assert step_zoom(100, -1) == 100 and step_zoom(4000, 1) == 4000
    assert edge_step(0, 500, 16) < 0 < edge_step(499, 500, 16)
    assert edge_step(250, 500, 16) == edge_step(-1, 500, 16) == 0
    for source in [(3840, 2160), (3840, 1080), (1366, 768), (640, 480)]:
        for area in [(961, 579), (321, 611), (1680, 950)]:
            for zoom in (0, 100, 333, 1000, 1850, 4000):
                for dpi in (1, 2):
                    layout = layout_for(source, area, zoom, dpi, (111, 53), True)
                    assert layout[2] % 2 == 0
                    view = tile(source, area, layout, dpi, 3)
                    assert all(x % 2 == 0 and x >= 0 for x in view.crop)
                    for i in (0, 1):
                        start, count = view.clip[i], view.clip[i+2]
                        assert 0 <= start < start + count <= view.size[i]
                        assert count == min(area[i], layout[i+2]) * dpi
                        assert view.size[i] <= count + 48
                    if zoom == 1000 and source[0] % (2*dpi) == 0:
                        assert view.sharpness == 0
    for x in (0, 33, 419, 900):
        pan = anchored_offset(-43, 1001, 4001, x)
        assert abs((x+43)/1000 - (x+pan)/4000) < .00025


def source(pattern, size):
    w, h = size
    pipe = Gst.parse_launch(f'videotestsrc num-buffers=1 {pattern} ! '
                            f'video/x-raw,format=I420,width={w},height={h} ! '
                            'appsink name=sink sync=false')
    try:
        pipe.set_state(Gst.State.PLAYING)
        sample = pipe.get_by_name('sink').emit('try-pull-sample', 3*Gst.SECOND)
        assert sample is not None
        return sample
    finally:
        pipe.set_state(Gst.State.NULL)


def images():
    size = (1366, 768)
    area = (643, 357)
    frames = [source('pattern='+p, size) for p in ('red', 'blue', 'zone-plate kx2=40 ky2=30')]
    reader = Readback(Gst)
    converter = Converter(Gst)
    try:
        a, b, pattern = [SourceFrame(s, *size, reader) for s in frames]
        fit = layout_for(size, area, 0, 1)
        for pixbuf in [True, False]:
            converter.close()
            converter.pixbuf_sink = pixbuf
            for frame in (a, b, a, b):
                result = converter.convert(frame, tile(size, area, fit, 1, 2))
                # A preroll notification must not make the second frame stale.
                c = result.get_pixels()
                assert (c[0] > c[2]) == (frame is a)
        converter.close()
        converter.pixbuf_sink = True
        outputs = [converter.convert(pattern, tile(size, area, fit, 1, level)).get_pixels()
                   for level in range(4)]
        assert len(set(outputs)) == 4
        info = dict(width=size[0], height=size[1])
        full = base64.b64decode(encode_frame(pattern, info.copy(), False)['pixels'])
        assert len(full) == size[0]*size[1]*3
        probe = base64.b64decode(encode_frame(pattern, info.copy(), True)['sample'])
        assert probe == bytes(full[((y*size[1]//36)*size[0] + x*size[0]//64)*3+c]//16
                              for y in range(36) for x in range(64) for c in range(3))
        for pan in [(0, 0), (51, 37), (7000, 7000), (201, 177)]:
            layout = layout_for(size, area, 1000, 1, pan)
            view = tile(size, area, layout, 1, 3)
            assert view.sharpness == 0
            part = converter.convert(pattern, view)
            pixels = part.get_pixels()
            for y in range(area[1]):
                start = ((y-layout[1])*size[0]-layout[0])*3
                pos = y*part.get_rowstride()
                assert pixels[pos:pos+area[0]*3] == full[start:start+area[0]*3]
    finally:
        converter.close()
        reader.close()

    changed = threading.Event()
    view = tile(size, area, fit, 1, 2)
    worker = Renderer(Gst, size, view, changed.set)
    try:
        class Sink:
            def emit(self, signal):
                return frames[0]
        for _ in range(25):
            worker.submit(Sink())
        for _ in range(26):
            assert changed.wait(3)
            changed.clear()
            output = worker.take()
            if output and output[0] == 25:
                break
        assert output and output[0] == 25
        # A resize of a static frame must not advance the input freshness clock.
        worker.resize(tile(size, area, layout, 1, 2))
        assert changed.wait(3)
        assert worker.take()[0] == 25
    finally:
        worker.close()
        worker.thread.join(3)
        assert not worker.thread.is_alive()


def save_preferences():
    # Stall the mirror while another viewer and two more edits arrive.
    # No real profile, helper process or credential store participates.
    started, resume = threading.Event(), threading.Event()
    calls = []

    def mirror(path):
        calls.append(threading.current_thread())
        started.set()
        resume.wait(3)

    with tempfile.TemporaryDirectory() as tmp, \
            patch.object(GLib, 'get_user_config_dir', return_value=tmp), \
            patch.object(user_store, 'read', lambda path: path.read_text()), \
            patch.object(user_store, 'mirror', mirror):
        a, b = Gtk.Window(), Gtk.Window()
        one = WindowState(a, 'viewer', (960, 620))
        two = WindowState(b, 'viewer', (960, 620))
        try:
            one.remember_video('a', {'sharpness': 1})
            one.flush()
            assert started.wait(2) and calls[0] is not threading.current_thread()
            two.remember_video('b', {'zoom_permille': 1500})
            two.flush()
            for level in (2, 3):
                one.remember_video('a', {'sharpness': level})
                one.flush()
            assert one.video_for('a') == {'sharpness': 3}
        finally:
            resume.set()
            a.destroy()
            b.destroy()
        assert len(calls) == 3
        window = Gtk.Window()
        restored = WindowState(window, 'viewer', (960, 620))
        assert restored.video_for('a') == {'sharpness': 3}
        assert restored.video_for('b') == {'zoom_permille': 1500}
        window.destroy()


def mouse_entry():
    gate = MouseGate()
    assert not gate.move(0, 0, 0, 300)
    assert not gate.move(70, 0, 20, 300)  # quick pass
    assert not gate.move(70, 0, 700, 300)  # stationary
    assert not gate.move(71, 0, 705, 300)  # fresh gesture
    assert not gate.move(74, 0, 805, 300)
    assert not gate.move(76, 0, 905, 300)
    assert not gate.move(82, 0, 1005, 300)  # still below 12 DIP
    assert gate.move(83, 0, 1006, 300)
    assert gate.move(81, 0, 7000, 300)
    gate = MouseGate()
    for step in range(6):
        assert gate.move(8*step, 0, step*100, 500) == (step == 5)
    gate = MouseGate()
    assert not gate.move(0, 0, 1000, -1)
    assert gate.move(0, 0, 1001, 0)
    gate.parked = (5, 5)
    assert not gate.move(5, 5, 1002, 300)
    assert gate.move(6, 5, 1003, 300)


mouse_entry()
geometry()
images()
save_preferences()
print('GTK crop, zoom, sharpness, frame pairing, latest-frame delivery and RGB probes passed')
