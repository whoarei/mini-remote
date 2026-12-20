"""Exercise both Tauri native pipes from test-dual.sh in two isolated desktops."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

assert os.environ['DISPLAY'] != ':0'
os.environ['XDG_CONFIG_HOME'] = str(Path.home() / 'viewer')
os.environ['XDG_DATA_HOME'] = str(Path.home() / 'viewer-data')
subprocess.run([os.environ['LAB_BIN'], '--storage'], input=b'{"op":"initialize"}\n',
               stdout=subprocess.DEVNULL, check=True)
query = dict(clientId='c1', ip=os.environ['LAB_IP'], identity=True, mode='password',
             secret=next(sys.stdin).strip(), utf8Name=True)
assert len(query['secret']) == 32
with subprocess.Popen([sys.executable, '-I', '-u', os.environ['BRIDGE'], '--worker'],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1) as p:
    try:
        p.stdin.write(json.dumps(query) + '\nTHEME 0\n')
        for line in p.stdout:
            if line.startswith('CONNECTED '):
                assert line.strip().split()[1] == os.environ['LAB_IP']
                p.stdin.write('FOCUS\nCLI 1 {"cmd":"client.stats"}\n')
            elif line.startswith('CLI 1 '):
                stats = json.loads(line.split(' ', 2)[2])
                if stats.get('input_ready'):
                    assert (stats['width'], stats['height']) == (640, 480)
                    break
                time.sleep(.15)
                p.stdin.write('CLI 1 {"cmd":"client.stats"}\n')
            elif not line.startswith('STATS '):
                raise AssertionError(line)
        else:
            raise AssertionError('viewer stopped before first frame')
        p.stdin.write('STOP\n')
        assert p.wait(timeout=6) == 0
        print('Tauri Linux host, viewer, password, first frame, stats and stop passed')
    finally:
        if p.poll() is None:
            p.terminate()
