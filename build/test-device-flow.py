"""LAB_DEVICES=1 unshare -Urn sh build/test-dual.sh. Synthetic X11 only."""
import json
import os
from pathlib import Path
import select
import struct
import subprocess
import time

assert os.environ['LAB_IP']=='192.168.88.1' and os.environ['DISPLAY']!=':0'
root=Path.home()
children=[]
def profile(other):
    if not other:
        return os.environ.copy()
    return dict(os.environ,XDG_CONFIG_HOME=str(root/'other-cfg'),XDG_DATA_HOME=str(root/'other-store'))
def launch(other,*args,env=None):
    prefix=['nsenter','-t',os.environ['OTHER_NS'],'-n'] if other else []
    if other and '--access' in args:
        # X11 abstract sockets are local to the network namespace.
        prefix += ['xvfb-run','-a','-s','-screen 0 640x480x24',
                   'sh','-c','exec "$@" 2>>"$HOME/chain.log"','host']
    p=subprocess.Popen(prefix+[os.environ['LAB_BIN'],*args],stdin=subprocess.PIPE,stdout=subprocess.PIPE,bufsize=0,env=env or profile(other))
    children.append(p)
    return p

def send(p,**v):
    p.stdin.write(json.dumps(v).encode()+b'\n')

def line(p):
    assert select.select([p.stdout],[],[],10)[0], 'worker timeout'
    data=p.stdout.readline()
    assert data, ('worker exited',p.poll())
    return data.decode().strip()

def event(p,kind):
    while True:
        e=json.loads(line(p))
        if e['t']!='progress':
            assert e['t']==kind,(kind,e['t'])
            return e

def packet(p):
    head=p.stdout.read(5)
    assert len(head)==5,'viewer closed'
    size=struct.unpack('<I',head[1:])[0]
    data=bytearray()
    while len(data)<size:
        part=p.stdout.read(size-len(data))
        assert part
        data.extend(part)
    if head[:1]==b'E':
        raise AssertionError(data.decode())
    return head[:1],data

def control_chain():
    # A and C use separate device profiles in the second network namespace.
    # Start actual workers without a launcher, so UI checks cannot hide a loop.
    a_ip, b_ip, c_ip = '192.168.88.2', '192.168.88.1', '192.168.88.3'
    other = ['nsenter','-t',os.environ['OTHER_NS'],'-n','ip','addr']
    def helper(env, mode, value=None):
        return json.loads(subprocess.check_output([os.environ['LAB_BIN'],mode],env=env,
                          input=json.dumps(value).encode()+b'\n'))
    profiles = {}
    for ip in (a_ip, b_ip, c_ip):
        profiles[ip] = dict(os.environ, XDG_CONFIG_HOME=str(root/ip/'config'),
                            XDG_DATA_HOME=str(root/ip/'data'))
        assert helper(profiles[ip],'--storage',{'op':'initialize'})
    secret = 'chain-lab-sample'
    def listen(ip):
        env = profiles[ip]
        host = launch(ip != b_ip, ip, '--access', env=env)
        send(host, keys=helper(env,'--keys'), password=helper(env,'--password',secret))
        assert line(host)=='READY'
        return host
    def view(ip):
        viewer = launch(ip == b_ip, '--view', env=profiles[a_ip if ip == b_ip else b_ip])
        send(viewer, ip=ip, mode='password', secret=secret, identity=True)
        return viewer
    def connected(host, viewer):
        assert line(host).startswith('ADMITTED ') and line(host)=='CONNECTED 1'
        assert packet(viewer)[0]==b'I'
    def check_control(viewer):
        send(viewer,t='view',id=1,quality='high')
        epoch = None
        owner = selected = acknowledged = False
        for _ in range(80):
            tag, data = packet(viewer)
            if tag == b'J':
                msg = json.loads(data)
                if msg['t'] == 'input_state':
                    owner = msg['status']['mode']=='owner'
                elif msg['t'] == 'ready':
                    epoch = msg['epoch']
                elif msg['t'] == 'selected':
                    selected = acknowledged and msg['epoch']==epoch
            elif tag == b'V' and not acknowledged:
                assert epoch is not None and len(data)>64
                send(viewer,t='ack',epoch=epoch)
                acknowledged = True
            if selected and owner:
                return
        raise AssertionError('viewer has no input control or selected display')
    def stop(host, viewer):
        send(viewer,t='stop')
        viewer.communicate(timeout=6)
        assert viewer.returncode==0 and host.wait(timeout=6)==0
    subprocess.run([*other,'add',c_ip+'/24','dev','mr2'],check=True)
    try:
        b = listen(b_ip)
        a = listen(a_ip)
        c = listen(c_ip)
        ab = view(b_ip)
        connected(b, ab)
        bc = view(c_ip)
        connected(c, bc)
        denied = view(a_ip)
        assert denied.wait(timeout=6)!=0 and denied.stdout.read(1)==b'E'
        assert '互相控制' in denied.stdout.read()[4:].decode()
        assert not select.select([a.stdout],[],[],.1)[0], 'reverse connection admitted'
        check_control(ab)
        check_control(bc)
        stop(c,bc)
        assert ab.poll() is None and b.poll() is None
        stop(b,ab)
        # The direct password endpoint rate-limits even authenticated attempts.
        time.sleep(1.05)
        ba = view(a_ip)
        connected(a,ba)
        stop(a,ba)
        print('A -> B -> C video and input ownership, reverse refusal, independent disconnect and reversal after close passed')
    finally:
        subprocess.run([*other,'del',c_ip+'/24','dev','mr2'],check=True)

def ip_only(hub):
    # Neither a password nor an existing grant exists on the host.
    def ask():
        viewer=launch(True,'--view')
        send(viewer,ip='192.168.88.1',mode='request',secret='',expected=ida)
        request=event(hub,'control_request')
        assert request['peer']==idb and request['ip']=='192.168.88.2'
        assert not select.select([viewer.stdout],[],[],.15)[0]
        return viewer,request
    viewer,request=ask()
    send(hub,op='close',sid=request['sid'])
    assert event(hub,'closed')['sid']==request['sid']
    assert viewer.wait(timeout=5)!=0 and viewer.stdout.read(1)==b'E'
    time.sleep(3)
    viewer,request=ask()
    host=launch(False,request['local'],'--request')
    send(host,remote=request['ip'],expected=request['peer'])
    ready=line(host).split()
    assert ready[0]=='REQUEST_READY' and len(ready[1])==64
    send(hub,op='permit_control',sid=request['sid'],key=ready[1])
    assert event(hub,'closed')['sid']==request['sid']
    assert line(host)=='ADMITTED 192.168.88.2 1 request'
    assert line(host)=='CONNECTED 1'
    assert packet(viewer)[0]==b'I'
    send(viewer,t='stop')
    assert viewer.wait(timeout=6)==0 and host.wait(timeout=6)==0
    assert not store('identity')['verified'] and not store('identity',True)['verified']
    print('IP-only control denied, then approved for one session without any grant')

def trust_cycle():
    """The Linux controller must persist only a consented, user-private binding."""
    def helper(mode,value=None):
        return json.loads(subprocess.check_output([os.environ['LAB_BIN'],mode],
                            input=json.dumps(value).encode()+b'\n',env=profile(True)))
    keys=helper('--keys')
    password='access-lab-sample'
    record=helper('--password',password)
    base=Path(profile(True)['XDG_CONFIG_HOME'])/'mini-remote'/'trusted'
    allowed=[]
    for method,decision,new in [('enroll_password','YES',True),('enroll_password','TRUST',False),('trusted',None,True),('trusted',None,False),('enroll_password','TRUST',True),('trusted',None,True)]:
        host=launch(False,'192.168.88.1','--access')
        # An older launcher has no definitive reason for rejecting a key.
        removed=decision=='TRUST' and new
        send(host,keys=keys,allowed=[] if removed else allowed,password=record)
        status=line(host).split()
        assert status[0]=='READY'
        saved = keys['public'] if (base/keys['public']).exists() else ''
        if removed:
            previous=launch(True,'--view')
            send(previous,ip='192.168.88.1',id=saved,secret='',mode='trusted',identity=True,expected=ida)
            assert previous.wait(timeout=5)!=0 and previous.stdout.read(1)==b'E'
            assert helper('--known')==[saved]
        viewer=launch(True,'--view')
        send(viewer,ip='192.168.88.1',id=saved,secret=password if decision else '',mode=method,identity=new,expected=ida if new else '')
        if decision:
            approval=line(host).split()
            assert approval[:2]==['APPROVE','bind_password']
            host.stdin.write(f'{decision} {approval[-1]}\n'.encode())
            if decision=='TRUST':
                if saved:
                    assert approval[3]==allowed[0], 'reapplying must not create a duplicate grant'
                else:
                    allowed.append(approval[3])
        assert line(host).startswith('ADMITTED ')
        assert line(host)=='CONNECTED 1'
        while True:
            tag,data=packet(viewer)
            if tag==b'I':
                break
            assert tag==b'J' and json.loads(data)['t']=='access_once'
        if decision=='YES':
            assert not helper('--known')
        else:
            assert helper('--known')==[keys['public']]
            assert (base/keys['public']).stat().st_mode & 0o777 == 0o600
        send(viewer,t='stop')
        viewer.wait(timeout=6)
        host.wait(timeout=6)
        if method=='trusted' or (new and decision=='TRUST'):
            assert store('identity',True)['verified'][ida]=='binding'
            assert store('identity')['verified'][idb]=='binding'
    # A managed listener knows the difference between pause and removal.
    def listen(devices,blocked=(),host_keys=keys):
        host=launch(False,'192.168.88.1','--access')
        send(host,keys=host_keys,password=record,
             permissions=dict(trust=True,devices=devices,blocked=blocked))
        assert line(host)=='READY'
        return host
    def login(env=None):
        viewer=launch(True,'--view',env=env)
        send(viewer,ip='192.168.88.1',mode='trusted',id=keys['public'],secret='',identity=True,expected=ida)
        return viewer
    def rejected(viewer):
        assert viewer.wait(timeout=6)!=0 and viewer.stdout.read(1)==b'E'
        return viewer.stdout.read()[4:].decode()
    def connected(host,viewer):
        assert line(host).startswith('ADMITTED ') and line(host)=='CONNECTED 1'
        assert packet(viewer)[0]==b'I'
        send(viewer,t='stop')
        assert viewer.wait(timeout=6)==0 and host.wait(timeout=6)==0
    saved_file=base/keys['public']
    original=saved_file.read_bytes()
    assert '移除' not in rejected(login()) and saved_file.read_bytes()==original
    host=listen({},host_keys=helper('--keys'))
    assert '已移除' not in rejected(login()) and saved_file.read_bytes()==original
    host.stdin.close()
    host.wait(timeout=6)
    original_key=allowed[0]
    other_key=helper('--keys')
    peers={original_key:'B',other_key['public']:'C'}
    host=listen(peers,[original_key])
    assert '暂停' in rejected(login())
    assert json.loads(saved_file.read_bytes())['paused'] and helper('--known')==[keys['public']]
    host.stdin.close()
    host.wait(timeout=6)
    connected(listen(peers), login())
    assert not json.loads(saved_file.read_bytes()).get('paused')
    # Bypass both launchers. A second worker must not create another session
    # or a trust prompt, even if it switches to a different login method.
    host=listen(peers)
    original_view=login()
    assert line(host).startswith('ADMITTED ') and line(host)=='CONNECTED 1'
    assert packet(original_view)[0]==b'I'
    previous_binding=saved_file.read_bytes()
    rejected(login())
    repeat=launch(True,'--view')
    send(repeat,ip='192.168.88.1',mode='enroll_password',secret=password,identity=True,expected=ida)
    rejected(repeat)
    assert saved_file.read_bytes()==previous_binding
    assert original_view.poll() is None and host.poll() is None
    send(original_view,t='stop')
    assert original_view.wait(timeout=6)==0 and host.wait(timeout=6)==0
    connected(listen(peers), login())
    print('Duplicate login and enrollment refused without interrupting the original, reconnect passed')
    del peers[original_key]
    host=listen(peers)
    assert '已移除' in rejected(login())
    assert not saved_file.exists() and not helper('--known')
    # Another controller with its own identity, even on the same address,
    # remains authorized. Never copy its credentials into the first profile.
    third=dict(os.environ,XDG_CONFIG_HOME=str(root/'third-cfg'),XDG_DATA_HOME=str(root/'third-store'))
    subprocess.run([os.environ['LAB_BIN'],'--storage'],env=third,input=b'{"op":"initialize"}\n',
                   stdout=subprocess.DEVNULL,check=True)
    third_file=Path(third['XDG_CONFIG_HOME'])/'mini-remote'/'trusted'/keys['public']
    third_file.parent.mkdir(mode=0o700)
    with third_file.open('x') as f:
        third_file.chmod(0o600)
        json.dump(other_key,f)
    connected(host,login(third))
    assert not helper('--known') and third_file.exists()
    # Losing the final grant on a password-enabled host behaves identically.
    host=listen({})
    assert '已移除' in rejected(login(third)) and not third_file.exists()
    host.stdin.close()
    host.wait(timeout=6)
    peers.clear()
    # New approval, fresh binding, followed by an ordinary trusted login.
    host=listen(peers)
    viewer=launch(True,'--view')
    send(viewer,ip='192.168.88.1',mode='enroll_password',secret=password,identity=True,expected=ida)
    review=line(host).split()
    assert review[:2]==['APPROVE','bind_password']
    host.stdin.write(f'TRUST {review[-1]}\n'.encode())
    grant=line(host).split()
    assert grant[:2]==['PERSIST',review[-1]] and grant[2] not in (original_key,other_key['public'])
    allowed=[grant[2]]
    peers[grant[2]]='B'
    host.stdin.write(f'SAVED {review[-1]}\n'.encode())
    connected(host,viewer)
    connected(listen(peers),login())
    print('Offline, wrong host, pause, resume, selective removal, independent login and new enrollment passed')
    # Isolate the downgrade tests from all real desktop profiles. A lab peer
    # with a fresh identity is not entitled to the old authenticated session.
    assert root.name.startswith('tmp.') and os.environ['LAB_IP']=='192.168.88.1'
    assert store('unverify', True, peer=ida)
    assert ida not in store('identity',True)['verified']
    assert helper('--known')==[keys['public']]
    host=launch(False,'192.168.88.1','--access')
    send(host,keys=keys,allowed=allowed,confirm=False)
    assert line(host).startswith('READY')
    # Legacy prefix alone must be rejected before Noise for a pinned public key.
    probe = ('import socket,sys; s=socket.create_connection(("192.168.88.1",47321),timeout=3); '
             's.sendall(b"T"+bytes.fromhex(sys.argv[1])); assert not s.recv(1)')
    subprocess.run(['nsenter','-t',os.environ['OTHER_NS'],'-n','/usr/bin/python3','-c',probe,allowed[-1]],check=True)
    viewer=launch(True,'--view')
    send(viewer,ip='192.168.88.1',mode='trusted',id=keys['public'],secret='',identity=True)
    assert viewer.wait(timeout=6)!=0 and not select.select([host.stdout],[],[],.25)[0]
    assert store('identity_rotate',True,owner=idb,rotate=True)
    assert store('identity',True)['id']==idb
    assert store('initialize',True)
    assert store('identity',True)['id']!=idb and not store('identity',True)['verified']
    assert helper('--known')==[keys['public']]
    host.stdin.close()
    host.wait(timeout=6)
    assert helper('--forget',keys['public'])
    assert not helper('--known')
    print('Code once, legacy migration, enrollment, pinning, downgrade refusal, unverify, rotation and forget passed')

try:
    def store(op, other=False, **fields):
        return json.loads(subprocess.check_output([os.environ['LAB_BIN'],'--storage'],
            input=json.dumps(dict(op=op,**fields)).encode()+b'\n',stderr=subprocess.DEVNULL,env=profile(other)))
    assert store('initialize') and store('initialize',True)
    ida=store('identity')['id']
    idb=store('identity',True)['id']
    assert ida!=idb
    control_chain()
    assert store('history_policy')==dict(chat=True,transfer=False,connection=False,days=0)
    a=launch(False,'--conversation')
    b=launch(True,'--conversation')
    # Both helpers should accept incoming invitations without a UI toggle.
    event(a,'listen_ready')
    event(b,'listen_ready')
    ip_only(a)
    # A targeted connection must fail before ready or any user data.
    send(b,op='connect',ip='192.168.88.1',expected='mr1-'+'2'*64)
    mismatch=event(b,'closed')
    assert mismatch['identity_error'] and mismatch['conflict']['actual']==ida and event(a,'closed')['failed']
    assert not store('history_list') and not store('history_list',True)
    send(b,op='connect',ip='192.168.88.1',identity=False)
    old_a=event(a,'ready')
    old_b=event(b,'ready')
    assert not old_a.get('peer') and not old_b.get('peer')
    send(b,op='close',sid=old_b['sid'])
    event(a,'closed')
    event(b,'closed')
    send(b,op='connect',ip='192.168.88.1')
    aa=event(a,'ready')
    bb=event(b,'ready')
    assert 'code' not in aa and 'code' not in bb and aa['sid']!=bb['sid']
    def left(op,**v):send(a,sid=aa['sid'],op=op,**v)
    def right(op,**v):send(b,sid=bb['sid'],op=op,**v)
    text='设备会话 · 第一行\nhttps://example.org'
    left('text',text=text)
    assert event(a,'text')['out'] and event(b,'text')['text']==text
    assert aa['peer']==idb and bb['peer']==ida and not aa['verified'] and not bb['verified']
    left('close')
    event(a,'closed')
    event(b,'closed')
    send(a,op='connect',ip='192.168.88.2',expected=idb)
    aa=event(a,'ready')
    bb=event(b,'ready')
    assert aa['peer']==idb and bb['peer']==ida
    left('text',text=text)
    assert event(a,'text')['out'] and event(b,'text')['text']==text
    left('verify_show')
    display=event(a,'verify_code')
    ask=event(b,'verify_request')
    assert 'code' not in ask
    right('verify_input',token=ask['token'],code='00000001' if display['code']=='00000000' else '00000000')
    event(a,'verify_failed')
    event(b,'verify_failed')
    left('verify_show')
    display=event(a,'verify_code')
    ask=event(b,'verify_request')
    right('verify_input',token=ask['token'],code=display['code'])
    confirm=event(a,'verify_confirm')
    assert not store('identity')['verified']
    left('verify_approve',token=confirm['token'])
    assert event(a,'verified')['peer']==idb and event(b,'verified')['peer']==ida
    assert store('identity')['verified'][idb]=='code'
    assert store('identity',True)['verified'][ida]=='code'
    assert not list(root.glob('mini-remote/trusted/*'))
    src=root/'资料.txt'
    # Cross two complete credit windows and verify the short final record.
    src.write_bytes(os.urandom(4*1024*1024+17))
    dest=root/'received'
    dest.mkdir()
    image=Path('docs/help/images/windows-devices.png').resolve()
    left('file',path=str(image))
    picture=event(b,'file')
    assert picture['image'] and event(a,'file')['image']
    event(a,'started')
    assert event(b,'done')['picture']
    assert event(a,'done')['picture']
    assert not list(dest.iterdir())
    right('copy_image',id=picture['id'])
    assert event(b,'copy_image')['data'].startswith('iVBOR')
    assert not list(dest.iterdir())
    right('save_image',id=picture['id'],dir=str(dest))
    assert event(b,'saved')['name']==image.name
    copied=dest/image.name
    assert image.read_bytes()==copied.read_bytes()
    right('save_image',id=picture['id'],dir=str(dest),name='另存原图.png')
    assert Path(event(b,'saved')['path']).read_bytes()==image.read_bytes()
    right('save_image',id=picture['id'],dir=str(dest))
    assert event(b,'saved')['name']==image.stem+' (1).png'
    # Independent helper processes read encrypted data from both peers after startup.
    for who in (aa,bb):
        rows=store('history_list',who is bb,session=who['sid'])
        assert len(rows)==2 and rows[0]['media'] and rows[1]['data']['text']==text
        assert store('history_image',who is bb,id=rows[0]['id']).startswith('iVBOR')
        timeline=store('history_list',who is bb,peer=who['peer'])
        assert len(timeline)==3 and [r['data']['verified'] for r in timeline]==[True,False,False]
        assert len({r['data']['session'] for r in timeline})==2
    print('Both directions share one timeline before and after optional identity verification')
    restored=store('history_save',True,id=rows[0]['id'],dir=str(dest))
    assert Path(restored['path']).read_bytes()==image.read_bytes()
    assert store('history_set', policy=dict(chat=True,transfer=True,connection=True,days=30))
    assert store('history_set',True,policy=dict(chat=True,transfer=True,connection=True,days=30))
    files=set(dest.iterdir())
    right('file',path=str(src))
    file=event(a,'file')
    assert file['name']==src.name and set(dest.iterdir())==files
    assert 'source' not in file and 'path' not in file
    origin=event(b,'file')
    assert origin['id']==file['id'] and origin['source']==str(src)
    assert not select.select([b.stdout],[],[],.15)[0], 'file transfer started without consent'
    left('accept',id=file['id'],dir=str(dest),name='../escape.txt')
    assert event(a,'error')['retry']
    assert set(dest.iterdir())==files and not (root/'escape.txt').exists()
    left('accept',id=file['id'],dir=str(dest),name='验收资料.txt')
    event(a,'started')
    event(b,'started')
    downloaded=event(a,'done')
    assert 'path' not in event(b,'done')
    assert src.read_bytes()==(dest/'验收资料.txt').read_bytes()
    left('save_copy',id=file['id'],dir=str(dest),name='验收资料.txt',source=downloaded['path'],size=file['size'])
    saved=event(a,'saved')
    assert saved['name']=='验收资料 (1).txt' and Path(saved['path']).read_bytes()==src.read_bytes()
    left('screen',screen=1)
    sid=event(a,'screen')['id']
    assert event(b,'screen')['id']==sid
    right('answer',id=sid,yes=True)
    assert event(a,'answer')['yes']
    host=launch(False,aa['local'],'--watch')
    displays=json.loads(subprocess.check_output([os.environ['LAB_BIN'],'--audio-settings']))['displays']
    def source(who):
        return dict(expected=who['peer'],binding=who['binding'],invite=sid,display=displays[0]['id'])
    send(host,remote=aa['ip'],screen=displays[0],source=source(aa))
    ready=line(host).split()
    assert ready[0]=='WATCH_READY'
    left('ticket',id=sid,key=ready[1])
    key=event(b,'ticket')['key']
    viewer=launch(True,'--view')
    send(viewer,ip=bb['ip'],secret=key,mode='watch',source=source(bb))
    assert line(host).endswith('1 watch')
    assert line(host)=='CONNECTED 1'
    got_display=got_video=False
    for _ in range(80):
        tag,data=packet(viewer)
        if tag==b'J':
            m=json.loads(data)
            if m['t']=='text_capability':
                assert not m['supported']
            if m['t']=='displays':
                assert len(m['list'])==1 and not m['dual'] and m['list'][0]['id']==1
                got_display=True
                send(viewer,t='view',id=1,quality='high')
            elif m['t']=='ready':
                assert m['id']==1
                epoch=m['epoch']
            elif m['t']=='selected':
                assert got_video
                break
        elif tag==b'V' and not got_video:
            assert got_display and len(data)>64
            got_video=True
            send(viewer,t='ack',epoch=epoch)
    else:
        raise AssertionError('no rendered view')
    send(viewer,t='stop')
    assert viewer.wait(timeout=10)==0
    assert host.wait(timeout=10)==0
    right('text',text='屏幕已关闭')
    assert event(a,'text')['text']=='屏幕已关闭'
    event(b,'text')
    right('close')
    event(a,'closed')
    left('save_copy',id=file['id'],dir=str(dest),name='离线副本.txt',source=downloaded['path'],size=file['size'])
    assert Path(event(a,'saved')['path']).read_bytes()==src.read_bytes()
    print('Two isolated LAN peers: direct messages, inline image, accepted file, view-only WebRTC and chat after disconnect passed')
    assert all(len(store('history_list',side,kind='connection'))==1 for side in (True,False))
    assert any(r['data']['name']==src.name for r in store('history_list',kind='transfer'))
    assert store('history_clear',kind='chat') and not store('history_list',kind='chat')
    assert copied.read_bytes()==image.read_bytes()
    print('Encrypted chat, image, connection and transfer history, isolated cleanup passed')
    trust_cycle()
finally:
    for child in children:
        child.stdin.close()
        if child.poll() is None:
            child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
