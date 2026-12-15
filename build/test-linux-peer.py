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
serv=socket.socket(socket.AF_UNIX)
serv.bind(os.environ['MINI_CAPTURE_SOCKET'])
serv.listen()


def capture():
    for _ in range(2):
        conn,_=serv.accept()
        with conn:
            params=struct.unpack('<8I',conn.recv(32,socket.MSG_WAITALL))
            assert params[:6]==(0,0,640,480,640,480)
            try:
                for i in range(400):
                    conn.sendall(struct.pack('<I',len(data))+data)
                    time.sleep(.05)
            except OSError:
                pass


threading.Thread(target=capture,daemon=True).start()
with subprocess.Popen([os.environ['LAB_BIN'],os.environ['LAB_IP']],stdout=subprocess.PIPE,text=True) as p:
    try:
        pair=p.stdout.readline().split()
        assert pair[0]=='PAIR'
        print(pair[1],flush=True)
        for line in p.stdout:
            print(line,file=sys.stderr,flush=True)
        sys.exit(p.wait())
    finally:
        if p.poll() is None:
            p.terminate()
