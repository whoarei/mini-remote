"""Unprivileged, single-view H.264 capture on a local X11 desktop.

mini-host starts one child per shared view after authentication. FD 0 is a
private socket pair, using the same bounded frame protocol as mini-capture.
There is no listener, display selection, command line or client-supplied
GStreamer pipeline. In particular this process never needs access to DRM.
"""
import ctypes
import os
import re
import select
import socket
import struct
import sys
import time

import gi
gi.require_version('Gst', '1.0')
gi.require_version('GstVideo', '1.0')
from gi.repository import Gio, GLib, Gst, GstVideo

HEADER = struct.Struct('<9I')
MAX_VIDEO = 8 * 1024 * 1024


def read_exact(sock, count):
    data = b''
    while len(data) < count:
        chunk = sock.recv(count-len(data))
        if not chunk:
            raise ValueError('short capture request')
        data += chunk
    return data


def request(sock):
    x, y, sw, sh, w, h, fps, mbps, flags = HEADER.unpack(read_exact(sock, HEADER.size))
    if (flags not in (0, 2) or x > 16384 or y > 16384 or sw > 16384 or sh > 8192
            or not 64 <= w <= min(sw, 3840) or not 64 <= h <= min(sh, 2160)
            or (w | h) & 1 or not 10 <= fps <= 60 or mbps not in (4, 8, 16, 30, 60)):
        raise ValueError('invalid X11 capture parameters')
    locked_session = None
    if flags:
        length = read_exact(sock, 1)[0]
        if not 1 <= length <= 64:
            raise ValueError('invalid session')
        locked_session = read_exact(sock, length).decode('ascii')
    return (x, y, sw, sh, w, h, fps, mbps), locked_session


def check_session(props, uid, display, previous, locked_session):
    sid = props.get('Id')
    if (not uid or not sid or (previous and previous != sid)
            or (locked_session and locked_session != sid)
            or props.get('User', (None,))[0] != uid
            or props.get('Seat', ('',))[0] != 'seat0'
            or props.get('Active') is not True or props.get('State') != 'active'
            or props.get('Remote') is not False or props.get('Type') != 'x11'
            or props.get('Class') not in ('user', 'greeter')
            or (props.get('Class') == 'greeter' and not locked_session)
            or not re.fullmatch(r':[0-9]{1,5}(?:\.0)?', display)
            or (props.get('Display') and props['Display'].split('.')[0] != display.split('.')[0])
            or type(props.get('LockedHint')) is not bool
            or (props['LockedHint'] and not locked_session)):
        raise ValueError('inactive or locked X11 session')
    return sid


def session_path(bus, locked):
    # The LightDM worker belongs to a system service, outside the greeter
    # scope. Resolve its locally authorized session explicitly, never by UID.
    if not locked:
        return '/org/freedesktop/login1/session/auto'
    path, = bus.call_sync('org.freedesktop.login1', '/org/freedesktop/login1',
        'org.freedesktop.login1.Manager', 'GetSession', GLib.Variant('(s)', (locked,)),
        GLib.VariantType.new('(o)'), Gio.DBusCallFlags.NO_AUTO_START, 500, None).unpack()
    return path


def authorize(bus, path, previous, locked):
    props, = bus.call_sync('org.freedesktop.login1', path,
        'org.freedesktop.DBus.Properties', 'GetAll',
        GLib.Variant('(s)', ('org.freedesktop.login1.Session',)), None,
        Gio.DBusCallFlags.NO_AUTO_START, 500, None).unpack()
    return check_session(props, os.getuid(), os.environ.get('DISPLAY', ''), previous, locked)


def verify_session(check, pause=None):
    """Never carry a cached permission through a bus outage.

    Each local query has a 500 ms deadline. A timeout stops the pipeline
    before up to two fresh checks. Explicit refusals, UID changes and
    disappearing sessions fail immediately, without a retry.
    """
    for attempt in range(3):
        try:
            return check(), attempt != 0
        except GLib.Error as error:
            if attempt == 2 or not (
                    error.matches(Gio.io_error_quark(), Gio.IOErrorEnum.TIMED_OUT)
                    or error.matches(Gio.dbus_error_quark(), Gio.DBusError.NO_REPLY)):
                raise
            if not attempt and pause:
                pause()
                print('X11 capture paused: session check timed out', file=sys.stderr, flush=True)


def source_caps(sw, sh, fps):
    return Gst.Caps.from_string(f'video/x-raw,width={sw},height={sh},framerate={fps}/1')


def pipeline(x, y, sw, sh, w, h, fps, mbps):
    # XFixes cursor shape and position already travel on the control channel.
    # Pin source geometry so a layout change cannot silently widen a crop.
    graph = Gst.parse_launch(
        f'ximagesrc use-damage=false show-pointer=false startx={x} starty={y} '
        f'endx={x+sw-1} endy={y+sh-1} ! capsfilter name=rate caps-change-mode=delayed ! '
        f'videoscale ! videoconvert ! video/x-raw,width={w},height={h},format=I420 ! '
        f'x264enc name=encoder bitrate={mbps*1000} tune=zerolatency speed-preset=ultrafast '
        f'threads=4 key-int-max={fps*2} bframes=0 byte-stream=true ! '
        'video/x-h264,stream-format=byte-stream,alignment=au,profile=constrained-baseline ! '
        'appsink name=frames sync=false max-buffers=2')
    graph.get_by_name('rate').set_property('caps', source_caps(sw, sh, fps))
    return graph


def adjust(graph, command, sw, sh, mbps):
    encoder = graph.get_by_name('encoder')
    if command == 0:
        event = GstVideo.video_event_new_upstream_force_key_unit(Gst.CLOCK_TIME_NONE, True, 0)
        if not encoder.get_static_pad('src').send_event(event):
            raise ValueError('cannot request an IDR')
    elif 10 <= command <= 60:
        graph.get_by_name('rate').set_property('caps', source_caps(sw, sh, command))
    elif command & 128 and 25 <= (command & 127) <= 100:
        encoder.set_property('bitrate', mbps * 10 * (command & 127))
    else:
        raise ValueError('invalid encoder command')


def stream(sock, params, verify):
    _, _, sw, sh, _, _, _, mbps = params
    graph = pipeline(*params)
    bus = graph.get_bus()
    frames = graph.get_by_name('frames')
    def play():
        if graph.set_state(Gst.State.PLAYING) == Gst.StateChangeReturn.FAILURE:
            raise ValueError('cannot start X11 encoder')

    def pause():
        if graph.set_state(Gst.State.NULL) == Gst.StateChangeReturn.FAILURE:
            raise ValueError('cannot stop X11 encoder')

    try:
        play()
        deadline = 0
        while True:
            if select.select([sock], [], [], 0)[0]:
                commands = sock.recv(64)
                if not commands:
                    return
                for command in commands:
                    adjust(graph, command, sw, sh, mbps)
            message = bus.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS)
            if message:
                if message.type == Gst.MessageType.ERROR:
                    error, _ = message.parse_error()
                    raise ValueError(f'{message.src.get_name()}: {error.message}')
                raise ValueError('X11 capture ended')
            sample = frames.emit('try-pull-sample', 100 * Gst.MSECOND)
            if time.monotonic() >= deadline:
                _, resumed = verify_session(verify, pause)
                deadline = time.monotonic() + .25
                if resumed:
                    # Discard any earlier sample. NULL flushed queued data;
                    # starting a new encoder supplies fresh headers and an IDR.
                    sample = None
                    play()
                    continue
            if sample is None:
                continue
            frame = sample.get_buffer()
            n = frame.get_size()
            if not 0 < n <= MAX_VIDEO:
                raise ValueError('invalid frame size')
            sock.sendall(struct.pack('<I', n) + frame.extract_dup(0, n))
    finally:
        graph.set_state(Gst.State.NULL)


def main():
    with socket.socket(fileno=0) as sock:
        sock.settimeout(2)
        params, locked = request(sock)
        bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        path, _ = verify_session(lambda: session_path(bus, locked))
        session, _ = verify_session(lambda: authorize(bus, path, None, locked))
        if not ctypes.CDLL('libX11.so.6').XInitThreads():
            raise ValueError('cannot initialize Xlib')
        Gst.init(None)
        stream(sock, params, lambda: authorize(bus, path, session, locked))


if __name__ == '__main__':
    try:
        main()
    except (BrokenPipeError, ConnectionResetError):
        pass
    except (OSError, ValueError, GLib.Error) as error:
        print(f'X11 capture failed: {error}', file=sys.stderr)
        sys.exit(1)
