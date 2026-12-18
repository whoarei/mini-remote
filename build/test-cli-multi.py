"""Run from the repo root on Windows with an idle test instance.
LAB_CLI is the Windows mrctl executable. LAB_BIN is an absolute mini-host
path inside LAB_DISTRO. LAB_SECOND_IP selects another reachable WSL address
for concurrent routing checks. With one address, reconnect sequentially.
Both remote sessions use generated pixels on Xvfb.
"""
import ipaddress
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile
import time
import zlib


wsl = ['wsl', '-d', os.environ['LAB_DISTRO'], '--exec']
ip = json.loads(sp.check_output(wsl+['ip', '-j', '-4', 'addr', 'show', 'eth0']))[0]['addr_info'][0]['local']
assert ipaddress.IPv4Address(ip).is_private
other = os.environ.get('LAB_SECOND_IP', ip)
assert ipaddress.IPv4Address(other).is_private
fixture = r'''
set -eu
export LAB_BIN=$1 LAB_IP=$2 LAB_SINGLE_VIEW=1
export HOME=$(mktemp -d)
export MINI_CAPTURE_SOCKET=$HOME/frames.sock LAB_FRAME=$HOME/frame.h264
trap 'kill "$events" 2>/dev/null || true' EXIT
gst-launch-1.0 -q videotestsrc num-buffers=1 pattern="$3" ! video/x-raw,format=I420,width=640,height=480,framerate=30/1 ! openh264enc ! h264parse ! video/x-h264,stream-format=byte-stream,alignment=au ! filesink location="$LAB_FRAME"
stdbuf -oL xev -root -event keyboard >"$HOME/events" &
events=$!
/usr/bin/python3 build/test-linux-peer.py
grep -c 'keycode 38 ' "$HOME/events" || true
grep -c 'keycode 56 ' "$HOME/events" || true
'''


def ctl(*args, secret=None, expected=0):
    r = sp.run([os.environ['LAB_CLI'], '--json', *args], input=secret,
               encoding='utf8', capture_output=True, timeout=15)
    assert r.returncode == expected, (args, r.returncode, r.stdout[:220])
    return json.loads(r.stdout)


def wait(check):
    start = time.monotonic()
    while not check():
        assert time.monotonic()-start < 12, 'CLI state timeout'
        time.sleep(.1)


def open_view(color, address):
    p = sp.Popen(wsl+['timeout', '55', 'xvfb-run', '-a', '-s', '-screen 0 640x480x24 -nolisten tcp',
                     'bash', '-c', fixture, 'fixture', os.environ['LAB_BIN'], address, color],
                 stdout=sp.PIPE, text=True, encoding='utf8')
    hosts.append(p)
    code = next(line for line in p.stdout if len(line.strip()) == 8 and line.strip().isdigit())
    sid = ctl('client', 'connect', address, '--code-stdin', secret=code)['session']
    ids.append(sid)
    wait(lambda: ctl('-s', sid, 'client', 'status')['state'] == 'connected')
    wait(lambda: ctl('-s', sid, 'client', 'stats')['input_ready'])
    return sid


def shot(sid, path):
    result = ctl('-s', sid, 'screenshot', '-o', str(path))
    assert result['session'] == sid
    data = path.read_bytes()
    assert data.startswith(b'\x89PNG\r\n\x1a\n')
    chunks = bytearray()
    at = 8
    while at < len(data):
        n = int.from_bytes(data[at:at+4], 'big')
        if data[at+4:at+8] == b'IDAT':
            chunks.extend(data[at+8:at+8+n])
        at += n+12
    # For the first RGB pixel all PNG predictors are zero.
    return result['frame'], zlib.decompress(chunks)[1:4]


hosts, ids = [], []
assert ctl('status')['management']
assert ctl('client', 'sessions') == []
try:
    red = open_view('red', ip)
    assert ctl('client', 'connect', ip, '--code-stdin', secret='01234567\n', expected=1)['error']=='busy'
    assert [s['id'] for s in ctl('client', 'sessions')]==[red]
    blue = open_view('blue', other) if other != ip else None
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp)
        stream = path/'watch.jsonl'
        with stream.open('w') as log:
            watcher = sp.Popen([os.environ['LAB_CLI'], '--json', '-s', red, 'client', 'watch'], stdout=log)
        wait(lambda: stream.stat().st_size)
        assert json.loads(stream.read_text().splitlines()[0])['data']['id']==red
        a, rgb1 = shot(red, path/'red.png')
        assert rgb1[0] > 200 and rgb1[2] < 40, rgb1
        if blue:
            assert ctl('screenshot', '-o', str(path/'none.png'), expected=1)['error']=='ambiguous_session'
            assert not (path/'none.png').exists()
            assert ctl('-s', ip, 'client', 'stats')['session']==red
        supported = ctl('-s', red, 'client', 'stats')['text_supported']
        assert ctl('-s', red, 'type', '测试文本',expected=1)['error']==('disabled' if supported else 'unsupported')
        assert ctl('-s', red, 'key', 'a', '--frame', a)['accepted']
        time.sleep(.35)
        assert ctl('-s', red, 'client', 'disconnect')['accepted']
        wait(lambda: len(ctl('client', 'sessions')) == int(blue is not None))
        assert watcher.wait(5) == 0
        assert json.loads(stream.read_text().splitlines()[-1]) == dict(event='client.disconnected',id=red)
        assert ctl('-s', red, 'client', 'status', expected=1)['error']=='not_found'
        if not blue:
            blue = open_view('blue', other)
        assert red != blue
        b, rgb2 = shot(blue, path/'blue.png')
        assert rgb2[0] < 40 and rgb2[2] > 200, rgb2
        steps=path/'steps.json'
        steps.write_text(json.dumps([['wait','stable','--stable-ms','240'],['screenshot','--width','160','-o',str(path/'small.png')]]))
        assert ctl('-s',blue,'run',str(steps),'--record',str(path/'log.jsonl'))['completed']==2
        assert ctl('-s', blue, 'key', 'b', '--frame', a, expected=1)['error']=='stale_frame'
        assert ctl('-s', blue, 'key', 'b', '--frame', b)['accepted']
        time.sleep(.35)
        assert ctl('-s', other, 'client', 'stats')['session']==blue
        assert ctl('client', 'stats')['session']==blue
        assert ctl('client', 'disconnect')['accepted']
        wait(lambda: not ctl('client', 'sessions'))
    for p, counts in zip(hosts, [[2,0], [0,2]]):
        output = p.communicate(timeout=8)[0]
        assert p.returncode==0 and [int(n) for n in output.splitlines() if n.isdigit()] == counts
    print('Both synthetic desktops received only their own keys. PNG, duplicate refusal and disconnect passed.')
finally:
    if 'watcher' in globals() and watcher.poll() is None:
        watcher.terminate()
        watcher.wait()
    for row in ctl('client', 'sessions'):
        if row['id'] in ids:
            ctl('-s', row['id'], 'client', 'disconnect')
    for p in hosts:
        if p.poll() is None:
            try:
                p.wait(3)
            except sp.TimeoutExpired:
                p.terminate()
                p.wait()
