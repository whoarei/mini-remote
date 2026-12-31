"""Windows hidden native viewer -> WSL synthetic login and user desktops."""
import ipaddress
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

wsl = ['wsl.exe','-d',os.environ.get('LAB_DISTRO','Ubuntu-24.04'),'--exec']
ip = json.loads(sp.check_output(wsl+['ip','-j','-4','addr','show','eth0']))[0]['addr_info'][0]['local']
assert ipaddress.IPv4Address(ip).is_private
fixture = r'''
set -eu
export LAB_BIN=$1 LAB_IP=$2 LAB_FRAME=$3 LAB_HANDOFF=1 LAB_WINDOWS_VIEWER=1
export HOME=$(mktemp -d /tmp/mini-handoff.XXXXXXXX)
export XDG_CONFIG_HOME=$HOME XDG_STATE_HOME=$HOME/state XDG_DATA_HOME=$HOME/data XDG_RUNTIME_DIR=$HOME
export MINI_CAPTURE_SOCKET=$HOME/frames.sock
echo '{"op":"initialize"}' | "$LAB_BIN" --storage >/dev/null
exec xvfb-run -a -s '-noreset -screen 0 640x480x24 -nolisten tcp' /usr/bin/python3 build/test-linux-peer.py
'''
viewer = Path(os.environ.get('MINI_EXE','target/debug/mini-remote.exe')).resolve(strict=True)
with tempfile.TemporaryDirectory() as local:
    env = dict(os.environ,LOCALAPPDATA=local,APPDATA=local,MINI_SMOKE_FRAMES='28')
    for name in ('MINI_XVFB_TEST','MINI_SMOKE_QUALITY','MINI_SMOKE_WINDOW'):
        env.pop(name,None)
    with tempfile.TemporaryFile() as errors, sp.Popen(wsl+['timeout','36','bash','-c',fixture,'test',os.environ['LAB_BIN'],
                       ip,os.environ['LAB_FRAME']],stdout=sp.PIPE,stderr=errors,text=True,encoding='utf8',errors='replace') as host:
        line = next((s for s in host.stdout if s.startswith('READY ')),None)
        if not line:
            errors.seek(0)
            raise RuntimeError(errors.read()[-900:])
        password = line.split()[1]
        assert len(password)==32
        run=sp.run([viewer,'--smoke'],input=ip+'\n'+password+'\n',capture_output=True,
                   text=True,encoding='utf8',errors='replace',timeout=30,env=env)
        events = [json.loads(line) for line in run.stderr.splitlines() if line.startswith('{')]
        assert run.returncode==0, (run.returncode,run.stderr[-800:])
        frames = [e for e in events if e['event']=='first_frame']
        assert len(frames)==2 and frames[0]['session']==frames[1]['session']
        assert frames[1]['fields']['epoch']>frames[0]['fields']['epoch']
        # WSL may multiplex host diagnostics onto stdout. Drain the pipe
        # during shutdown so a full buffer cannot strand a completed test.
        host.communicate(timeout=12)
        assert host.returncode==0
        print('Windows viewer kept one WebRTC session through the Linux login transition')
