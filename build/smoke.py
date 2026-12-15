"""Unattended lab only. Does not inject input by default. No codes on argv or disk."""
import subprocess as sp
import os,sys,pathlib,ipaddress
base=pathlib.Path(__file__).resolve().parents[1]
drag='--drag' in sys.argv
tray='--tray' in sys.argv
virtual='--virtual' in sys.argv or drag or tray
default='target/debug/mini-remote.exe' if virtual and not (drag or tray) else 'dist/windows-x64/mini-remote.exe'
exe=pathlib.Path(os.environ.get('MINI_EXE',base/default)).resolve(strict=True)
ip=str(ipaddress.IPv4Address(sys.argv[1]))
cmd=f'exec timeout 90s runuser -u linaro -- env DISPLAY=:0 XAUTHORITY=/home/linaro/.Xauthority /usr/lib/mini-remote/mini-host {ip}'
os.environ.pop('MINI_XVFB_TEST',None)
if virtual:
    cmd=f'exec timeout 50s runuser -u linaro -- sh -s -- {ip}'
    if drag:
        os.environ['MINI_SMOKE_WINDOW']='1'
        os.environ['MINI_SMOKE_FRAMES']='360'
    elif not tray:
        os.environ['MINI_XVFB_TEST']='1'
host=sp.Popen(['ssh','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ConnectTimeout=5','root@'+ip,cmd],stdin=sp.PIPE if virtual else sp.DEVNULL,stdout=sp.PIPE,text=True)
try:
    if virtual:
        # Pass only the fixture, never the pairing code, to the unprivileged shell.
        import shlex
        script=(base/'build/virtual-lab.sh').read_text(encoding='utf8')
        host.stdin.reconfigure(newline='\n')
        bootstrap="""set -eu
cd /tmp
if ! command -v xvfb-run >/dev/null; then
    tmp=$(mktemp -d)
    trap 'rm -rf -- "$tmp"' EXIT
    (cd "$tmp" && apt-get download xvfb >&2 && dpkg-deb -x xvfb*.deb tools)
    export PATH="$tmp/tools/usr/bin:$PATH"
fi
"""
        mode='tray' if tray else 'drag' if drag else 'input'
        host.stdin.write(bootstrap+"xvfb-run -a -s '-screen 0 640x480x24 -nolisten tcp' sh -c "+shlex.quote(script)+" fixture \"$1\" "+mode+"\n")
        host.stdin.close()
    line=host.stdout.readline().strip().split()
    if not line or line[0]!='PAIR':
        raise RuntimeError('No pairing code')
    print('Host ready, displays:',line[2],flush=True)
    addr='' if '--discover' in sys.argv else ip
    payload=addr+'\n'+line[1]+'\n'
    if '--abrupt' in sys.argv:
        import time
        proc=sp.Popen([exe,'--smoke'],stdin=sp.PIPE,stdout=sp.DEVNULL,stderr=sp.DEVNULL,text=True)
        proc.stdin.write(payload)
        proc.stdin.close()
        assert host.stdout.readline().startswith('PAIRED')
        assert host.stdout.readline().startswith('CONNECTED')
        time.sleep(1.3)
        assert proc.poll() is None
        proc.kill()
        proc.wait(3)
        started=time.monotonic()
        host.wait(10)
        print('Host worker exited in %.2f seconds after dropped client' % (time.monotonic()-started))
        sys.exit(0)
    r=sp.run([exe,'--smoke'],input=payload,capture_output=True,text=True,encoding='utf8',errors='replace',timeout=85)
    print(r.stdout,r.stderr)
    if r.returncode: raise RuntimeError(f'Windows worker exited {r.returncode}')
    if host.wait(8):raise RuntimeError('Host failed')
    if drag and not all(token in r.stderr for token in ('window_move_start','window_move_end','smoke_pass')):
        raise RuntimeError('Start and finish moving the native viewer during the 36 second test window')
    if os.environ.get('MINI_SMOKE_STALL_MS') and not all(token in r.stderr for token in ('test_render_pause','video_backlog','video_resumed','smoke_pass')):
        raise RuntimeError('Expected backlog and successful recovery')
finally:
    if host.poll() is None:host.terminate()
