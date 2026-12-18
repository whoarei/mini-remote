"""Optional isolated Windows ↔ Deepin ARM64 chat handshake.
Run on Windows with an already authorized SSH lab host and a candidate mini-host.
The remote network namespace contains only loopback; neither GUI is started.
"""
import argparse
import json
import os
from pathlib import Path
import shlex
import socket
import struct
import subprocess
import tempfile
import threading


def copy(source, dest):
    while True:
        chunk = source.recv(65536)
        dest.write(struct.pack('!I',len(chunk)) + chunk)
        dest.flush()
        if not chunk:
            break


def receive(source, dest):
    while True:
        n, = struct.unpack('!I', source.read(4))
        assert n <= 65536
        if not n:
            return
        payload = source.read(n)
        assert len(payload) == n
        dest.sendall(payload)


def remote():
    import sys
    stream = sys.stdin.buffer
    with tempfile.TemporaryDirectory(prefix='mini-bridge-') as tmp:
        root = Path(tmp)
        binary = root/'mini-host'
        n, = struct.unpack('!I',stream.read(4))
        binary.write_bytes(stream.read(n))
        binary.chmod(0o700)
        env = dict(os.environ,HOME=tmp,XDG_DATA_HOME=tmp+'/data',XDG_CONFIG_HOME=tmp+'/cfg',
                   XDG_STATE_HOME=tmp+'/logs',XDG_RUNTIME_DIR=tmp,LD_LIBRARY_PATH='/usr/lib/mini-remote')

        def store(op, **fields):
            return json.loads(subprocess.check_output([binary,'--storage'],env=env,
                input=json.dumps(dict(op=op,**fields)).encode()+b'\n'))

        assert store('initialize')
        remote_id = store('identity')['id']
        windows_id = None
        for index in range(2):
            with subprocess.Popen([binary,'--conversation'],env=env,stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE,stderr=subprocess.DEVNULL) as worker:
                def event(kind):
                    data = json.loads(worker.stdout.readline())
                    assert data['t']==kind, (data['t'],kind)
                    return data
                try:
                    event('listen_ready')
                    with socket.create_connection(('192.168.177.1',47322),timeout=15,
                            source_address=('192.168.177.2',0)) as channel:
                        write = threading.Thread(target=copy,args=(channel,sys.stdout.buffer))
                        read = threading.Thread(target=receive,args=(stream,channel))
                        write.start()
                        read.start()
                        ready = event('ready')
                        assert not ready['verified'] and ready['peer']!=remote_id
                        assert windows_id in (None,ready['peer'])
                        windows_id = ready['peer']
                        assert event('text')['text']==f'Windows 测试 {index}'
                        worker.stdin.write(json.dumps(dict(sid=ready['sid'],op='text',
                            text=f'Deepin 测试 {index}')).encode()+b'\n')
                        worker.stdin.flush()
                        event('text')
                        read.join(15)
                        assert not read.is_alive()
                        channel.shutdown(socket.SHUT_WR)
                        write.join(15)
                        assert not write.is_alive()
                        event('closed')
                finally:
                    worker.stdin.close()
                    try:
                        worker.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        worker.kill()
                        worker.wait()
                        raise
            assert store('identity')['id']==remote_id
        history=store('history_list',peer=windows_id)
        assert len(history)==4 and len({r['data']['session'] for r in history})==2
        assert all(not r['data']['verified'] for r in history)
        print('ARM64 restart, one peer ID, two sessions and four unverified messages passed',file=sys.stderr)


if __name__=='__main__':
    args=argparse.ArgumentParser()
    args.add_argument('destination')
    args.add_argument('binary',type=Path)
    args.add_argument('--user',default='linaro')
    config=args.parse_args()
    script=Path(__file__).read_text(encoding='utf-8').split("if __name__==",1)[0]+'\nremote()\n'
    launch='exec /usr/sbin/runuser -u '+shlex.quote(config.user)+' -- /usr/bin/python3 -c '+shlex.quote(script)
    command="unshare -n sh -ec "+shlex.quote(
        'ip link set lo up; ip addr add 192.168.177.1/24 dev lo; '
        'ip route add local 192.168.177.2/32 dev lo table local; '+launch)
    build=subprocess.check_output(['cargo','test','--locked','-p','mini-core','--no-run','--message-format=json'])
    exe=next(o['executable'] for o in map(json.loads,build.splitlines()) if o.get('executable') and o['target']['name']=='mini_core')
    binary=config.binary.read_bytes()
    with tempfile.TemporaryDirectory(prefix='mini-bridge-') as home,socket.socket() as listener:
        folder=Path(home)/'mini-remote'
        folder.mkdir()
        (folder/'.identity-lab').touch()
        listener.bind(('127.0.0.1',0))
        listener.listen(1)
        listener.settimeout(25)
        env=dict(os.environ,LOCALAPPDATA=home,MINI_IDENTITY_PORT=str(listener.getsockname()[1]))
        with subprocess.Popen(['ssh','-T','-o','BatchMode=yes',config.destination,command],
                              stdin=subprocess.PIPE,stdout=subprocess.PIPE) as relay:
            relay.stdin.write(struct.pack('!I',len(binary))+binary)
            relay.stdin.flush()
            with subprocess.Popen([exe,'--ignored','platform_bridge'],env=env) as client:
                for i in range(2):
                    with listener.accept()[0] as channel:
                        channel.settimeout(20)
                        writer=threading.Thread(target=copy,args=(channel,relay.stdin))
                        writer.start()
                        receive(relay.stdout,channel)
                        writer.join(20)
                        assert not writer.is_alive()
                assert client.wait(timeout=8)==0
            assert relay.wait(timeout=8)==0
