"""Run only in a disposable lab guest, never on an existing user desktop."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

root = Path('/usr/lib/mini-remote')
base = Path.home()/'.config/mini-remote'
assert os.getuid() and Path.home() == Path('/home/lab')
assert subprocess.check_output(['ip','-brief','address','show','eth1'], text=True).split()[2] in ('192.168.88.1/24', '192.168.88.2/24')
assert Path('/etc/systemd/system/lab-net.service').is_file()
assert not subprocess.check_output(['ip', 'route','list','default']).strip()
def helper(op, data=None):
    out = subprocess.check_output([root/'mini-host',op],input=json.dumps(data)+'\n',text=True)
    return json.loads(out)

def configure(request):
    subprocess.run(['sudo','env',f'PKEXEC_UID={os.getuid()}',root/'login_service.py','configure'],
                   input=json.dumps(request)+'\n', text=True,check=True)

os.umask(0o077)
config = base/'access.json'
if sys.argv[1:] in (['connect'], ['trusted']):
    # Time the user-visible CLI locally. Opening another SSH administration
    # session for every poll would count SSH setup as desktop latency.
    host = input()
    assert host in ('1', '2')
    password = sys.argv[1] == 'connect'
    secret = sys.stdin.readline() if password else None
    method = '--password-stdin' if password else '--trusted'
    start = time.monotonic()
    accepted = json.loads(subprocess.check_output(
        ['mrctl','--json','client','connect',f'192.168.88.{host}',method],
        input=secret, text=True, timeout=15))
    while time.monotonic() - start < 20:
        result = subprocess.run(['mrctl','--json','client','stats'], capture_output=True, timeout=10)
        if not result.returncode:
            stats = json.loads(result.stdout)
            if stats.get('view_ready') and stats.get('input_ready'):
                assert stats['codec'] == 'h264' and stats['input_control']
                assert stats['session'] == accepted['session']
                print(time.monotonic()-start)
                sys.exit(0)
        time.sleep(.06)
    raise TimeoutError('Client did not receive an interactive frame')
if sys.argv[1:] == ['remove']:
    configure(dict(action='disable'))
    sys.exit()
if sys.argv[1:] == ['background']:
    policy = json.loads(config.read_text())
    identity = json.loads((base/'identity/device.bin').read_bytes())
    identity.update(links={}, verified={}, suspended=[])
    profile = dict(keys=policy['keys'], password=policy['password'],
                   permissions=dict(devices={}, trust=False), identity=identity, scope=None)
    configure(dict(action='provision', listen=policy['listen'], profile=profile))
    sys.exit()
if sys.argv[1:] in (['bind'], ['allow'], ['group']):
    if sys.argv[1] == 'group':
        keys = json.loads(input())
        assert len(keys) == len(set(keys)) == 16
        assert all(re.fullmatch('[a-f0-9]{64}', key) for key in keys)
        policy = json.loads(config.read_text())
        policy['devices'].update({key: f'Group {n}' for n, key in enumerate(keys)})
        (base/'staged.json').write_text(json.dumps(policy))
        (base/'staged.json').replace(config)
        sys.exit()
    key = input()
    assert re.fullmatch('[a-f0-9]{64}', key)
    if sys.argv[1] == 'bind':
        # A fixture for an existing device relationship. The private key
        # stays in this guest, only the public ID is returned to the driver.
        folder = base/'trusted'
        folder.mkdir(mode=0o700, exist_ok=True)
        peer = helper('--keys')
        with (folder/key).open('x') as f:
            json.dump(peer, f)
        print(peer['public'])
    else:
        policy = json.loads(config.read_text())
        policy.update(trust=True, devices={key: 'Test viewer'})
        (base/'staged.json').write_text(json.dumps(policy))
        (base/'staged.json').replace(config)
    sys.exit()
assert not sys.argv[1:]
password = sys.stdin.readline().strip()
assert 20 < len(password) < 80
assert not config.exists(), 'Requires a clean guest'
listen=dict(mode='selected',ids=['eth1'])
keys=helper('--keys')
record=helper('--password',password)
policy=dict(keys=keys, password=record,listen=listen,devices={},trust=False,blocked=[],paused=False)
(base/'staged.json').write_text(json.dumps(policy))
(base/'staged.json').replace(config)
profile = dict(keys=keys,password=None, permissions=dict(devices={},trust=False),
               identity=json.loads((base/'identity/device.bin').read_bytes()),scope=None)
configure(dict(action='provision',listen=listen,profile=profile))
print(keys['public'])
