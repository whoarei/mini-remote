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
def launch(other,*args):
    prefix=['nsenter','-t',os.environ['OTHER_NS'],'-n'] if other else []
    p=subprocess.Popen(prefix+[os.environ['LAB_BIN'],*args],stdin=subprocess.PIPE,stdout=subprocess.PIPE,bufsize=0)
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

def trust_cycle():
    """The Linux controller must persist only a consented, user-private binding."""
    def helper(mode,value=None):
        return json.loads(subprocess.check_output([os.environ['LAB_BIN'],mode],
                            input=json.dumps(value).encode()+b'\n'))
    keys=helper('--keys')
    password='access-lab-sample'
    record=helper('--password',password)
    base=Path(os.environ['XDG_CONFIG_HOME'])/'mini-remote'/'trusted'
    allowed=[]
    for method,decision in [('enroll_code','YES'),('enroll_password','TRUST'),('trusted',None)]:
        standby=method!='enroll_code'
        host=launch(False,'192.168.88.1','--access' if standby else '--invite')
        send(host,keys=keys,allowed=allowed,password=record if standby else None,confirm=False)
        status=line(host).split()
        assert status[0]==('READY' if standby else 'PAIR')
        viewer=launch(True,'--view')
        send(viewer,ip='192.168.88.1',id=keys['public'],code=password if standby else status[1],mode=method)
        if decision:
            approval=line(host).split()
            assert approval[:2]==['APPROVE','bind_password' if standby else 'bind_code']
            host.stdin.write(f'{decision} {approval[-1]}\n'.encode())
            if decision=='TRUST':
                allowed.append(approval[3])
        assert line(host).startswith('PAIRED ')
        assert line(host)=='CONNECTED 1'
        while True:
            tag,data=packet(viewer)
            if tag==b'I':
                break
            assert tag==b'J' and json.loads(data)['t']=='access_once'
        if method=='enroll_code':
            assert not helper('--known')
        else:
            assert helper('--known')==[keys['public']]
            assert (base/keys['public']).stat().st_mode & 0o777 == 0o600
        send(viewer,t='stop')
        viewer.wait(timeout=6)
        host.wait(timeout=6)
    assert helper('--forget',keys['public'])
    assert not helper('--known')
    print('Linux controller: code once, password enrollment, trusted reconnect and forget passed')

try:
    a=launch(False,'--conversation')
    b=launch(True,'--conversation')
    # Both helpers should accept incoming invitations without a UI toggle.
    event(a,'listen_ready')
    event(b,'listen_ready')
    send(b,op='connect',ip='192.168.88.1')
    aa=event(a,'ready')
    bb=event(b,'ready')
    assert 'code' not in aa and 'code' not in bb and aa['sid']!=bb['sid']
    def left(op,**v):send(a,sid=aa['sid'],op=op,**v)
    def right(op,**v):send(b,sid=bb['sid'],op=op,**v)
    text='设备会话 · 第一行\nhttps://example.org'
    left('text',text=text)
    assert event(a,'text')['out'] and event(b,'text')['text']==text
    src=root/'资料.txt'
    src.write_bytes(os.urandom(1024*128+17))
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
    send(host,remote=aa['ip'],screen=displays[0])
    ready=line(host).split()
    assert ready[0]=='WATCH_READY'
    left('ticket',id=sid,key=ready[1])
    key=event(b,'ticket')['key']
    viewer=launch(True,'--view')
    send(viewer,ip=bb['ip'],code=key,mode='watch')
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
