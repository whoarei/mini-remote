"""Run only in test-access.sh's disposable network namespace and Xvfb."""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import select
import subprocess
import time

root = Path(os.environ['XDG_CONFIG_HOME'])
binary = root / 'mini-host'
assert (root / 'check').is_file() and os.environ['DISPLAY'] != ':0'
assert len(subprocess.check_output(['ip', '-o', 'link']).splitlines()) == 2
assert '192.168.88.1/24' in subprocess.check_output(['ip', 'addr', 'show', 'test0'], text=True)


def profile(name):
    return dict(os.environ, XDG_CONFIG_HOME=str(root / name), XDG_DATA_HOME=str(root / name / 'data'))


def start(*args, **kwargs):
    child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, **kwargs)
    def stop():
        child.stdin.close()
        if child.poll() is None:
            child.terminate()
        child.wait(timeout=4)
    stack.callback(stop)
    return child


def line(child, timeout=9):
    assert select.select([child.stdout], [], [], timeout)[0], 'No response'
    result = child.stdout.readline()
    assert result, child.poll()
    return result


def send(child, **data):
    child.stdin.write(json.dumps(data)+'\n')
    child.stdin.flush()


def helper(side, action, value=None):
    return json.loads(subprocess.check_output([*prefix[side], binary, action], env=profile(side),
                                              input=json.dumps(value)+'\n', text=True, timeout=6))


with ExitStack() as stack:
    other = start('unshare', '-n', 'sleep', '100')
    time.sleep(.15)
    prefix = {'host': [], 'client': ['nsenter', '-t', str(other.pid), '-n']}
    def ip(side, *args):
        subprocess.run([*prefix[side], 'ip', *args], check=True)

    # A host route in each direction. Neither address shares a subnet.
    server, client = '10.41.0.1', '10.42.0.2'
    ip('host', 'link', 'add', 'left', 'type', 'veth', 'peer', 'name', 'right')
    ip('host', 'link', 'set', 'right', 'netns', str(other.pid))
    ip('client', 'link', 'set', 'lo', 'up')
    for side, dev, local, peer in [('host', 'left', server, client), ('client', 'right', client, server)]:
        ip(side, 'addr', 'add', local+'/32', 'dev', dev)
        ip(side, 'link', 'set', dev, 'multicast', 'off', 'up')
        ip(side, 'route', 'add', peer+'/32', 'dev', dev)
        helper(side, '--storage', {'op': 'initialize'})
        assert helper(side, '--direct-peers')['addresses'] == []
        assert 'error' in helper(side, '--direct-peers', local)

    chat = start(binary, '--conversation', env=profile('host'))
    assert json.loads(line(chat))['t'] == 'listen_ready'
    caller = start(*prefix['client'], binary, '--conversation', env=profile('client'))
    assert json.loads(line(caller))['t'] == 'listen_ready'
    assert helper('client', '--needs-direct', server)
    def ask(sid):
        send(caller, op='direct_add', sid=sid, value=server)
        for waiting in (False, True):
            progress = json.loads(line(caller))
            assert progress == dict(t='direct_progress', sid=sid, ip=server, waiting=waiting), progress
        event = json.loads(line(chat))
        assert event['t']=='direct_request' and event['ip']==client and event['peer'].startswith('mr1-')
        return event['sid']

    def answer(sid, allow):
        send(chat, op='direct_reply', sid=sid, allow=allow, ip='10.99.10.1')
        end = json.loads(line(chat))
        assert end['t']=='direct_end' and end['accepted'] is allow
        result = json.loads(line(caller))
        assert result['t']=='direct_result' and bool(result['error']) != allow, result

    denied = ask('d-denied')
    assert not helper('client', '--direct-peers')['addresses']
    assert not helper('host', '--direct-peers')['addresses']
    assert not helper('host', '--direct-status')
    send(caller,op='connect',ip=server,identity=True)
    assert json.loads(line(caller))['t']=='closed'
    assert not select.select([chat.stdout],[],[],.15)[0]
    answer(denied, False)
    assert not helper('client', '--direct-peers')['addresses']
    assert not helper('host', '--direct-peers')['addresses']
    time.sleep(3.1)
    cancelled = ask('d-cancelled')
    send(caller, op='close', sid='d-cancelled')
    assert json.loads(line(caller))['error']
    assert json.loads(line(chat)) == dict(t='direct_end', sid=cancelled, ip=client, accepted=False)
    assert not helper('client', '--direct-peers')['addresses']
    assert not helper('host', '--direct-peers')['addresses']
    time.sleep(3.1)
    if os.getenv('LAB_DIRECT_EXPIRY'):
        expired = ask('d-expired')
        assert json.loads(line(chat, 50)) == dict(t='direct_end',sid=expired,ip=client,accepted=False)
        assert '45 秒' in json.loads(line(caller))['error']
        assert not helper('host','--direct-peers')['addresses']
        assert not helper('client','--direct-peers')['addresses']
        print('Direct request expired after 45 seconds without any saved address')
    accepted = ask('d-accepted')
    answer(accepted, True)
    assert helper('client', '--direct-peers')['addresses'] == [server]
    assert helper('host', '--direct-peers')['addresses'] == [client]
    print('One-sided direct request, denial, cancellation, explicit acceptance and actual source IP passed')
    assert not helper('client', '--needs-direct', server)
    assert 'error' in helper('host', '--direct-peers', '8.8.8.8')
    idle, = helper('client', '--nearby')
    assert idle['ip'] == server and idle['idle'] and idle['chat_reachable']
    status, = helper('client', '--direct-status')
    assert status['source'] == client and status['device']['chat_reachable']
    invitation = start(binary, server, '--invite', env=profile('host'))
    send(invitation)
    tag, code, _ = line(invitation).split()
    assert tag == 'PAIR'
    device, = helper('client', '--nearby')
    assert device['index'] == code[:2] and device['ip'] == server
    assert device['control_reachable'] and device['chat_reachable']
    assert not select.select([chat.stdout, invitation.stdout], [], [], .2)[0]
    send(caller, op='connect', ip=server, identity=True)
    assert json.loads(line(caller))['t'] == json.loads(line(chat))['t'] == 'ready'
    # Auto-resolve by code alone and complete authentication. The lab has
    # no video backend, so stop at the host's authenticated admission event.
    viewer = start(*prefix['client'], binary, '--view', env=profile('client'))
    send(viewer, mode='code', ip='', code=code)
    assert line(invitation).strip() == f'PAIRED {client} 1 code'
    assert helper('host', '--direct-remove', client)['addresses'] == []
    assert helper('client', '--direct-status') == [dict(ip=server,local=False,source=client,device=None)]
    assert helper('client', '--nearby') == []
    assert not select.select([chat.stdout], [], [], .2)[0], 'Passive discovery prompted the user'
    print('Routed discovery, opt-in, chat, invitation visibility and removal passed')

    # A live multicast record alone cannot establish chat reachability.
    assert helper('client', '--direct-peers', '')['addresses'] == []
    chat.stdin.close()
    chat.wait(timeout=4)
    for side, dev, old, addr in [('host', 'left', server, '10.43.0.1'), ('client', 'right', client, '10.43.0.2')]:
        ip(side, 'addr', 'del', old+'/32', 'dev', dev)
        ip(side, 'addr', 'add', addr+'/24', 'dev', dev)
        ip(side, 'link', 'set', dev, 'multicast', 'on')
    start(binary, '--presence', env=profile('host'))
    # Allow membership reports and the first multicast announcement.
    idle, = helper('client', '--nearby') or helper('client', '--nearby')
    assert idle['ip'] == '10.43.0.1' and idle['idle'] and not idle['chat_reachable']
    restored = start(binary, '--conversation', env=profile('host'))
    assert json.loads(line(restored))['t'] == 'listen_ready'
    idle, = helper('client', '--nearby')
    assert idle['ip'] == '10.43.0.1' and idle['chat_reachable']
    print('Multicast discovery with an unavailable and a recovered chat listener passed')
