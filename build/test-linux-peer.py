"""Lab host. Supply only a synthetic frame, never capture a desktop."""
import os
import time
import socket
import struct
import subprocess
import threading
import sys
from pathlib import Path

assert os.environ['DISPLAY'] != ':0'
data=Path(os.environ['LAB_FRAME']).read_bytes()
hevc = Path(os.environ['LAB_HEVC']).read_bytes() if os.getenv('LAB_HEVC') else None
serv=socket.socket(socket.AF_UNIX)
serv.bind(os.environ['MINI_CAPTURE_SOCKET'])
serv.listen()
layout = os.getenv('LAB_LAYOUT') == '1'


def monitors(width, initial=False):
    # Two logical outputs on a private Xvfb root. The selected right-hand
    # monitor remains 1080p, but its origin moves with the left monitor.
    assert os.environ['LAB_INPUT'] == 'xvfb' and os.environ['LAB_IP'] == '192.168.88.1'
    def randr(*args):
        subprocess.run(['xrandr', *args], check=True, stdout=subprocess.DEVNULL)
    if not initial:
        randr('--delmonitor', 'left')
        randr('--delmonitor', 'right')
    height = 1080 if width == 1920 else 2160
    randr('--setmonitor', 'left', f'{width}/600x{height}/340+0+0', 'none')
    randr('--setmonitor', '*right', f'1920/530x1080/300+{width}+0', 'screen')


if layout:
    monitors(1920, initial=True)


def frames(conn):
    with conn:
        params = struct.unpack('<9I', conn.recv(36, socket.MSG_WAITALL))
        if layout:
            assert params[0] in (1920, 4096, 3840) and params[1:6] == (0, 1920, 1080, 1920, 1080), params
        else:
            assert params[:6] == (0, 0, 640, 480, 640, 480)
        assert params[8] <= 3
        if params[8] & 2:
            size = conn.recv(1)[0]
            assert conn.recv(size, socket.MSG_WAITALL) == b'lab-seat'
            (Path.home()/'locked-capture').touch()
        with (Path(os.environ['HOME']) / 'encoders').open('a') as out:
            print(params[8], params[7], params[6], file=out)
        frame = hevc if params[8] & 1 else data
        if not frame:
            # Simulate MPP not supporting HEVC on this platform.
            return
        try:
            for _ in range(800):
                if layout and (Path.home()/'capture-off').exists():
                    return
                conn.sendall(struct.pack('<I', len(frame)) + frame)
                time.sleep(.05)
        except OSError:
            pass


def capture():
    while True:
        conn, _ = serv.accept()
        threading.Thread(target=frames, args=(conn,), daemon=True).start()


threading.Thread(target=capture, daemon=True).start()
if os.environ.get('LAB_HANDOFF') == '1':
    import runpy
    runpy.run_path('build/test-handoff.py')
    sys.exit(0)
if os.environ.get('LAB_LOGIN_GROUP') == '1':
    import runpy
    runpy.run_path('build/test-login-group.py')
    sys.exit(0)
if os.environ.get('LAB_APP') and os.environ.get('LAB_TAURI') == '1':
    import runpy
    runpy.run_path('build/test-tauri-host.py')
    sys.exit(0)
if os.environ.get('LAB_DEVICES') == '1':
    import runpy
    runpy.run_path('build/test-device-flow.py', run_name='device_flow')
    sys.exit(0)
if os.environ.get('LAB_TEXT') == '1':
    import runpy
    runpy.run_path('build/test-text.py', run_name='text_host')
    sys.exit(0)
import json, secrets
binary = os.environ['LAB_BIN']
password = secrets.token_urlsafe(24)
def helper(flag, value=None):
    return json.loads(subprocess.check_output([binary,flag],input=json.dumps(value)+'\n',text=True))
policy = dict(keys=helper('--keys'),password=helper('--password',password))
if os.getenv('LAB_RELAY_CODE'):
    policy.update(permissions={}, relay=Path(os.environ['LAB_RELAY_CODE']).read_text().strip())
    if os.getenv('LAB_TRUSTED'):
        policy['permissions'] = dict(trust=True, devices={os.environ['LAB_TRUSTED']:'Test controller'})
    if os.getenv('LAB_RELAY_LOCKED'):
        policy.update(locked=True, login_session='lab-seat', locked_methods=[os.environ['LAB_TRUSTED']])
    invite = helper('--relay-invite', [policy['relay'],policy['keys']['public']])
if os.getenv('LAB_LOCAL_EDIT'):
    policy.update(permissions={})
command = [binary]
if os.environ.get('LAB_TAURI') == '1':
    command = [sys.executable, '-I', '-u', os.environ['BRIDGE'], '--host']
    policy.update(login_session='lab-seat', locked=False, permissions={})
with subprocess.Popen([*command, os.environ['LAB_IP'], '--access'],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1) as p:
    try:
        p.stdin.write(json.dumps(policy)+'\n')
        if os.environ.get('LAB_TAURI') == '1':
            p.stdin.write('DESKTOP OPEN\nCLIPBOARD ON\n')
        def disconnect_first():
            while p.poll() is None:
                if os.getenv('LAB_CONTROL'):
                    for action in ('pause', 'resume', 'reclaim'):
                        trigger = Path.home()/('input-' + action)
                        if trigger.exists():
                            trigger.unlink()
                            p.stdin.write('INPUT ' + action.upper() + '\n')
                            p.stdin.flush()
                revoke = Path.home()/'revoke-relay-trust'
                if os.getenv('LAB_RELAY_CODE') and revoke.exists():
                    revoke.unlink()
                    update = dict(host=policy['keys']['public'], serial=74, permissions={},
                                  password=policy['password'], locked_methods=[])
                    p.stdin.write('POLICY ' + json.dumps(update)+'\n')
                    p.stdin.flush()
                if layout:
                    trigger = Path.home()/'resize'
                    if trigger.exists():
                        width = int(trigger.read_text())
                        trigger.unlink()
                        if width == 3840:
                            # Old crop no longer fits. Capture dies before RandR.
                            (Path.home()/'capture-off').touch()
                            time.sleep(.34)
                        monitors(width)
                        (Path.home()/'capture-off').unlink(missing_ok=True)
                if os.getenv('LAB_CURSOR') and (Path.home() / 'change-cursor').exists():
                    (Path.home() / 'change-cursor').unlink()
                    subprocess.run([sys.executable,'build/test-cursor.py','--serve'],check=True)
                trigger = Path.home() / 'rotate-password'
                if os.getenv('LAB_LOCAL_EDIT') and trigger.exists():
                    trigger.unlink()
                    new = secrets.token_urlsafe(24)
                    update = dict(host=policy['keys']['public'], serial=73, permissions={},
                                  password=helper('--password', new), locked_methods=[])
                    (Path.home() / 'new-login').write_text(new)
                    p.stdin.write('POLICY ' + json.dumps(update)+'\n')
                if (Path.home() / 'disconnect-first').exists():
                    p.stdin.write('DISCONNECT 1\n')
                    return
                time.sleep(.02)
        threading.Thread(target=disconnect_first, daemon=True).start()
        for line in p.stdout:
            fields = line.split()
            if fields == ['POLICY_APPLIED', '73']:
                (Path.home() / 'rotated').touch()
            elif fields[0] == 'READY':
                if os.getenv('LAB_RELAY_CODE'):
                    print(json.dumps([invite,password]), flush=True)
                else:
                    print(('LAB_ACCESS ' if os.getenv('LAB_LOCAL_EDIT') else '') + password, flush=True)
            elif fields[0] == 'LEFT' and os.environ.get('LAB_TAURI') == '1':
                p.stdin.write('STOP\n')
            elif fields[0] == 'APPROVE':
                raise AssertionError('password login should connect without a prompt')
            else:
                print(line, file=sys.stderr, flush=True)
        sys.exit(p.wait())
    finally:
        if p.poll() is None:
            p.terminate()
