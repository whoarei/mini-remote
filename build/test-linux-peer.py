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


def frames(conn):
    with conn:
        params = struct.unpack('<9I', conn.recv(36, socket.MSG_WAITALL))
        assert params[:6] == (0, 0, 640, 480, 640, 480)
        assert params[8] <= 3
        if params[8] & 2:
            size = conn.recv(1)[0]
            assert conn.recv(size, socket.MSG_WAITALL) == b'lab-seat'
            (Path.home()/'locked-capture').touch()
        with (Path(os.environ['HOME']) / 'encoders').open('a') as out:
            print(params[8], params[7], file=out)
        frame = hevc if params[8] & 1 else data
        if not frame:
            # Simulate MPP not supporting HEVC on this platform.
            return
        try:
            for _ in range(800):
                conn.sendall(struct.pack('<I', len(frame)) + frame)
                time.sleep(.05)
        except OSError:
            pass


def capture():
    while True:
        conn, _ = serv.accept()
        threading.Thread(target=frames, args=(conn,), daemon=True).start()


threading.Thread(target=capture, daemon=True).start()
if os.environ.get('LAB_DEVICES') == '1':
    import runpy
    runpy.run_path('build/test-device-flow.py', run_name='device_flow')
    sys.exit(0)
if os.environ.get('LAB_TEXT') == '1':
    import runpy
    runpy.run_path('build/test-text.py', run_name='text_host')
    sys.exit(0)
with subprocess.Popen([os.environ['LAB_BIN'], os.environ['LAB_IP'], '--invite'],
                      stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1) as p:
    try:
        p.stdin.write('{}\n')
        def disconnect_first():
            while p.poll() is None:
                if (Path.home() / 'disconnect-first').exists():
                    p.stdin.write('DISCONNECT 1\n')
                    return
                time.sleep(.02)
        threading.Thread(target=disconnect_first, daemon=True).start()
        cancel_next = cancelled = False
        for line in p.stdout:
            fields = line.split()
            if fields[0] == 'PAIR':
                if cancel_next:
                    p.stdin.write('CANCEL_INVITE\n')
                    cancel_next = False
                    continue
                print(fields[1], flush=True)
            elif fields[0] == 'INVITE_CANCELLED':
                cancelled = True
                p.stdin.write('INVITE\n')
            elif fields[0] == 'APPROVE':
                assert fields[1:4] == ['once', '192.168.88.2', 'code']
                # Reject once, then approve the next independently issued invitation.
                if fields[-1] == '2':
                    p.stdin.write('NO 2\n')
                else:
                    # Longer than the ICE budget, shorter than the approval deadline.
                    if fields[-1] == '3' and os.getenv('LAB_SLOW_APPROVAL'):
                        time.sleep(17)
                    p.stdin.write('YES ' + fields[-1] + '\n')
            elif line.strip() in ('CONNECTED 1', 'REJECTED 2', 'LEFT 1') and not os.getenv('LAB_SINGLE_VIEW'):
                cancel_next = line.strip() == 'CONNECTED 1'
                p.stdin.write('INVITE\n')
            else:
                print(line, file=sys.stderr, flush=True)
        assert cancelled or os.getenv('LAB_SINGLE_VIEW')
        sys.exit(p.wait())
    finally:
        if p.poll() is None:
            p.terminate()
