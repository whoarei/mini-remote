"""Cross-check installed DEBs inside two private QEMU Xorg desktops."""
import argparse
import json
import os
from pathlib import Path
import secrets
import shlex
import statistics
import subprocess
import time

from soak import observe


def vm(index, *command, data=None, timeout=30, check=True):
    result = subprocess.run(['bash', '/tools/vm', index, *command], text=True, input=data,
                            capture_output=True, timeout=timeout)
    if check and result.returncode:
        raise RuntimeError(f'Guest {index}: {command!r}: {result.stdout[-180:]} {result.stderr[-400:]}')
    return result.stdout.strip()


def ctl(index, *command, data=None):
    return json.loads(vm(index, 'mrctl --json '+shlex.join(command), data=data))


def wait(fn, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = fn()
        if value:
            return value
        time.sleep(.2)
    raise TimeoutError(f'Guest did not reach {fn.__name__}')


def setup(index, secret):
    def x11():
        return vm(index, "loginctl list-sessions --no-legend | grep 'lab.*seat0' >/dev/null && "
                  "systemctl --user show-environment | grep '^DISPLAY=:'", check=False)
    wait(x11, 150)
    print(index, vm(index, 'cat /etc/os-release | head -1; uname -m'))
    for path, name in (('/candidate.deb','mini.deb'), ('/tools/target.py','target.py'),
                       ('/tools/lab-setup.py','lab-setup.py')):
        vm(index, 'send', path, name)
    if Path('/previous.deb').exists():
        vm(index, 'send', '/previous.deb', 'previous.deb')
        vm(index, 'send', '/tools/upgrade.py', 'upgrade.py')
    vm(index, '''set -eu
test -f /etc/systemd/system/lab-net.service
test -z "$(ip route list default)"
test "$HOME" = /home/lab
# During first login Xfce may discover the newly installed tray entry
# before the test unit starts. Only the transient unit owns this instance.
mkdir -p "$HOME/.config/autostart"
cat > "$HOME/.config/autostart/mini-remote.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=mini-remote
Hidden=true
EOF
deb=/tmp/mini.deb
if test -s /tmp/previous.deb; then deb=/tmp/previous.deb; fi
sudo env DEBIAN_FRONTEND=noninteractive apt-get install --no-install-recommends -y "$deb"
systemd-run --user -q --wait --pipe bash -ec 'xset s off; xset -dpms; if command -v gsettings; then gsettings set org.gnome.desktop.session idle-delay 0; fi'
systemd-run --user --unit=mini-ui-lab --collect /usr/lib/mini-remote/mini-remote
''', timeout=100)
    wait(lambda: vm(index, 'mrctl --json host capabilities | grep h264', check=False), 60)
    assert ctl(index, 'host', 'capabilities')['codecs'] == ['h264']
    vm(index, 'systemctl --user stop mini-ui-lab')
    return vm(index, 'python3 /tmp/lab-setup.py', data=secret+'\n')


def start(index):
    vm(index, 'systemd-run --user --unit=mini-ui-lab --collect /usr/lib/mini-remote/mini-remote')
    wait(lambda: vm(index, 'mrctl --json host status | grep standby', check=False), 60)


def ready(index, size=None):
    stats = json.loads(vm(index, 'mrctl --json client stats', check=False) or '{}')
    if (stats.get('input_ready') and stats.get('view_ready') and stats['codec'] == 'h264'
            and (not size or size == f"{stats['width']}x{stats['height']}")):
        return stats


def diagnostics():
    # Gather only state and event names, never the test credentials or pixels.
    for i in ('1', '2'):
        try:
            print(i, vm(i, """loginctl --no-legend list-sessions
systemctl is-active mini-remote-login.service
mrctl --json client status
mrctl --json host status
journalctl --user -u mini-ui-lab --no-pager -o cat -n 120 |
  grep -v -E 'discovery|video_network|video_queue|video_stats' | tail -20
sudo journalctl -u mini-remote-login --no-pager -o cat -n 36 | grep -v -E 'discovery|video_network'""", check=False, timeout=10))
        except (OSError, subprocess.SubprocessError):
            print(i, 'Guest not reachable')


def connect(client, host, password=None):
    mode = 'connect' if password else 'trusted'
    data = host+'\n'+(password+'\n' if password else '')
    return float(vm(client, 'python3 /tmp/lab-setup.py '+mode, data=data))


def disconnect(client, host):
    ctl(client, 'client', 'disconnect', '--all')
    wait(lambda: not ctl(client, 'client', 'sessions'))
    # Locked desktops expose aggregate status but deliberately deny
    # enumeration of the controllers and other per-session operations.
    wait(lambda: ctl(host, 'host', 'status')['sessions'] == 0)
    wait(lambda: not vm(host, "pgrep -f '^/usr/bin/python3 -I .*/x11_capture.py'", check=False))


def check_lock(client, host, password):
    # Exercise desktop-only grants on a real GNOME screen lock. The lab
    # user can unlock its own disposable session over the management NIC.
    connect(client, host)
    sid = vm(host, "loginctl list-sessions --no-legend | awk '$3==\"lab\" && $4==\"seat0\" {print $1; exit}'")
    assert sid.isdecimal()
    try:
        vm(host, f'sudo loginctl lock-session {sid}')
        wait(lambda: vm(host, f'loginctl show-session {sid} -p LockedHint --value') == 'yes')
        wait(lambda: not ctl(client, 'client', 'sessions'))
        wait(lambda: not vm(host, "pgrep -f '^/usr/bin/python3 -I .*/x11_capture.py'", check=False))
        print('Lock ended desktop-only access and stopped capture')
    finally:
        vm(host, f'sudo loginctl unlock-session {sid}')
    wait(lambda: vm(host, f'loginctl show-session {sid} -p LockedHint --value') == 'no')
    vm(host, 'systemctl --user stop mini-ui-lab && python3 /tmp/lab-setup.py background')
    start(host)
    connect(client, host, password)
    before = ready(client)
    try:
        vm(host, f'sudo loginctl lock-session {sid}')
        wait(lambda: vm(host, f'loginctl show-session {sid} -p LockedHint --value') == 'yes')
        wait(lambda: (s := ready(client)) and s['generation'] != before['generation'])
        assert ready(client)['session'] == before['session']
        print('Approved desktop connection kept its session after lock')
        disconnect(client, host)
        time.sleep(1.1)
        connect(client, host, password)
        print('Approved password can open the same locked user session')
        before = ready(client)
    finally:
        vm(host, f'sudo loginctl unlock-session {sid}')
    wait(lambda: vm(host, f'loginctl show-session {sid} -p LockedHint --value') == 'no')
    wait(lambda: (s := ready(client)) and s['generation'] != before['generation'])
    assert ready(client)['session'] == before['session']
    disconnect(client, host)


def check_stall(client, host):
    """Exercise both a stopped worker and an unresponsive X server in the offline guest."""
    vm(host, 'systemd-run --user --unit=mini-target --collect /usr/bin/python3 /tmp/target.py')
    connect(client, host)
    view = ready(client)
    session = view['session']
    assert view['target_fps'] == 60
    worker = "pgrep -u lab -f '^/usr/bin/python3 -I /usr/lib/mini-remote/x11_capture[.]py$'"
    for attempt in range(3):
        pid = vm(host, worker)
        assert pid.isdecimal()
        if attempt == 1:
            vm(host, 'systemctl --user kill --signal=USR1 mini-target')
        else:
            vm(host, f'test -f /etc/systemd/system/lab-net.service && test "$({worker})" = "{pid}" '
                     f'&& kill -STOP {pid}')
        wait(lambda: not ready(client), 5)
        if attempt == 2:
            # A second base-profile stall inside one minute must not loop.
            wait(lambda: not ctl(client, 'client', 'sessions'), 12)
            wait(lambda: not ctl(host, 'host', 'sessions'))
            wait(lambda: not vm(host, worker, check=False))
            break
        before = view['generation']
        view = wait(lambda: ready(client), 8)
        assert view['generation'] != before and view['session'] == session
        assert view['target_fps'] == 30
        wait(lambda: not vm(host, 'ps -p '+pid+' -o pid=', check=False))
        assert vm(host, worker).isdecimal()
        target = json.loads(vm(host, 'cat test-window.json'))
        shot = ctl(client, 'client', 'screenshot', '-o', f'/tmp/recovered-{attempt}.png')
        ctl(client, 'client', 'click', str(target['x']), str(target['y']), '--frame', shot['frame'])
        wait(lambda: json.loads(vm(host, 'cat test-window.json'))['clicks'] == target['clicks']+1)
        print('Recovered display stall' if attempt else 'Recovered stopped capture', 'and click passed')
    vm(host, 'systemctl --user stop mini-target')
    assert vm(host, """journalctl --user -u mini-ui-lab --no-pager -o cat |
grep -c '"event":"x11_stall_restart"'""") == '1'
    print('Two capture stalls recovered in one session, input confirmed, repeated stall stopped')
    # A worker that closes its channel (also the permission-denial path)
    # must not trigger either the 60 fps fallback or a base-profile retry.
    connect(client, host)
    assert ready(client)['target_fps'] == 60
    pid = vm(host, worker)
    assert pid.isdecimal()
    vm(host, f'test -f /etc/systemd/system/lab-net.service && test "$({worker})" = "{pid}" '
             f'&& kill -TERM {pid}')
    wait(lambda: not ctl(client, 'client', 'sessions'), 8)
    wait(lambda: not ctl(host, 'host', 'sessions'))
    wait(lambda: not vm(host, worker, check=False))
    print('Closed X11 channel ended the session without retry')


def benchmark(client, host, session):
    # Some VirtIO EDID lists omit 720p. Add the standard mode only to
    # this ephemeral guest X server, then measure the decoded frame rate.
    vm(host, """systemd-run --user -q --wait --pipe bash -ec '
if ! xrandr --query | grep -q "^ *1280x720 "; then
    xrandr --newmode 1280x720 74.25 1280 1390 1430 1650 720 725 730 750 +hsync +vsync
    xrandr --addmode Virtual-1 1280x720
fi'""")
    for mode in ('1280x720', '1920x1080'):
        vm(host, 'systemd-run --user -q --pipe --wait xrandr --output Virtual-1 --mode '+mode)
        assert wait(lambda: ready(client, mode))['session'] == session
        time.sleep(2)
        samples = []
        for _ in range(10):
            item = ready(client, mode)
            assert item and item['session'] == session and item['frame_age_ms'] < 4000
            samples.append(item['fps'])
            time.sleep(1)
        print('measured', mode, 'fps', samples, 'median', statistics.median(samples))
    vm(host, 'systemd-run --user -q --pipe --wait xrandr --output Virtual-1 --mode 1280x800')
    assert wait(lambda: ready(client, '1280x800'))['session'] == session


def check_direction(client, host, password, switches, measure):
    vm(host, 'systemd-run --user --unit=mini-target --collect /usr/bin/python3 /tmp/target.py')
    first = connect(client, host, password)
    sid = ready(client)['session']
    print(f'{client} -> {host}, input ready after {first:.3f} s, session {sid}')

    def target():
        return json.loads(vm(host, 'cat test-window.json'))

    for n in range(switches):
        mode = ('1920x1080', '1280x800')[n % 2]
        vm(host, 'systemd-run --user -q --pipe --wait xrandr --output Virtual-1 --mode '+mode)
        assert wait(lambda: ready(client, mode))['session'] == sid
        if n < 2:
            old = target()
            shot = ctl(client, 'client', 'screenshot', '-o', f'/tmp/test-{n}.png')
            assert shot['session'] == sid and shot['width'] == ready(client)['width']
            ctl(client, 'client', 'click', str(old['x']), str(old['y']), '--frame', shot['frame'])
            wait(lambda: target()['clicks'] == old['clicks']+1)
            ctl(client, 'client', 'key', 'ctrl+a')
            text = f'input{n}'
            ctl(client, 'client', 'type', '--stdin', data=text+'\n')
            wait(lambda: target()['text'] == text)
            wait(lambda: target()['frame'] > old['frame'])
        print('layout', n+1, mode, 'OK')
        time.sleep(.4)
    if measure:
        benchmark(client, host, sid)
    disconnect(client, host)
    vm(host, 'systemctl --user stop mini-target')


def check_group(host_key):
    vm('1', 'send', '/tools/viewers.py', 'viewers.py')
    public = vm('1', 'python3 /tmp/viewers.py prepare', data=host_key+'\n')
    vm('2', 'systemctl --user stop mini-ui-lab && python3 /tmp/lab-setup.py group', data=public+'\n')
    start('2')
    with subprocess.Popen(['bash','/tools/vm','1','timeout 300 python3 /tmp/viewers.py'],
                          text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        process.stdin.write(host_key+'\n')
        process.stdin.flush()
        for count in (2, 4, 8, 16):
            assert process.stdout.readline().strip() == str(count)
            clients = ctl('2', 'host', 'sessions')
            assert len(clients) == count and all(c['state'] == 'connected' for c in clients)
            workers = vm('2', "pgrep -f '^/usr/bin/python3 -I .*/x11_capture.py'")
            assert len(workers.splitlines()) == 1
            print(count, 'trusted viewers, one X11 capture worker')
            process.stdin.write('continue\n')
            process.stdin.flush()
        assert process.wait(timeout=15) == 0
    wait(lambda: not ctl('2', 'host', 'sessions'))


def check_greeter(password):
    # End only the disposable graphical session. The administration shell
    # remains on a separate, loopback-only NIC for verification and cleanup.
    vm('1', '''set -eu
test -f /etc/systemd/system/lab-net.service
test -f /etc/lightdm/lightdm.conf.d/90-lab.conf
systemctl --user stop mini-ui-lab
python3 /tmp/lab-setup.py background
sudo sed -i '/^autologin-/d' /etc/lightdm/lightdm.conf.d/90-lab.conf
sudo systemctl restart lightdm
''')
    wait(lambda: vm('1', "pgrep -u lightdm -f 'mini-host .*--greeter'", check=False), 45)
    delay = connect('2', '1', password)
    assert vm('1', "pgrep -u lightdm -f '^/usr/bin/python3 -I .*/x11_capture.py'")
    print(f'Authorized LightDM X11 session decoded in {delay:.3f} s')
    ctl('2', 'client', 'disconnect', '--all')
    wait(lambda: not ctl('2', 'client', 'sessions'))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--rounds', type=int, default=2)
    parser.add_argument('--group', action='store_true', help='verify 2, 4, 8 and 16 subscribers')
    parser.add_argument('--stall', action='store_true', help='exercise worker and X server stalls in the guest')
    parser.add_argument('--lock', action='store_true', help='verify lock on the second guest (GNOME)')
    parser.add_argument('--greeter', action='store_true', help='verify LightDM on the first guest (XFCE)')
    parser.add_argument('--switches', type=int, default=2)
    parser.add_argument('--measure', action='store_true', help='sample 720p and 1080p on each desktop')
    parser.add_argument('--soak', type=int, default=0, help='continuous connection in seconds')
    args = parser.parse_args()
    assert args.rounds > 0 and args.switches >= 2 and args.soak >= 0
    assert Path('/.dockerenv').exists() and set(os.listdir('/sys/class/net')) == {'lo'}
    ids = ('1', '2')
    passwords = {i:secrets.token_urlsafe(24) for i in ids}
    keys = {i:setup(i, passwords[i]) for i in ids}
    for client, host in (ids, ids[::-1]):
        public = vm(client, 'python3 /tmp/lab-setup.py bind', data=keys[host]+'\n')
        vm(host, 'python3 /tmp/lab-setup.py allow', data=public+'\n')
    for i in ids:
        start(i)
    for client, host in (ids, ids[::-1]):
        peers = ctl(client, 'devices')
        assert any(row['ip'] == f'192.168.88.{host}' and row['trusted'] for row in peers), peers
    if Path('/previous.deb').exists():
        for i in ids:
            print(i, vm(i, 'python3 /tmp/upgrade.py', timeout=240))
            start(i)
    for client, host in (ids, ids[::-1]):
        check_direction(client, host, passwords[host], args.switches, args.measure)
    if args.stall:
        check_stall(*ids)
    if args.lock:
        check_lock(*ids, passwords['2'])
    delays = []
    for n in range(args.rounds):
        delays.append(connect(*ids))
        disconnect(*ids)
        print('reconnect', n+1, round(delays[-1], 3))
    print('reconnect mean', statistics.mean(delays), 'max', max(delays))
    assert vm('1', """journalctl --user -u mini-ui-lab --no-pager -o cat |
grep -F '"targeted":true' | tail -1"""), 'Expected a fresh lookup of the selected trusted address'
    if args.group:
        check_group(keys['2'])
    if args.soak:
        vm('2', 'systemd-run --user --unit=mini-target --collect /usr/bin/python3 /tmp/target.py')
        connect(*ids)
        observe(args.soak, '1')
        disconnect(*ids)
    if args.greeter:
        check_greeter(passwords['1'])
    for i in ids:
        if i != '1' or not args.greeter:
            vm(i, 'systemctl --user stop mini-ui-lab')
        vm(i, 'python3 /tmp/lab-setup.py remove && '
              'sudo dpkg --purge mini-remote && test ! -e /usr/lib/mini-remote/mini-remote && '
              'test ! -e /run/mini-remote-login/desktop.sock')
    print('PASS: installation, discovery, authentication, X11, input, reconnect, removal')


if __name__ == '__main__':
    try:
        main()
    except Exception:
        diagnostics()
        raise
