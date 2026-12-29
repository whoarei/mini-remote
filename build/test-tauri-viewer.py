"""Exercise both Tauri native pipes from test-dual.sh in two isolated desktops."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

assert os.environ['DISPLAY'] != ':0'
password = next(sys.stdin).strip()
assert len(password)==32

def join(i):
    env = dict(os.environ,XDG_CONFIG_HOME=str(Path.home()/('viewer'+str(i))),
               XDG_DATA_HOME=str(Path.home()/('viewer-data'+str(i))))
    subprocess.run([os.environ['LAB_BIN'], '--storage'], input=b'{"op":"initialize"}\n',
                   stdout=subprocess.DEVNULL, check=True, env=env)
    query = dict(clientId='c'+str(i), ip=os.environ['LAB_IP'], identity=True, mode='password',
                 secret=password, utf8Name=True)
    if os.environ.get('LAB_HANDOFF')=='1' and i==2:
        key, = (Path(env['XDG_CONFIG_HOME'])/'mini-remote/trusted').iterdir()
        query.update(mode='trusted',secret='',id=key.name)
    p = subprocess.Popen([sys.executable, '-I', '-u', os.environ['BRIDGE'], '--worker'],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,env=env)
    viewers.append(p)
    p.stdin.write(json.dumps(query)+'\nTHEME 0\n')
    for line in p.stdout:
        if line.startswith('CONNECTED '):
            assert line.strip().split()[1] == os.environ['LAB_IP']
            break
        raise AssertionError(line)
    initial = stats(p)
    assert initial['input_control'] and (i != 1 or initial['input_ready'])
    return p


def stats(p, ready=True):
    p.stdin.write('FOCUS\nCLI 1 {"cmd":"client.stats"}\n')
    for line in p.stdout:
        if line.startswith('CLI 1 '):
            result = json.loads(line.split(' ',2)[2])
            if result.get('view_ready') is ready:
                size = (1920,1080) if os.getenv('LAB_LAYOUT') == '1' else (640,480)
                assert (result['width'],result['height']) == size
                return result
            time.sleep(.15)
            p.stdin.write('CLI 1 {"cmd":"client.stats"}\n')
        elif not line.startswith('STATS '):
            raise AssertionError(line)
    raise AssertionError('viewer stopped before first frame')


def layout_test(first):
    def command(cmd, **kwargs):
        first.stdin.write('CLI 2 ' + json.dumps(dict(cmd=cmd, **kwargs)) + '\n')
        for line in first.stdout:
            if line.startswith('CLI 2 '):
                return json.loads(line.split(' ', 2)[2])
            assert line.startswith('STATS '), line
        raise AssertionError('viewer unexpectedly closed')

    root = Path.home()
    journal = root/'.local/state/mini-remote/host.jsonl'
    def events(name):
        return [r for line in journal.read_bytes().splitlines(keepends=True)
                if line.endswith(b'\n') and (r := json.loads(line))['event'] == name]

    time.sleep(1.1)
    second = join(2)
    assert stats(first)['input_ready'] and not stats(second)['input_ready']
    assert command('client.displays')['displays'][1]['x'] == 1920
    for width in (4096, 3840):
        before = [stats(p)['generation'] for p in (first, second)]
        (root/'next').write_text(str(width))
        (root/'next').replace(root/'resize')
        stats(first, False)
        assert command('client.probe', generation=before[0])['error'] == 'not_ready'
        for p, old in zip((first, second), before):
            after = stats(p)
            assert after['generation'] != old and after['selected'] == after['view'] == 2, after
        assert command('client.probe', generation=before[0])['error'] == 'stale_frame'
        displays = command('client.displays')
        assert not displays['dual'] and displays['displays'][1]['x'] == width, displays
        assert displays['displays'][0]['w'] == width
    ids = [r['session'] for r in events('rtc_connected')]
    assert len(set(ids)) == len(ids) == 2 and not events('session_failed')
    for trace in ids:
        epochs = [r['fields']['epoch'] for r in events('layout_resumed') if r['session'] == trace]
        assert len(epochs) == 2 and epochs[0] < epochs[1], epochs
    assert any(r['fields']['phase'] == 'capture' for r in events('layout_changed'))
    for p in (first, second):
        p.stdin.write('STOP\n')
    print('Two sessions survived 1080p -> 4096 -> 3840, capture loss and stale frame rejection')


viewers=[]
try:
    first=join(1)
    if os.environ.get('LAB_LAYOUT')=='1':
        layout_test(first)
    elif os.environ.get('LAB_HANDOFF')=='1':
        time.sleep(1.1)
        second=join(2)
        cancelled=join(3)
        before = [stats(p)['generation'] for p in viewers[:2]]
        (Path.home()/'signin').touch()
        for p in viewers:
            stats(p, False)
        cancelled.stdin.write('STOP\n')
        assert cancelled.wait(timeout=5)==0
        for p, old in zip(viewers,before):
            assert stats(p)['generation'] != old
        assert sum(stats(p)['input_ready'] for p in (first, second)) == 1
        (Path.home()/'resumed').touch()
        first.wait(timeout=8)
        end = time.monotonic()+3
        while not (Path.home()/'password-revoked').exists():
            assert time.monotonic()<end
            time.sleep(.05)
        stats(second)
        (Path.home()/'trusted-alive').touch()
        second.wait(timeout=8)
        print('Both original viewers resumed after login, then closed on revocation')
    elif os.environ.get('LAB_LOGIN_GROUP')=='1':
        # All viewers share one source IP. Respect the password rate limiter.
        time.sleep(1.1)
        second=join(2)
        assert stats(first)['input_ready'] and not stats(second)['input_ready']
        first.stdin.write('STOP\n')
        assert first.wait(timeout=5)==0
        stats(second)
        time.sleep(2.1)
        third=join(3)
        stats(second)
        (Path.home()/'change-layout').touch()
        deadline = time.monotonic()+5
        while not (Path.home()/'layout-ended').exists():
            assert time.monotonic() < deadline, 'old layout still active'
            time.sleep(.05)
        second.wait(timeout=10)
        third.wait(timeout=10)
        # Same viewer identity, same listener, new primary layout.
        time.sleep(4.1)
        replacement=join(2)
        assert stats(replacement)['input_ready']
        (Path.home()/'group-ok').touch()
        print('Login controllers, startup layout change, live RandR and reconnect passed')
    else:
        first.stdin.write('STOP\n')
        assert first.wait(timeout=6)==0
        print('Tauri Linux host, viewer, password, first frame, stats and stop passed')
finally:
    for p in viewers:
        if p.poll() is None:
            p.terminate()
        p.wait(timeout=5)
