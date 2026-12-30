"""Exercise the installed GStreamer plugins on an isolated virtual X screen."""
import ctypes
import os
from pathlib import Path
import re
import socket
import struct
import sys
import threading
import unittest
from unittest.mock import Mock

if '--installed' in sys.argv:
    sys.argv.remove('--installed')
    sys.path.insert(0, '/usr/lib/mini-remote')
else:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]/'host'))
import x11_capture as capture
from x11_capture import Gio, GLib, Gst


def timeout_error():
    return GLib.Error.new_literal(Gio.io_error_quark(), 'timeout', Gio.IOErrorEnum.TIMED_OUT)


class ViewerTests(unittest.TestCase):
    def test_frame_dispatch(self):
        import gi
        gi.require_version('GdkPixbuf', '2.0')
        from video_output import FrameDispatch

        context = GLib.MainContext.new()
        calls = []

        def tick():
            calls.append(threading.get_ident())
            if len(calls) == 1:
                # A second frame arrives while GTK is painting the first.
                worker = threading.Thread(target=source.wake)
                worker.start()
                worker.join(2)
            return True

        source = FrameDispatch(tick, context)
        self.addCleanup(source.destroy)
        self.assertFalse(context.pending())
        for _ in range(1000):
            source.wake()
        self.assertTrue(context.iteration(False))
        self.assertTrue(context.iteration(False))
        self.assertFalse(context.pending())
        self.assertEqual(calls, [threading.get_ident()] * 2)
        source.wake()
        source.destroy()
        source.wake()  # A worker may be finishing after the window closes.
        self.assertFalse(context.iteration(False))
        self.assertEqual(len(calls), 2)


class CaptureTests(unittest.TestCase):
    def test_pause_and_revalidate(self):
        steps = []

        def check():
            steps.append('check')
            if len(steps) < 4:
                raise timeout_error()
            return 'c2'

        self.assertEqual(capture.verify_session(check, lambda: steps.append('pause')), ('c2', True))
        self.assertEqual(steps, ['check', 'pause', 'check', 'check'])
        denied = GLib.Error.new_literal(Gio.io_error_quark(), 'denied', Gio.IOErrorEnum.PERMISSION_DENIED)
        for exception in (ValueError('locked'), denied):
            check, pause = Mock(side_effect=exception), Mock()
            with self.assertRaises(type(exception)):
                capture.verify_session(check, pause)
            check.assert_called_once()
            pause.assert_not_called()
        check, pause = Mock(side_effect=timeout_error()), Mock()
        with self.assertRaises(GLib.Error):
            capture.verify_session(check, pause)
        self.assertEqual(check.call_count, 3)
        pause.assert_called_once()
        check = Mock(side_effect=[timeout_error(), ValueError('user changed')])
        with self.assertRaises(ValueError):
            capture.verify_session(check, Mock())
        self.assertEqual(check.call_count, 2)

    def test_authentication_scope(self):
        props = dict(Id='c2', Seat=('seat0', '/'), State='active', Class='user',
                     Type='x11', Display=':0', LockedHint=False, Remote=False,
                     User=(1000, '/'), Active=True)

        def check(previous=None, locked=None, **changes):
            return capture.check_session({**props, **changes}, 1000, ':0.0', previous, locked)

        self.assertEqual(check(), 'c2')
        self.assertEqual(check(Display=''), 'c2')  # GDM Xorg
        self.assertEqual(check(locked='c2', LockedHint=True), 'c2')
        self.assertEqual(check(locked='c2', Class='greeter'), 'c2')
        for change in [dict(previous='c1'), dict(locked='c1'), dict(LockedHint=True),
                       dict(locked='c2', LockedHint=None), dict(State='closing'), dict(Remote=True),
                       dict(Class='manager'), dict(Class='greeter'), dict(Type='wayland'), dict(Display=':1'),
                       dict(User=(1001, '/')), dict(Active=False), dict(Seat=('seat1', '/'))]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                check(**change)

    def test_bounded_request(self):
        params = (10, 10, 640, 480, 320, 240, 30, 8, 0)

        def parse(header, extra=b''):
            left, right = socket.socketpair()
            with left, right:
                left.sendall(capture.HEADER.pack(*header) + extra)
                left.shutdown(socket.SHUT_WR)
                return capture.request(right)

        self.assertEqual(parse(params), (params[:-1], None))
        self.assertEqual(parse((*params[:-1], 2), b'\x02c2'), (params[:-1], 'c2'))
        for index, invalid in [(0, 0xffffffff), (2, 0), (3, 0), (4, 319), (4, 642),
                               (5, 62), (6, 61), (7, 123), (8, 1), (8, 2), (8, 4)]:
            header = list(params)
            header[index] = invalid
            with self.subTest(index=index, invalid=invalid), self.assertRaises(ValueError):
                parse(header)

    def test_video(self):
        # Refuse real desktops even if a caller forgot xvfb-run.
        display = os.environ.get('DISPLAY', '')
        self.assertRegex(display, r'^:[1-9]\d+$')
        def virtual_server(path):
            try:
                args = path.read_bytes().split(b'\0')
            except OSError:
                return False
            # Under QEMU user emulation argv[0] can be the interpreter.
            return any(os.path.basename(arg) == b'Xvfb' and following == display.encode()
                       for arg, following in zip(args, args[1:]))

        self.assertTrue(any(map(virtual_server, Path('/proc').glob('[0-9]*/cmdline'))))
        self.assertTrue(ctypes.CDLL('libX11.so.6').XInitThreads())
        Gst.init(None)
        import gi
        gi.require_version('Gtk', '3.0')
        from gi.repository import Gtk, Gdk
        screen = Gtk.Window(type=Gtk.WindowType.POPUP)
        screen.move(80, 40)
        screen.resize(640, 480)
        color = [1, 0, 0]

        def draw(_widget, cr):
            cr.set_source_rgb(*color)
            cr.paint()
            return True

        def show():
            screen.show_all()
            screen.queue_draw()
            # Wait for the frame clock to paint the requested colour.
            loop = GLib.MainLoop()
            GLib.timeout_add(55, lambda: (loop.quit(), False)[1])
            loop.run()
            while Gtk.events_pending():
                Gtk.main_iteration_do(False)
            Gdk.Display.get_default().sync()

        screen.connect_after('draw', draw)
        show()
        left, right = socket.socketpair()
        self.addCleanup(screen.destroy)
        self.addCleanup(left.close)
        left.settimeout(5)
        errors = []
        checks = []

        def verify():
            checks.append(True)
            if len(checks) == 1:
                raise timeout_error()

        def worker():
            try:
                with right:
                    capture.stream(right, (80, 40, 640, 480, 320, 240, 30, 4), verify)
            except Exception as e:
                errors.append(e)

        thread = threading.Thread(target=worker, daemon=True)
        thread.start()
        decoder = Gst.parse_launch('appsrc name=input format=time is-live=true '
            'caps=video/x-h264,stream-format=byte-stream,alignment=au ! '
            'avdec_h264 max-threads=1 ! videoconvert ! video/x-raw,format=RGB ! '
            'appsink name=decoded sync=false async=false')
        decoder.set_state(Gst.State.PLAYING)
        self.addCleanup(decoder.set_state, Gst.State.NULL)

        def next_frame():
            n, = struct.unpack('<I', capture.read_exact(left, 4))
            self.assertTrue(0 < n <= capture.MAX_VIDEO)
            data = capture.read_exact(left, n)
            units = {u[0] & 31 for u in re.split(b'\x00\x00\x01', data) if u}
            frame = Gst.Buffer.new_allocate(None, n, None)
            frame.fill(0, data)
            self.assertEqual(decoder.get_by_name('input').emit('push-buffer', frame), Gst.FlowReturn.OK)
            sample = decoder.get_by_name('decoded').emit('try-pull-sample', Gst.SECOND)
            self.assertIsNotNone(sample)
            info = sample.get_caps().get_structure(0)
            self.assertEqual((info.get_value('width'),info.get_value('height')), (320,240))
            return units, sample.get_buffer().extract_dup(3 * (120*320 + 160), 3)

        try:
            units, rgb = next_frame()
            self.assertTrue({5, 7, 8} <= units)
            self.assertTrue(rgb[0] > 210 and max(rgb[1:]) < 30, rgb)
            color[:] = [0, 1, 0]
            show()
            left.sendall(bytes([0x80 | 40, 15, 0]))
            for _ in range(16):
                units, rgb = next_frame()
                if {5, 7, 8} <= units and rgb[1] > 210:
                    break
            else:
                self.fail('No refreshed green IDR after live controls')
            for fps in (30, 60):
                left.sendall(bytes([fps, 0x80 | 100, 0]))
                self.assertTrue(any(5 in next_frame()[0] for _ in range(12)))
        finally:
            left.shutdown(socket.SHUT_WR)
            thread.join(4)
        self.assertFalse(thread.is_alive())
        self.assertEqual(errors, [])
        self.assertGreaterEqual(len(checks), 2)


if __name__ == '__main__':
    unittest.main()
