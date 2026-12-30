"""Unprivileged X11 agent for the service owner when the tray is closed."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time

from service_router import STATE, RUNTIME, password_version, password_hint, network, relay_hash

ROOT = Path(__file__).resolve().parent
BRIDGE = ROOT/'desktop_bridge.py'


def fingerprint(key):
    return hashlib.sha256(key.encode()).hexdigest()[:16]


def desktop_policy(config, meta, mask):
    if config.get('paused') or network(config) != network(meta):
        return None
    allowed = set(meta['devices']).intersection(mask['devices'])
    devices = {key: name for key, name in config.get('devices', {}).items()
               if config.get('trust') and fingerprint(key) in allowed
               and key not in config.get('blocked', [])}
    password = config.get('password')
    if password and (password_version(password) != mask['password']
                     or password_hint(mask['password']) != meta['password']):
        password = None
    if not devices and not password:
        return None
    policy = dict(keys=config['keys'], permissions=dict(trust=True, devices=devices), password=password,
                locked_methods=list(devices)+(['password'] if password else []),
                scope=meta.get('scope'), listen=network(meta))
    relay = config.get('relay')
    if (isinstance(relay, str) and relay.isascii() and not meta.get('restricted')
            and meta.get('relay_hash') and relay_hash(relay) == meta['relay_hash']):
        policy['relay'] = relay
    return policy


def tray_running():
    path = Path(os.environ['XDG_RUNTIME_DIR'])/'mini-remote.lock'
    try:
        with path.open('rb') as f:
            fcntl.flock(f, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except FileNotFoundError:
        return False
    except BlockingIOError:
        return True
    return False


def stop(child):
    if child:
        child.stdin.close()
        try:
            child.wait(3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()


def run():
    user = int(os.getuid())
    if not user:
        raise ValueError()
    local = Path(os.environ.get('XDG_CONFIG_HOME', Path.home()/'.config'))/'mini-remote/access.json'
    monitor = subprocess.Popen([sys.executable,'-I','-u',BRIDGE,'--monitor'],
                               stdin=subprocess.PIPE,stdout=subprocess.PIPE)
    child = active = None
    state = {}
    members = set()
    try:
        while monitor.poll() is None:
            watched = [monitor.stdout] + ([child.stdout] if child else [])
            ready = select.select(watched, [], [], .5)[0]
            if monitor.stdout in ready:
                state = json.loads(monitor.stdout.readline())
            if child and child.stdout in ready:
                event = child.stdout.readline().decode().strip()
                if event.startswith('ADMITTED '):
                    members.add(event.split()[2])
                elif event.startswith('LEFT '):
                    members.discard(event.split()[1])
                elif event == 'READY':
                    members.clear()
                if event.startswith('SUSPEND '):
                    # Remove the suspended method from the local restriction
                    # file. A user must explicitly resume it in desktop settings.
                    key = event.split(' ', 1)[1]
                    path = STATE/'allowed.json'
                    mask = json.loads(path.read_bytes())
                    mask['devices'] = [d for d in mask['devices'] if d != fingerprint(key)]
                    path.write_text(json.dumps(mask))
                if not event:
                    stop(child)
                    child = active = None
                    members.clear()
                elif monitor.stdout not in ready:
                    continue
            try:
                target = None
                if (state.get('x11') and state.get('state') in ('OPEN','LOCKED') and state.get('session')
                        and (RUNTIME/'desktop.sock').is_socket() and (members or not tray_running())):
                    meta = json.loads((STATE/'policy.json').read_bytes())
                    if meta['owner'] == user:
                        config = json.loads(local.read_bytes())
                        mask = json.loads((STATE/'allowed.json').read_bytes())
                        policy = desktop_policy(config, meta, mask)
                        if policy:
                            from login_service import addresses
                            ips = addresses(network(meta))
                            if ips:
                                target = (state['session'], policy)
            except (KeyError, OSError, ValueError, subprocess.SubprocessError):
                target = None
            if child and (child.poll() is not None or target != active):
                stop(child)
                child = active = None
                members.clear()
            if target and not child:
                sid, policy = target
                ip = ips[0]
                child = subprocess.Popen([sys.executable, '-I', '-u', BRIDGE, '--host', ip,
                                           '--access', '--routed', '--background'],
                                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
                child.stdin.write(json.dumps(dict(policy, login_session=sid,
                                                    locked=state['state']=='LOCKED')).encode()+b'\n')
                active = target
            if child and monitor.stdout in ready:
                child.stdin.write(b'DESKTOP '+state['state'].encode()+b'\n')
    finally:
        stop(child)
        stop(monitor)
