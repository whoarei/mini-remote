"""Run only in the private network namespace created by test-access.sh."""
import json
import os
from pathlib import Path
import secrets
import select
import socket
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

sys.path.insert(0, str(Path('host').resolve()))
import login_service as login
import service_router as router

root = Path(os.environ['XDG_CONFIG_HOME'])
binary = root/'mini-host'
assert os.geteuid() == 0 and (root/'check').is_file() and os.environ['DISPLAY'] != ':0'
assert {name for _, name in socket.if_nameindex()} == {'lo'}


def ip(*args):
    subprocess.run(['/usr/sbin/ip', *args], check=True)


def helper(action, value=None):
    return json.loads(subprocess.check_output([binary, action], text=True,
                                              input=json.dumps(value)+'\n'))


def wait_for(test):
    for _ in range(100):
        if test():
            return
        time.sleep(.05)
    raise AssertionError('network change not observed')


def query(addr):
    with socket.create_connection((addr, 47321), timeout=2) as conn:
        conn.sendall(b'?')
        conn.shutdown(socket.SHUT_WR)
        buf = conn.recv(6, socket.MSG_WAITALL)
        assert buf[:4] == b'MRP1'
        metadata = json.loads(conn.recv(int.from_bytes(buf[4:], 'big'), socket.MSG_WAITALL))
        assert metadata['id'] == keys['public']


keys = helper('--keys')
password = helper('--password', secrets.token_urlsafe(24))
original, changed, wifi, vpn = '192.168.88.1', '192.168.88.3', '10.90.0.1', '100.64.0.1'
selection = dict(mode='selected', ids=['test0', 'test1'])
ip('link', 'set', 'lo', 'up')
for name, address in [('test0', original), ('test1', wifi), ('test2', vpn)]:
    ip('link', 'add', name, 'type', 'dummy')
    ip('addr', 'add', address+'/24', 'dev', name)
    ip('link', 'set', name, 'up')
try:
    assert set(login.addresses({'mode':'all'})) == {original, wifi, vpn}
    assert login.addresses(router.network({'interface':'test0'})) == [original]
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        router.RUNTIME = Path(tmp)
        os.environ['MINI_REMOTE_TEST_SERVICE_DIR'] = tmp
        router.active_user = lambda *_: 'lab-seat'
        login.greeter = lambda *_: None
        state = router.RUNTIME/'listeners.json'
        def bound(*ips):
            wait_for(lambda: state.exists() and set(json.loads(state.read_text())) == set(ips))
        with socket.socket() as busy:
            busy.bind((wifi,47321))
            busy.listen()
            threading.Thread(target=router.supervise, daemon=True,
                             args=(login, None, SimpleNamespace(pw_uid=100),
                                   dict(owner=os.getuid(),listen=selection))).start()
            bound(original)
        bound(original,wifi)
        with subprocess.Popen([binary, original, '--access', '--routed'], text=True,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as worker:
            try:
                policy = dict(keys=keys, permissions={}, password=password, listen=selection)
                worker.stdin.write(json.dumps(policy)+'\n')
                worker.stdin.flush()
                assert select.select([worker.stdout],[],[],5)[0] and worker.stdout.readline().strip()=='READY'
                query(original)
                query(wifi)
                with socket.socket() as excluded:
                    assert excluded.connect_ex((vpn,47321)) != 0
                ip('addr','del',original+'/24','dev','test0')
                bound(wifi)
                query(wifi)
                ip('addr','add',changed+'/24','dev','test0')
                bound(wifi,changed)
                time.sleep(2.2)
                query(changed)
                query(wifi)
                assert worker.poll() is None
            finally:
                login.stop(worker)
finally:
    for name in ('test0','test1','test2'):
        ip('link','del',name)
print('Multiple adapters, excluded VPN, busy port retry and live address replacement passed')
