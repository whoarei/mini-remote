"""Windows --smoke or an Android lab emulator -> isolated WSL relay and Xvfb."""
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

wsl = ['wsl.exe', '-d', os.environ.get('LAB_DISTRO', 'Ubuntu-24.04'), '--exec']
with tempfile.TemporaryDirectory() as local, tempfile.TemporaryFile() as log:
    package = sys.argv[1:] == ['--package']
    command = wsl + ['env', *[k+'='+os.environ[k] for k in ('LAB_BIN', 'LAB_RELAY', 'LAB_FRAME')],
                     'LAB_RELAY_DECODE_ONLY='+str(int(package)),
                     'timeout', '65', '/usr/bin/python3', 'build/test-relay.py', '--wsl-viewer']
    with sp.Popen(command, stdout=sp.PIPE, text=True, stderr=log, encoding='utf8') as peer:
        try:
            line = next((s for s in peer.stdout if s.startswith('["mini-remote:relay:')), None)
            assert line, 'isolated relay failed to start'
            invite, secret, _ = json.loads(line)
            if len(sys.argv) == 1 or package:
                env = dict(os.environ, LOCALAPPDATA=local, APPDATA=local,
                           MINI_XVFB_TEST='1', MINI_SMOKE_FRAMES='24')
                env.pop('MINI_SMOKE_WINDOW', None)
                path = os.environ['MINI_EXE'] if package else os.environ.get('MINI_EXE','target/debug/mini-remote.exe')
                viewer = Path(path).resolve(strict=True)
                if package:
                    env.pop('MINI_XVFB_TEST')
                result = sp.run([viewer,'--smoke'], input=invite+'\n'+secret+'\n', env=env,
                                text=True, encoding='utf8', errors='replace', capture_output=True, timeout=35)
                assert result.returncode == 0, (result.returncode, result.stdout[-240:], result.stderr[-640:])
                records = [json.loads(s) for s in result.stderr.splitlines() if s.startswith('{')]
                assert any(r['event']=='sdp_ok' and r['fields']['relay'] for r in records)
                assert any(r['event']=='smoke_pass' for r in records)
                assert secret not in result.stderr and invite not in result.stderr
            else:
                serial, = sys.argv[1:]
                assert re.fullmatch('emulator-[0-9]+', serial)
                adb = ['adb','-s',serial,'shell']
                sp.run([*adb, '-T', 'run-as', 'org.miniremote.lab', 'tee', 'relay-test.json'],
                       input=line.encode(), stdout=sp.DEVNULL, check=True)
                result = sp.check_output([*adb, 'am','instrument','-w','-e','class',
                    'org.miniremote.ProtocolTest#relayDesktop', '-e','relay','1',
                    'org.miniremote.lab.test/androidx.test.runner.AndroidJUnitRunner'],
                    text=True, encoding='utf8', errors='replace', timeout=45)
                assert 'OK (1 test)' in result, result
            assert 'Native viewer verified' in peer.stdout.read()
            assert peer.wait(10) == 0
            print('Packaged relay viewer decode passed' if package else
                  'Cross-platform relay, native decoder and virtual X11 keyboard/mouse passed')
        except BaseException:
            log.seek(0)
            print(log.read()[-1250:].decode('utf8','replace'), file=sys.stderr)
            peer.terminate()
            raise
