"""Tauri tray with a synthetic seat on the disposable Xvfb test bus."""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import threading
import time
from gi.repository import Gio, GLib

assert os.environ['DISPLAY'].startswith(':') and os.environ['DISPLAY'] != ':0'
assert Path(os.environ['MINI_CAPTURE_SOCKET']).is_socket()
ip = os.environ.get('LAB_IP') or sys.argv[1]
host = os.environ.get('LAB_BIN', '/usr/lib/mini-remote/mini-host')
launcher = os.environ.get('LAB_APP', '/usr/lib/mini-remote/mini-remote')
cli = os.environ.get('LAB_CLI', '/usr/bin/mrctl')


def seat():
    # dbus-run-session supplies the private bus. Never use the system bus.
    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    manager = '/org/freedesktop/login1'
    session = manager+'/session/lab'
    xml = Gio.DBusNodeInfo.new_for_xml('''<node>
      <interface name="org.freedesktop.login1.Manager">
        <method name="GetSession"><arg type="s" direction="in"/><arg type="o" direction="out"/></method>
      </interface>
      <interface name="org.freedesktop.login1.Session">
        <property name="Id" type="s" access="read"/>
        <property name="Active" type="b" access="read"/>
        <property name="Type" type="s" access="read"/>
        <property name="Remote" type="b" access="read"/>
        <property name="User" type="(uo)" access="read"/>
        <property name="Seat" type="(so)" access="read"/>
        <property name="LockedHint" type="b" access="read"/>
      </interface></node>''')
    def get_session(*args):
        args[-1].return_value(GLib.Variant('(o)', (session,)))

    def prop(*args):
        return {'Id':GLib.Variant('s','lab-seat'), 'Active':GLib.Variant('b',True),
                'Type':GLib.Variant('s','x11'), 'Remote':GLib.Variant('b',False),
                'User':GLib.Variant('(uo)', (os.getuid(), '/user')),
                'Seat':GLib.Variant('(so)', ('seat0', '/seat')),
                'LockedHint':GLib.Variant('b',False)}[args[-1]]

    bus.register_object(manager, xml.interfaces[0], get_session, None, None)
    for path in (session, manager+'/session/auto'):
        bus.register_object(path, xml.interfaces[1], None, prop, None)
    bus.call_sync('org.freedesktop.DBus','/org/freedesktop/DBus','org.freedesktop.DBus',
                  'RequestName', GLib.Variant('(su)', ('org.freedesktop.login1', 4)),
                  None, Gio.DBusCallFlags.NONE, 2000, None)
    threading.Thread(target=GLib.MainLoop().run, daemon=True).start()
    return bus


def helper(flag, value=None):
    return json.loads(subprocess.check_output([host, flag], input=json.dumps(value), text=True))


def wait_for(ready, seconds=15):
    end = time.monotonic()+seconds
    while process.poll() is None and time.monotonic() < end:
        if (root/'mini-remote.sock').is_socket():
            reply = subprocess.run([cli, 'host', 'status', '--json'], env=env,
                                   capture_output=True, timeout=5)
            if reply.returncode == 0 and ready(json.loads(reply.stdout)):
                return
        time.sleep(.08)
    raise RuntimeError('Timed out waiting for Tauri host status')


bus = seat()
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    env = dict(os.environ, HOME=tmp, XDG_RUNTIME_DIR=tmp, XDG_DATA_HOME=tmp+'/data',
               XDG_CONFIG_HOME=tmp+'/config', XDG_CACHE_HOME=tmp+'/cache',
               DBUS_SYSTEM_BUS_ADDRESS=os.environ['DBUS_SESSION_BUS_ADDRESS'])
    conf = root/'config/mini-remote'
    conf.mkdir(parents=True, mode=0o700)
    addresses = json.loads(subprocess.check_output(['ip','-j','-4','addr','show','up']))
    name, = [a['ifname'] for a in addresses if any(i['local']==ip for i in a['addr_info'])]
    password = secrets.token_urlsafe(24)
    policy = dict(keys=helper('--keys'), password=helper('--password', password), interface=name)
    with (conf/'access.json').open('x') as f:
        os.fchmod(f.fileno(), 0o600)
        json.dump(policy, f)
    if os.environ.get('LAB_TAURI'):
        # Real service accept + descriptor handoff, with an isolated login.
        import types
        sys.path.insert(0, os.environ['MINI_REMOTE_LIBEXEC'])
        import service_router as router
        router.RUNTIME = router.STATE = root
        router.active_user = lambda *_:'lab-seat'
        api = types.SimpleNamespace(addresses=lambda listen:[ip], greeter=lambda *_:None,
                                    stop=lambda child:None)
        profile = dict(owner=os.getuid(),interface=name,password=router.password_hint(router.password_version(policy['password'])),
                       devices=[],restricted=False)
        (root/'policy.json').write_text(json.dumps(profile))
        (root/'allowed.json').write_text(json.dumps(profile))
        env['MINI_REMOTE_TEST_SERVICE_DIR']=tmp
        threading.Thread(target=router.supervise, args=(api,bus,types.SimpleNamespace(pw_uid=99),profile),
                         daemon=True).start()
        for _ in range(100):
            if (root/'desktop.sock').is_socket():
                break
            time.sleep(.01)
    with subprocess.Popen([launcher,'--tray'], env=env, stdout=subprocess.DEVNULL) as process:
        try:
            wait_for(lambda r:r['state']=='standby' and r['ip']==ip)
            subprocess.run([launcher,'--tray'], env=env, stdout=subprocess.DEVNULL,
                           check=True, timeout=5)
            print(password if os.environ.get('LAB_TAURI') else 'READY '+password,flush=True)
            wait_for(lambda r:any(p['state']=='connected' for p in r['peers']))
            wait_for(lambda r:not r['peers'] and r['state']=='standby')
            print('Tauri tray, single instance and password session passed',file=sys.stderr)
        finally:
            process.terminate()
