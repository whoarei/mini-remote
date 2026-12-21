"""Real service authentication against Xvfb and synthetic frames. No LightDM install."""
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import time

assert os.geteuid() == 0 and os.environ['DISPLAY'] != ':0'
assert os.environ['LAB_IP'] == '192.168.88.1'
sys.path.insert(0, str(Path('host').resolve()))
import login_service as login

test = Path.home()
login.HOST = binary = os.environ['LAB_BIN']
def helper(op, value=None):
    return json.loads(subprocess.check_output([binary, op], input=json.dumps(value)+'\n',text=True))

password = secrets.token_urlsafe(24)
profile = dict(keys=helper('--keys'), password=helper('--password',password),
               permissions=dict(devices={},trust=False),
               identity=json.loads((test/'mini-remote/identity/device.bin').read_bytes()), scope=None)
subprocess.run([binary,'--validate-service'], input=json.dumps(profile)+'\n',text=True,check=True)
ip = os.environ['LAB_IP']
with socket.socket() as server:
    server.bind((ip,47321))
    server.listen(32)
    os.environ['XDG_STATE_HOME'] = str(test/'state')
    journal = test/'state/mini-remote/host.jsonl'
    def records():
        if not journal.exists():
            return []
        return [json.loads(line) for line in journal.read_bytes().splitlines(keepends=True)
                if line.endswith(b'\n')]

    child = login.launch(('lab-seat', os.environ['DISPLAY'],ip),profile,os.environ['XAUTHORITY'],server)
    try:
        ready = changed = False
        end = time.monotonic()+30
        while time.monotonic()<end:
            assert child.poll() is None
            child.stdin.write(b'ACTIVE\n')
            child.stdin.flush()
            if not ready and any(r['event']=='host_ready' for r in records()):
                # Reproduce LightDM applying its primary output after host startup.
                subprocess.run(['xrandr','--output','screen','--primary'],check=True)
                ready = True
                print(password, flush=True)
            if not changed and (test/'change-layout').exists():
                subprocess.run(['xrandr','--noprimary'],check=True)
                changed = True
            if changed and not (test/'layout-ended').exists():
                events = records()
                if sum(r['event']=='session_failed' for r in events) >= 2:
                    layouts = [r['fields'] for r in events if r['event']=='layout_changed']
                    assert len(layouts)==2 and all(r['before'][0]['primary'] and
                        not r['after'][0]['primary'] for r in layouts), layouts
                    assert any(r['phase']=='event' for r in layouts), layouts
                    (test/'layout-ended').touch()
            if (test/'group-ok').exists():
                break
            time.sleep(.1)
        else:
            raise TimeoutError()
        assert (test/'locked-capture').exists()
        assert changed and sum(r['event']=='first_frame_ack' for r in records()) >= 4
        # No renewal after login. The old user's transport must stop.
        assert child.wait(timeout=3)==0
        assert server.getsockname()==(ip,47321)
        print('Greeter group, shared capture, held listener and login lease passed',file=sys.stderr)
    finally:
        login.stop(child)
