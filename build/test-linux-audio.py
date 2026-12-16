"""Build and exercise the backend against an isolated PulseAudio server.

Run as a normal user with pulseaudio, pactl and g++ installed. Only two
virtual outputs are created, and no physical device modules are loaded.
With --integration, also supply LAB_BIN and LAB_FRAME as for test-dual.sh.
"""
import ctypes as c
import hashlib
import json
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import threading
import time


def exercise(lib):
    lib.mr_audio_open.restype = c.c_void_p
    buf = c.create_string_buffer(65536)
    n = lib.mr_audio_devices(buf, len(buf))
    assert n > 0
    first, name1, second, name2, end = buf.raw[:n].split(b'\0')
    assert (first, second, end) == (b'mr_test2', b'mr_test1', b'')
    assert name1 != name2
    assert not lib.mr_audio_open(b'mr_test2.monitor')  # only sink IDs are allowed
    selected = c.c_void_p(lib.mr_audio_open(first))
    other = c.c_void_p(lib.mr_audio_open(second))
    playback = c.c_void_p(lib.mr_audio_open(None))
    try:
        assert playback and selected and other
        data = (c.c_int16 * 1920)(*([400, -400] * 960))
        read = (c.c_int16 * 1920)()
        written = heard = silent = 0
        until = time.monotonic() + 6
        while time.monotonic() < until and min(heard, silent) < 40:
            for dev in (selected, other):
                r = lib.mr_audio_read(dev, read)
                assert r >= 0
                if r:
                    if dev is selected:
                        heard += int(max(read) > 30)
                    else:
                        assert not any(read)
                        silent += 1
            n = lib.mr_audio_write(playback, data)
            assert n >= 0
            written += n
            time.sleep(.003)
        assert min(heard, silent, written) >= 40, (heard, silent, written)
    finally:
        for ctx in (selected, other, playback):
            lib.mr_audio_close(ctx)
    print('Private PulseAudio playback, default and isolated monitors passed')


def verify_session(viewer, wait):
    """Called from the isolated GTK lab, inside the same test HOME as the host."""
    assert os.environ['LAB_AUDIO'] == os.environ['PULSE_SERVER']
    assert os.environ['LAB_INPUT'] == 'xvfb' and os.getuid() == 0
    assert Path.home() == Path(os.environ['MINI_CAPTURE_SOCKET']).parent
    config = dict(enabled=True, allowed=['mr_test1', 'mr_test3'], mapping={'1': 'mr_test1'})

    def save():
        subprocess.run([os.environ['LAB_BIN'], '--audio-save'], check=True,
                       input=json.dumps(config).encode() + b'\n')

    def key(name):
        return hashlib.sha256(name.encode()).hexdigest()[:32]

    save()
    source = viewer.audio.source
    wait(lambda: len(viewer.audio.devices) == 2, 4)
    names = dict(viewer.audio.devices)
    assert set(names) == {key(name) for name in config['allowed']}
    options = ['--raw', '--rate=48000', '--channels=2', '--format=s16le', '--latency-msec=20']
    peaks = []
    tone = struct.pack('<1920h', *(round(1800 * math.sin(math.pi * (i // 2) / 48)) for i in range(1920)))

    def feed():
        try:
            while play.poll() is None:
                play.stdin.write(tone)
        except (OSError, ValueError):
            pass

    def measure():
        while record.poll() is None:
            block = record.stdout.read(3840)
            if len(block) != 3840:
                break
            peaks.append(max(struct.unpack('<1920h', block)))

    def heard(expected):
        start = len(peaks)
        wait(lambda: len(peaks) >= start + 45, 5)
        assert (max(peaks[-12:]) > 100) == expected, peaks[-12:]

    play = subprocess.Popen(['pacat', '-d', 'mr_test1', *options], stdin=subprocess.PIPE)
    record = subprocess.Popen(['parec', '-d', 'mr_test2.monitor', *options], stdout=subprocess.PIPE)
    try:
        threading.Thread(target=feed, daemon=True).start()
        threading.Thread(target=measure, daemon=True).start()
        wait(lambda: any(p > 100 for p in peaks), 6)
        viewer.audio.mute.set_active(True)
        heard(False)
        viewer.audio.mute.set_active(False)
        heard(True)
        assert source.set_active_id('default')  # mr_test2 is deliberately not shared
        heard(False)
        assert source.set_active_id(key('mr_test3'))
        wait(lambda: viewer.audio.current.get_text() == names[key('mr_test3')], 4)
        heard(False)
        assert source.set_active_id(key('mr_test1'))
        heard(True)
        config['mapping']['1'] = 'mr_test3'
        save()
        heard(True)  # pinned selection survives a mapping change
        assert source.set_active_id('follow')
        heard(False)
        config['mapping']['1'] = 'mr_test1'
        save()
        heard(True)
        config['enabled'] = False
        save()
        heard(False)
        assert not viewer.audio.devices
        print('Opus playback, mute, manual source, remapping and revocation passed', flush=True)
    finally:
        for process in (play, record):
            process.terminate()
            process.wait()


def run(tmp):
    path = Path(tmp)
    library = path / 'audio.so'
    subprocess.run(['g++', '-std=c++20', '-Wall', '-Wextra', '-Werror', '-fPIC', '-shared',
                    'native/linux_audio.cpp', '-ldl', '-o', library], check=True)
    socket = path / 'pulse.sock'
    os.environ.update(HOME=tmp, XDG_CONFIG_HOME=tmp, XDG_RUNTIME_DIR=tmp,
                      PULSE_RUNTIME_PATH=str(path / 'run'), PULSE_SERVER='unix:' + str(socket))
    with subprocess.Popen(['pulseaudio', '-n', '--daemonize=no', '--exit-idle-time=-1',
                           '--use-pid-file=no', '--disable-shm=yes',
                           f'--load=module-native-protocol-unix socket={socket} auth-anonymous=true',
                           '--load=module-null-sink sink_name=mr_test1 rate=48000 channels=2',
                           '--load=module-null-sink sink_name=mr_test2 rate=48000 channels=2']) as server:
        try:
            for _ in range(100):
                if socket.exists() or server.poll() is not None:
                    break
                time.sleep(.02)
            assert server.poll() is None and socket.exists()
            subprocess.run(['pactl', 'set-default-sink', 'mr_test2'], check=True)
            exercise(c.CDLL(str(library)))
            if '--integration' in sys.argv:
                subprocess.run(['pactl', 'load-module', 'module-null-sink', 'sink_name=mr_test3',
                                'rate=48000', 'channels=2'], check=True)
                subprocess.run(['pactl', 'set-default-sink', 'mr_test2'], check=True)
                os.environ['LAB_AUDIO'] = os.environ['PULSE_SERVER']
                subprocess.run(['unshare', '-Urn', 'sh', 'build/test-dual.sh'], check=True, timeout=45)
        finally:
            server.terminate()


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as directory:
        run(directory)
