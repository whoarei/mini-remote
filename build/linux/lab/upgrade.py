"""Exercise the installed upgrade worker in a disposable VM with local DEBs."""
import hashlib
import json
from pathlib import Path
import subprocess as sp
import tempfile
import time

assert Path('/etc/systemd/system/lab-net.service').is_file()
assert Path.home() == Path('/home/lab') and not sp.check_output(['ip','route','list','default']).strip()
app = Path('/usr/lib/mini-remote')
candidate = Path('/tmp/mini.deb')
previous = Path('/tmp/previous.deb')


def version(path):
    return sp.check_output(['dpkg-deb','-f',path,'Version'],text=True).strip()


def upgrade(new, commit, expected):
    packages = (new, previous)
    for _ in range(100):
        state = sp.run(['mrctl', 'host', 'status', '--json'], capture_output=True, timeout=12)
        if not state.returncode and json.loads(state.stdout)['state'] == 'standby':
            break
        time.sleep(.2)
    else:
        raise RuntimeError('Service did not resume after the package change')
    args = ['sudo', app/'install-update', '--prepare']
    for path in packages:
        args.extend([version(path), hashlib.sha256(path.read_bytes()).hexdigest(), str(path.stat().st_size)])
    with sp.Popen(args, stdin=sp.PIPE, stdout=sp.PIPE) as p:
        for path in packages:
            p.stdin.write(path.read_bytes())
        p.stdin.flush()
        assert p.stdout.readline().strip() == b'READY'
        assert json.loads(sp.check_output(['mrctl','host','status','--json']))['state'] == 'standby'
        if commit:
            sp.run(['systemctl','--user','stop','mini-ui-lab'],check=True)
            p.stdin.write(b'INSTALL\n')
        p.stdin.close()
        assert p.wait(timeout=95) == expected
    assert (app/'VERSION').read_text().strip() == version(new if expected == 0 else previous)
    assert (app/'x11_capture.py').is_file()
    sp.run(['systemctl','is-active','--quiet','mini-remote-login'], check=True)


upgrade(candidate, False, 2)
# Build an incomplete fixture only inside the offline guest. The transaction
# must notice that its software capture component is missing and restore both
# the previous package and the approved listener before another upgrade.
with tempfile.TemporaryDirectory() as work:
    unpacked = Path(work)/'unpacked'
    incomplete = Path(work)/'incomplete.deb'
    sp.run(['dpkg-deb', '-R', candidate, unpacked], check=True)
    (unpacked/'usr/lib/mini-remote/x11_capture.py').unlink()
    sp.run(['dpkg-deb','--root-owner-group','-Zgzip','-z1','-b',unpacked,incomplete], check=True)
    upgrade(incomplete, True, 3)
sp.run(['systemd-run', '--user', '--unit=mini-ui-lab', '--collect', app/'mini-remote'], check=True)
upgrade(candidate, True, 0)
print('Cancel, real rollback, listener recovery and upgrade passed', version(candidate))
