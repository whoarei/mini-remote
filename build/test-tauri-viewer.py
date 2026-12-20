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
    p = subprocess.Popen([sys.executable, '-I', '-u', os.environ['BRIDGE'], '--worker'],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1,env=env)
    viewers.append(p)
    p.stdin.write(json.dumps(query)+'\nTHEME 0\n')
    for line in p.stdout:
        if line.startswith('CONNECTED '):
            assert line.strip().split()[1] == os.environ['LAB_IP']
            break
        raise AssertionError(line)
    stats(p)
    return p


def stats(p):
    p.stdin.write('FOCUS\nCLI 1 {"cmd":"client.stats"}\n')
    for line in p.stdout:
        if line.startswith('CLI 1 '):
            result = json.loads(line.split(' ',2)[2])
            if result.get('input_ready'):
                assert (result['width'],result['height']) == (640,480)
                return
            time.sleep(.15)
            p.stdin.write('CLI 1 {"cmd":"client.stats"}\n')
        elif not line.startswith('STATS '):
            raise AssertionError(line)
    raise AssertionError('viewer stopped before first frame')


viewers=[]
try:
    first=join(1)
    if os.environ.get('LAB_LOGIN_GROUP')=='1':
        time.sleep(1.1)
        second=join(2)
        stats(first)
        first.stdin.write('STOP\n')
        assert first.wait(timeout=5)==0
        stats(second)
        time.sleep(1.1)
        third=join(3)
        stats(second)
        (Path.home()/'group-ok').touch()
        print('Two simultaneous login controllers, independent exit and readmission passed')
    else:
        first.stdin.write('STOP\n')
        assert first.wait(timeout=6)==0
        print('Tauri Linux host, viewer, password, first frame, stats and stop passed')
finally:
    for p in viewers:
        if p.poll() is None:
            p.terminate()
        p.wait(timeout=5)
