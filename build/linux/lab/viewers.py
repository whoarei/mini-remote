"""Exercise the actual installed viewer worker at 2, 4, 8 and 16 subscribers.

The first frame for each independent profile is software decoded. Thereafter
the test counts access units rather than opening sixteen compositor windows.
"""
import json
import os
from pathlib import Path
import re
import struct
import subprocess as sp
import sys
import threading
import time

import gi
gi.require_version('Gst', '1.0')
from gi.repository import Gst

assert Path.home() == Path('/home/lab') and Path('/etc/systemd/system/lab-net.service').is_file()
assert not sp.check_output(['ip', 'route', 'list', 'default']).strip()
assert b'192.168.88.1/24' in sp.check_output(['ip','-brief','address','show','eth1'])
app = '/usr/lib/mini-remote/mini-host'
profiles = [Path.home()/f'group-{i}' for i in range(16)]
host = input()
assert re.fullmatch('[a-f0-9]{64}', host)


def prepare():
    os.umask(0o077)
    approved = []
    for profile in profiles:
        directory = profile/'mini-remote/trusted'
        directory.mkdir(parents=True)
        keys = json.loads(sp.check_output([app, '--keys'], stderr=sp.DEVNULL))
        with (directory/host).open('x') as output:
            json.dump(keys, output)
        approved.append(keys['public'])
    print(json.dumps(approved))


def decode(data, size):
    pipeline = Gst.parse_launch('appsrc name=video is-live=true format=time '
        'caps=video/x-h264,stream-format=byte-stream,alignment=au ! '
        'avdec_h264 max-threads=1 ! appsink name=frames sync=false async=false')
    try:
        pipeline.set_state(Gst.State.PLAYING)
        buf = Gst.Buffer.new_allocate(None, len(data), None)
        buf.fill(0, data)
        assert pipeline.get_by_name('video').emit('push-buffer', buf) == Gst.FlowReturn.OK
        sample = pipeline.get_by_name('frames').emit('try-pull-sample', 3 * Gst.SECOND)
        assert sample is not None
        meta = sample.get_caps().get_structure(0)
        assert (meta.get_value('width'), meta.get_value('height')) == size
    finally:
        pipeline.set_state(Gst.State.NULL)


class Viewer:
    def __init__(self, directory):
        env = dict(os.environ, HOME=str(directory), XDG_CONFIG_HOME=str(directory),
                   XDG_STATE_HOME=str(directory/'state'), XDG_DATA_HOME=str(directory/'data'))
        self.process = sp.Popen([app, '--view'], env=env, stdin=sp.PIPE, stdout=sp.PIPE,
                                stderr=sp.DEVNULL)
        self.frames = 0
        self.error = None
        self.ready = threading.Event()
        self.send(mode='trusted', ip='192.168.88.2', id=host, secret='', hevc=True)
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def send(self, **value):
        self.process.stdin.write(json.dumps(value).encode()+b'\n')
        self.process.stdin.flush()

    def read(self):
        try:
            message = None
            pipe = self.process.stdout
            while header := pipe.read(5):
                kind, size = struct.unpack('<cI', header)
                assert size <= 8 * 1024 * 1024
                data = pipe.read(size)
                assert len(data) == size
                if kind == b'E':
                    raise RuntimeError(data.decode()[:120])
                if kind == b'J':
                    payload = json.loads(data)
                    if payload['t'] == 'displays':
                        self.send(t='view', id=1, quality='smooth')
                    elif payload['t'] == 'ready':
                        assert not payload.get('hevc')
                        message = payload
                if kind == b'V':
                    if message:
                        decode(data, (message['w'], message['h']))
                        self.send(t='ack', epoch=message['epoch'])
                        message = None
                        self.ready.set()
                    self.frames += 1
        except Exception as error:
            self.error = error
        finally:
            self.ready.set()


def group():
    Gst.init(None)
    active = []
    try:
        for count in (2, 4, 8, 16):
            for directory in profiles[len(active):count]:
                viewer = Viewer(directory)
                active.append(viewer)
                assert viewer.ready.wait(18) and not viewer.error and viewer.reader.is_alive(), viewer.error
            baseline = [v.frames for v in active]
            time.sleep(2)
            for v, frames in zip(active, baseline):
                assert v.reader.is_alive() and not v.error and v.frames > frames, (v.error, frames, v.frames)
            print(count, flush=True)
            assert input() == 'continue'
    finally:
        for v in active:
            v.process.stdin.close()
        for v in active:
            try:
                v.process.wait(timeout=8)
            except sp.TimeoutExpired:
                v.process.kill()
                v.process.wait()
                raise


if __name__ == '__main__':
    prepare() if sys.argv[1:] == ['prepare'] else group()
