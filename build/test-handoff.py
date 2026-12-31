"""Two original WebRTC peers, real service routing, isolated Xvfb and synthetic capture."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import threading
import time
import types

windows = os.getenv('LAB_WINDOWS_VIEWER') == '1'
clipboard = os.getenv('LAB_TEXT') == '1'
assert os.environ['DISPLAY'] != ':0' and Path.home().parent == Path('/tmp')
if windows:
    assert os.geteuid() != 0 and os.environ['XDG_CONFIG_HOME'] == str(Path.home())
else:
    assert os.geteuid() == 0 and os.environ['LAB_IP'] == '192.168.88.1'
sys.path.insert(0, str(Path('host').resolve()))
import login_service as login
import service_router as router
import resident

root = router.RUNTIME = router.STATE = Path.home()
ip = os.environ['LAB_IP']
login.HOST = binary = os.environ['LAB_BIN']
os.environ.update(XDG_STATE_HOME=str(root/'state'), MINI_REMOTE_TEST_SERVICE_DIR=str(root))
journal = root/'state/mini-remote/host.jsonl'
def events(kind):
    if not journal.exists():
        return []
    records = [json.loads(b) for b in journal.read_bytes().splitlines(keepends=True)
               if b.endswith(b'\n')]
    return [r for r in records if r['event']==kind]

def wait(test, deadline=12):
    end = time.monotonic()+deadline
    while not test():
        assert time.monotonic()<end, 'handoff deadline'
        time.sleep(.05)

def helper(op, value=None):
    return json.loads(subprocess.check_output([binary,op],input=json.dumps(value)+'\n',text=True))

password = secrets.token_urlsafe(24)
if clipboard:
    assert helper('--storage', {'op': 'initialize'})
trusted = helper('--keys')
profile = dict(keys=helper('--keys'), password=helper('--password',password),
               permissions=dict(devices={trusted['public']:'Lab viewer'},trust=True),
               identity=json.loads((root/'mini-remote/identity/device.bin').read_bytes()), scope=None)
config = dict(owner=os.getuid(),listen={'mode':'all'},profile=profile)
mask = root/'allowed.json'
device = resident.fingerprint(trusted['public'])
# Match production's atomic replacement. A transient empty mask must
# fail closed and would turn a selective revocation into a full disconnect.
router.write_record(mask, dict(devices=[device],password=router.password_version(profile['password'])), 0o600)
bindings = root/'viewer2/mini-remote/trusted'
bindings.mkdir(parents=True, mode=0o700)
with (bindings/profile['keys']['public']).open('x') as binding:
    os.fchmod(binding.fileno(),0o600)
    json.dump(trusted,binding)
def launch(target, record, authority, listener, handoff):
    return login.launch(target,record,os.environ['XAUTHORITY'],listener,handoff)

api = types.SimpleNamespace(addresses=lambda _:[ip], launch=launch, stop=login.stop,
    greeter=lambda *_:None if (root/'signin').exists() else ('lab-seat',os.environ['DISPLAY']))
router.active_user = lambda *_:'c2'
threading.Thread(target=router.supervise,args=(api,None,types.SimpleNamespace(pw_uid=99,pw_dir=root),config),
                 daemon=True).start()
wait(lambda:events('host_ready'))
print(('READY ' if windows or clipboard else '')+password,flush=True)
if windows:
    wait(lambda:events('first_frame_ack'))
    (root/'signin').touch()
else:
    wait(lambda:(root/'signin').exists())
wait(lambda:len(events('desktop_pending'))==(1 if windows or clipboard else 3))
policy=dict(profile,login_session='c2',locked_methods=['password',trusted['public']])
if clipboard:
    import runpy
    runpy.run_path('build/test-text.py', run_name='text_host', init_globals={'handoff_policy': policy})
    first, second = events('first_frame_ack')
    assert first['session'] == second['session'] and first['pid'] != second['pid']
    assert len(events('rtc_connected')) == len(events('sdp_ok')) == 1
    assert events('sdp_ok')[0]['fields']['file_tcp']
    sys.exit(0)
time.sleep(9)  # Longer than both normal video timeouts.
with subprocess.Popen([binary,ip,'--access','--routed'],stdin=subprocess.PIPE,
                      stdout=subprocess.DEVNULL,text=True) as desktop:
    try:
        desktop.stdin.write(json.dumps(policy)+'\n')
        desktop.stdin.flush()
        if windows:
            wait(lambda:len(events('first_frame_ack'))==2)
            first, second = events('first_frame_ack')
            assert first['session']==second['session'] and second['pid']==desktop.pid
            assert len(events('rtc_connected'))==1
            wait(lambda:any(e['pid']==desktop.pid for e in events('session_closed')))
            sys.exit(0)
        wait(lambda:(root/'resumed').exists())
        connections = events('rtc_connected')
        assert len(connections)==3
        for row in connections[:2]:
            trace = row['session']
            frames = [r for r in events('first_frame_ack') if r['session']==trace]
            assert len(frames)>=2 and frames[0]['pid']!=desktop.pid and frames[-1]['pid']==desktop.pid
            assert frames[0]['fields']['epoch']<frames[-1]['fields']['epoch']
        assert len(events('desktop_resumed'))==2
        assert not any(r['session']==connections[2]['session'] for r in events('desktop_resumed'))
        router.write_record(mask, dict(devices=[device],password=None), 0o600)
        wait(lambda:len(events('session_failed'))==1)
        (root/'password-revoked').touch()
        wait(lambda:(root/'trusted-alive').exists())
        router.write_record(mask, dict(devices=[],password=None), 0o600)
        wait(lambda:len(events('session_failed'))>=2)
        print('Greeter to owner handoff: two sessions, no second handshake, lease revocation passed',file=sys.stderr)
    finally:
        login.stop(desktop)
