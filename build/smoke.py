"""Unattended lab only. Does not inject input by default. No credentials on argv or disk."""
import subprocess as sp
import os,sys,pathlib,ipaddress,json
base=pathlib.Path(__file__).resolve().parents[1]
drag='--drag' in sys.argv
dock='--dock' in sys.argv
quality='--quality' in sys.argv
if '--avc' in sys.argv:
    os.environ['MINI_SMOKE_AVC']='1'
if '--qos' in sys.argv:
    os.environ['MINI_SMOKE_QOS']='1'
    os.environ['MINI_SMOKE_FRAMES']='300'
tray='--tray' in sys.argv
virtual='--virtual' in sys.argv or drag or tray or dock
if quality:
    if virtual: raise ValueError('Quality sweep requires real hardware')
    os.environ['MINI_SMOKE_QUALITY']='1'
    os.environ.setdefault('MINI_SMOKE_FRAMES','90')
default='target/debug/mini-remote.exe' if virtual and not (drag or tray or dock) else 'dist/windows-x64/mini-remote.exe'
exe=pathlib.Path(os.environ.get('MINI_EXE',base/default)).resolve(strict=True)
ip=str(ipaddress.IPv4Address(sys.argv[1]))
cmd=f'exec timeout 90s runuser -u linaro -- env DISPLAY=:0 XAUTHORITY=/home/linaro/.Xauthority sh -s -- {ip}'
os.environ.pop('MINI_XVFB_TEST',None)
if virtual:
    cmd=f'exec timeout {90 if dock else 50}s runuser -u linaro -- sh -s -- {ip}'
    if drag or dock:
        os.environ['MINI_SMOKE_WINDOW']='1'
        os.environ['MINI_SMOKE_FRAMES']='360'
    elif not tray:
        os.environ['MINI_XVFB_TEST']='1'
host=sp.Popen(['ssh','-o','BatchMode=yes','-o','StrictHostKeyChecking=yes','-o','ConnectTimeout=5','root@'+ip,cmd],stdin=sp.PIPE,stdout=sp.PIPE,text=True)
try:
    host.stdin.reconfigure(newline='\n')
    fixture=(base/'build/lab-host.py').read_text(encoding='utf8')
    if virtual:
        # Pass only the fixture, never the password, to the unprivileged shell.
        import shlex
        script=(base/'build/virtual-lab.sh').read_text(encoding='utf8').replace('# LAB_HOST',fixture)

        bootstrap="""set -eu
cd /tmp
if ! command -v xvfb-run >/dev/null; then
    tmp=$(mktemp -d)
    trap 'rm -rf -- "$tmp"' EXIT
    (cd "$tmp" && apt-get download xvfb >&2 && dpkg-deb -x xvfb*.deb tools)
    export PATH="$tmp/tools/usr/bin:$PATH"
fi
"""
        if tray:
            script=script.replace('# LAB_TRAY',(base/'build/test-tauri-host.py').read_text(encoding='utf8'))
        mode='tray' if tray else 'drag' if drag else 'dock' if dock else 'input'
        size='1920x1080' if dock else '640x480'
        host.stdin.write(bootstrap+f"xvfb-run -a -s '-screen 0 {size}x24 -nolisten tcp' sh -c "+shlex.quote(script)+" fixture \"$1\" "+mode+"\n")
    else:
        host.stdin.write('python3 - "$1" <<PY\n'+fixture+'\nPY\n')
    host.stdin.close()
    line=host.stdout.readline().strip().split()
    if tray:
        # D-Bus services may write their startup notices to stdout on Xvfb.
        while line[:1]!=['READY'] and host.poll() is None:
            raw=host.stdout.readline()
            if not raw:
                break
            line=raw.strip().split()
    if len(line)!=2 or line[0]!='READY':
        raise RuntimeError('Host was not ready')
    payload=ip+'\n'+line[1]+'\n'
    if '--abrupt' in sys.argv:
        import time
        proc=sp.Popen([exe,'--smoke'],stdin=sp.PIPE,stdout=sp.DEVNULL,stderr=sp.DEVNULL,text=True)
        proc.stdin.write(payload)
        proc.stdin.close()
        assert host.stdout.readline().startswith('ADMITTED')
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
    records=[json.loads(s) for s in r.stderr.splitlines() if s.startswith('{')]
    if '--avc' in sys.argv and any(s['fields'].get('hevc') for s in records if s['event']=='format'):
        raise RuntimeError('Unexpected HEVC while AVC forced')
    if '--qos' in sys.argv:
        rates=[s['fields']['fps'] for s in records if s['event']=='render_stats']
        if len(rates)<8 or min(rates[3:])>22 or rates[-1]<=min(rates[3:]):
            raise RuntimeError(f'No rate reduction and recovery: {rates}')
    if quality:
        formats=[s['fields'] for s in records if s['event']=='format']
        expected=[('high',30,16),('smooth',15,4),('standard',30,8),('ultra',30,30)]
        actual=[(v['quality'],v['target_fps'],v['target_mbps']) for v in formats]
        if actual!=expected*(2 if any(v['id']==0 for v in formats) else 1):
            raise RuntimeError('Profile sweep incomplete')
        if len([s for s in records if s['event']=='first_frame'])!=len(formats):
            raise RuntimeError('Did not decode every profile')
    if dock and not any(s['event']=='display_scale' and s['fields']=={'native_pixels':True,'width':1920,'height':1080} for s in records):
        raise RuntimeError('Choose 原始比例 in the zoom menu or press Ctrl+1 before the dock test closes')
    if drag and not all(token in r.stderr for token in ('window_move_start','window_move_end','smoke_pass')):
        raise RuntimeError('Start and finish moving the native viewer during the 36 second test window')
    if os.environ.get('MINI_SMOKE_STALL_MS') and not all(token in r.stderr for token in ('test_render_pause','video_backlog','video_resumed','smoke_pass')):
        raise RuntimeError('Expected backlog and successful recovery')
finally:
    if host.poll() is None:host.terminate()
