"""An actual viewer and host on two mutually unroutable networks, plus mini-relay.

Run under unshare -Urn. Only synthetic video and an Xvfb root receive input.
LAB_BIN, LAB_RELAY and LAB_FRAME must be absolute paths. See docs/relay.md.
"""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import secrets
import select
import shutil
import signal
import socket
import subprocess as sp
import sys
import tempfile
import time

RELAY = '192.0.2.1'
HOST = '192.0.2.2'
VIEWER = '198.51.100.2'
PORT = 47324
binary = os.environ['LAB_BIN']
relay = os.environ['LAB_RELAY']
if sys.argv[1:] == ['--wsl-viewer']:
    # Export exactly one relay connection on the WSL virtual adapter. The
    # desktop, test credentials and control port stay in private namespaces.
    import ipaddress
    ip = json.loads(sp.check_output(['ip','-j','-4','addr','show','eth0']))[0]['addr_info'][0]['local']
    assert ipaddress.IPv4Address(ip).is_private and not sys.stdout.isatty()
    entry = socket.socket()
    entry.bind((ip, 0))
    entry.listen(1)
    entry.set_inheritable(True)
    os.environ['LAB_RELAY_FD'] = str(entry.fileno())
    os.execlp('unshare', 'unshare', '-Urn', sys.executable, __file__)
assert os.geteuid() == 0 and os.environ.get('LAB_FRAME')
assert [dev['ifname'] for dev in json.loads(sp.check_output(['ip', '-j', 'link']))] == ['lo']
assert all(Path(os.environ[k]).is_absolute() for k in ('LAB_BIN', 'LAB_RELAY', 'LAB_FRAME'))


def checked(*args):
    sp.run(args, check=True)


def cleanup(proc):
    if proc.poll() is None:
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(2)
        except sp.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()


def launch(*args, **kwargs):
    p = sp.Popen(args, start_new_session=True, text=True, bufsize=1, **kwargs)
    stack.callback(cleanup, p)
    return p


def namespace(n, gateway, ip):
    process = launch('unshare', '-n', 'sleep', '90')
    for _ in range(100):
        if os.readlink('/proc/self/ns/net') != os.readlink(f'/proc/{process.pid}/ns/net'):
            break
        time.sleep(.01)
    else:
        raise TimeoutError('namespace startup')
    ns = ['nsenter', '-t', str(process.pid), '-n']
    checked('ip', 'link', 'add', n, 'type', 'veth', 'peer', 'name', 'eth0')
    checked('ip', 'link', 'set', 'eth0', 'netns', str(process.pid))
    checked('ip', 'addr', 'add', gateway+'/30', 'dev', n)
    checked('ip', 'link', 'set', n, 'up')
    checked(*ns, 'ip', 'link', 'set', 'lo', 'up')
    checked(*ns, 'ip', 'addr', 'add', ip+'/30', 'dev', 'eth0')
    checked(*ns, 'ip', 'link', 'set', 'eth0', 'up')
    if os.getenv('LAB_RELAY_WAN') == '1':
        for cmd, link in [([],n), (ns,'eth0')]:
            checked(*cmd, 'tc', 'qdisc', 'add', 'dev',link, 'root','netem',
                    'delay','20ms','3ms','loss','0.2%')
    if gateway != RELAY:
        checked(*ns, 'ip', 'route', 'add', RELAY+'/32', 'via', gateway)
    return ns


def helper(ns, env, op, arg):
    return json.loads(sp.check_output([*ns, binary, op], input=json.dumps(arg)+'\n',
                                      text=True, env=env, timeout=10))


def profile(name):
    root = temp/name
    root.mkdir(mode=0o700)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root),
               XDG_RUNTIME_DIR=str(root), XDG_DATA_HOME=str(root/'data'),
               XDG_STATE_HOME=str(root/'state'), GDK_BACKEND='x11',
               NO_AT_BRIDGE='1', GSETTINGS_BACKEND='memory')
    for key in ('DBUS_SESSION_BUS_ADDRESS', 'WAYLAND_DISPLAY', 'DISPLAY'):
        env.pop(key, None)
    helper([], env, '--storage', {'op': 'initialize'})
    return env


def until(check, seconds=8):
    start = time.monotonic()
    while time.monotonic() - start < seconds:
        value = check()
        if value:
            return value
        time.sleep(.08)
    raise TimeoutError('expected relay or viewer state')


def start_server():
    proc = launch(relay, 'serve', f'{RELAY}:{PORT}', str(file), stdout=sp.PIPE)
    assert 'TCP' in proc.stdout.readline()
    return proc


def online():
    return helper(host_ns, host_env, '--relay-status', registration)


def start_host():
    Path(host_env['MINI_CAPTURE_SOCKET']).unlink(missing_ok=True)
    peer = launch(*host_ns, 'xvfb-run', '-a', '-s', '-noreset -screen 0 640x480x24 -nolisten tcp',
                  'sh', '-ec', 'stdbuf -oL xev -root -event keyboard -event mouse >"$EVENTS" 2>/dev/null & '
                  'exec /usr/bin/python3 build/test-linux-peer.py 2>>"$HOME/host.log"',
                  env=host_env, stdin=sp.PIPE, stdout=sp.PIPE)
    invite, password = json.loads(next(line for line in peer.stdout if line.startswith('["mini-remote:relay:')))
    assert invite.startswith('mini-remote:relay:1:') and registration not in invite
    until(online)
    return peer, invite, password


def output(p):
    for line in p.stdout:
        if line.startswith('{"event":'):
            print(line, end='', file=sys.stderr)
        else:
            yield line


def command(p, cmd, **kwargs):
    p.stdin.write('CLI 1 '+json.dumps(dict(cmd=cmd, **kwargs))+'\n')
    for line in output(p):
        if line.startswith('CLI 1 '):
            return json.loads(line.split(' ', 2)[2])
        assert line.startswith('STATS '), line
    raise RuntimeError('viewer closed')


def viewer(code, secret, fail=None, env=None):
    req = dict(clientId='c1', ip=RELAY, relay=code, mode='password' if secret else 'trusted',
               secret=secret, identity=True, expected=code.split(':')[-2], id=code.split(':')[-1])
    p = launch(*view_ns, 'xvfb-run', '-a', '-s', '-nolisten tcp',
               'sh', '-c', 'exec dbus-run-session -- "$@" 2>>"$HOME/viewer.log"', 'viewer',
               sys.executable, '-I', '-u', str(bridge), '--worker',
               env=env or view_env, stdin=sp.PIPE, stdout=sp.PIPE)
    p.stdin.write(json.dumps(req)+'\nTHEME 0\n')
    line = next(output(p), '')
    if fail:
        assert fail in line and p.wait(8) != 0, line
        print('Rejected:',line.strip(),flush=True)
        return
    assert line.strip() == f'CONNECTED {RELAY}', line
    stats = until(lambda: (s if (s := command(p, 'client.stats')).get('view_ready') else None))
    assert (stats['width'], stats['height'], stats['codec']) == (640, 480, 'h264')
    return p, stats


def run():
    server = start_server()
    assert not online()
    trusted = profile('trusted')
    keys = helper(view_ns, trusted, '--keys', None)
    host_env['LAB_TRUSTED'] = keys['public']
    peer, invite, password = start_host()
    cleanup(server)
    server = start_server()
    until(online)
    print('Host automatically registered after a relay restart', flush=True)
    viewer(invite, secrets.token_urlsafe(24), fail='远控验证失败')
    until(online)
    time.sleep(1.1)
    fields = invite.split(':')
    fields[-2] = 'mr1-' + 'a3'*32
    viewer(':'.join(fields), password, fail='身份已变化')
    assert not (Path(host_env['HOME'])/'encoders').exists()
    print('Wrong password and mismatched host identity rejected before capture', flush=True)
    until(online)
    time.sleep(2.1)
    p, stats = viewer(invite, password)
    reply = command(p, 'client.input', generation=stats['generation'],
                    events=[dict(button=1, x=16384, y=32768, down=down) for down in [True, False]]
                    + [dict(scan=30, down=down) for down in [True, False]])
    assert reply.get('accepted'), reply
    until(lambda: all(s in events.read_text() for s in
                      ['ButtonPress event', 'ButtonRelease event', '160,240',
                       'KeyPress event', 'KeyRelease event', 'keycode 38 ']))
    print('H.264 decoded, first frame acknowledged, Xvfb verified mouse and keyboard', flush=True)
    if os.getenv('LAB_RELAY_WAN') == '1':
        # Keep the registration parked through a complete heartbeat interval
        # while this independent media session transmits new frames.
        samples = []
        for _ in range(12):
            time.sleep(1)
            samples.append(command(p,'client.stats'))
        assert all(s['input_ready'] and s['frame_age_ms'] < 1000 for s in samples)
        assert all(s['fps'] > 0 for s in samples[1:])
        print('WAN simulation, 12 samples, mean FPS %.1f, mean application RTT %.1f ms' % (
            sum(s['fps'] for s in samples)/12, sum(s['rtt_ms'] for s in samples)/12), flush=True)
    until(online)
    bindings = Path(trusted['HOME']) / 'mini-remote' / 'trusted'
    bindings.mkdir(exist_ok=True,mode=0o700)
    with (bindings/fields[-1]).open('x') as credential:
        os.fchmod(credential.fileno(), 0o600)
        json.dump(keys, credential)
    other, observer = viewer(invite, '', env=trusted)
    assert not observer['input_ready'] and observer['control']['mode'] in ('idle', 'busy')
    assert command(other, 'client.input', generation=observer['generation'],
                   events=[dict(scan=30, down=True)])['error'] == 'busy'
    assert command(p, 'client.stats')['input_ready']
    assert command(other, 'client.control', action='take')['requested']
    until(lambda: command(other, 'client.stats')['input_ready'])
    until(lambda: not command(p, 'client.stats')['input_ready'])
    assert command(p, 'client.control', action='take')['requested']
    until(lambda: command(p, 'client.stats')['input_ready'])
    (Path(host_env['HOME'])/'revoke-relay-trust').touch()
    other.wait(10)
    assert command(p, 'client.stats')['input_ready']
    until(online)
    viewer(invite, '', env=trusted, fail='已移除')
    assert not (bindings/fields[-1]).exists()
    print('Trusted Noise login, exclusive input handoff and selective revocation passed', flush=True)
    cleanup(server)
    p.wait(10)
    peer.wait(10)
    assert not online_if_down()
    start_server()
    peer2, invite2, password2 = start_host()
    p2, _ = viewer(invite2, password2)
    p2.stdin.write('STOP\n')
    assert p2.wait(8) == 0
    peer2.wait(8)
    until(lambda: not online())
    host_env['LAB_RELAY_LOCKED'] = '1'
    peer3, invite3, password3 = start_host()
    locked = Path(host_env['HOME']) / 'locked-capture'
    assert not locked.exists()
    viewer(invite3, password3, fail='远控验证失败')
    assert not locked.exists()
    until(online)
    with (bindings/invite3.split(':')[-1]).open('x') as credential:
        os.fchmod(credential.fileno(), 0o600)
        json.dump(keys, credential)
    p3, _ = viewer(invite3, '', env=trusted)
    assert locked.exists()
    p3.stdin.write('STOP\n')
    assert p3.wait(8) == 0
    peer3.wait(8)
    until(lambda: not online())
    print('Locked desktop rejected the correct non-approved password; selected trust admitted', flush=True)
    history = (Path(host_env['XDG_STATE_HOME'])/'mini-remote/host.jsonl').read_text()
    assert history.count('"event":"first_frame_ack"') >= 4
    assert '"relay":true' in history
    for path in temp.rglob('*.jsonl'):
        assert not any(s in path.read_text() for s in (registration, invite, invite2, invite3, password, password2, password3))
    print('Relay failure, reconnect, clean exit and credential-free logs verified', flush=True)


def online_if_down():
    try:
        return online()
    except sp.CalledProcessError:
        return False


def external():
    start_server()
    peer, invite, password = start_host()
    with socket.socket(fileno=int(os.environ['LAB_RELAY_FD'])) as entry:
        addr, port = entry.getsockname()
        routed = registration.replace(f':{RELAY}:{PORT}:', f':{addr}:{port}:')
        fields = [routed, invite.split(':')[-1]]
        code = helper(host_ns, host_env, '--relay-invite', fields)
        png = helper(host_ns, host_env, '--relay-qr', fields)
        # Parent reads the generated credentials from a private pipe, never argv.
        print(json.dumps([code, password, png]), flush=True)
        entry.settimeout(25)
        other, _ = entry.accept()
    with other, socket.create_connection((RELAY, PORT), 5) as local:
        sockets = [other, local]
        while ready := select.select(sockets, [], [], 15)[0]:
            data = ready[0].recv(65536)
            if not data:
                break
            (local if ready[0] == other else other).sendall(data)
    peer.wait(10)
    history = (Path(host_env['XDG_STATE_HOME'])/'mini-remote/host.jsonl').read_text()
    assert '"event":"first_frame_ack"' in history and '"relay":true' in history
    if os.environ.get('LAB_RELAY_DECODE_ONLY') != '1':
        assert 'ButtonPress event' in events.read_text() and 'ButtonRelease event' in events.read_text()
        assert 'keycode 38 ' in events.read_text() and 'KeyRelease event' in events.read_text()
    print('Native viewer verified')


with ExitStack() as stack:
    temp = Path(stack.enter_context(tempfile.TemporaryDirectory()))
    bridge = temp/'desktop_bridge.py'
    for script in Path('host').glob('*.py'):
        shutil.copy(script, temp)
    (temp/'mini-host').symlink_to(binary)
    host_env, view_env = profile('host'), profile('viewer')
    file = temp/'route'
    events = temp/'events'
    host_env.update(LAB_RELAY_CODE=str(file), LAB_IP=HOST, EVENTS=str(events),
                    MINI_CAPTURE_SOCKET=str(temp/'test.sock'), LAB_INPUT='xvfb')
    checked('ip', 'link', 'set', 'lo', 'up')
    host_ns = namespace('host', RELAY, HOST)
    view_ns = namespace('viewer', '198.51.100.1', VIEWER)
    for ns, ip in [(host_ns, VIEWER), (view_ns, HOST)]:
        assert sp.run([*ns, 'ip', 'route', 'get', ip], capture_output=True).returncode != 0
    checked(relay, 'init', f'{RELAY}:{PORT}', str(file))
    registration = file.read_text().strip()
    if 'LAB_RELAY_FD' in os.environ:
        external()
    else:
        run()
