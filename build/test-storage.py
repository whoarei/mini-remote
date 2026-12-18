"""Run with python3 build/test-storage.py /path/to/mini-host [--copy-profile].
Never start listeners or use the installed profile for any write."""
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory

with TemporaryDirectory(prefix="mini-storage-") as tmp:
    root = Path(tmp)
    binary = Path(sys.argv[1]).resolve()
    cfg = root/'config/mini-remote'
    cfg.mkdir(parents=True, mode=0o700)
    env = dict(os.environ, HOME=tmp, XDG_CONFIG_HOME=str(cfg.parent),
               XDG_DATA_HOME=str(root/'data'), XDG_STATE_HOME=str(root/'state'),
               XDG_CACHE_HOME=str(root/'cache'), XDG_RUNTIME_DIR=tmp)

    def helper(action, data=None):
        return json.loads(subprocess.check_output([binary, action], env=env,
            input=json.dumps(data).encode()+b'\n', stderr=subprocess.DEVNULL, timeout=12))

    def request(op, **values):
        return helper('--storage', dict(op=op, **values))

    if '--copy-profile' in sys.argv:
        source = Path(os.environ.get('XDG_CONFIG_HOME', Path.home()/'.config'))/'mini-remote'
        for name in ('device-name','audio.json','access.json','main-window.json','viewer-window.json','session-bar','appearance'):
            path = source/name
            if not path.is_symlink() and path.is_file():
                shutil.copy2(path,cfg/name)
        trusted = source/'trusted'
        if trusted.is_dir() and not trusted.is_symlink():
            (cfg/'trusted').mkdir(mode=0o700)
            for path in trusted.iterdir():
                if not path.is_symlink() and path.is_file() and len(path.name)==64:
                    shutil.copy2(path,cfg/'trusted'/path.name)
        assert any(cfg.iterdir()), 'no source profile'
    else:
        (cfg/'trusted').mkdir(mode=0o700)
        (cfg/'trusted'/('a'*64)).write_bytes(b'synthetic-private-key')
        (cfg/'access.json').write_text('{"paused":true,"blocked":["paused-device"]}')
        (cfg/'appearance').write_text('dark #123456')
        (cfg/'main-window.json').write_text('{"page":"settings","x":-1100}')
        (cfg/'device-name').write_text('书房')
    files = {f:f.read_bytes() for f in cfg.rglob('*') if f.is_file()}
    known = helper('--known')
    original_id = None
    for _ in range(2):
        assert request('initialize') and helper('--known')==known
        identity = request('identity')
        assert identity['id'].startswith('mr1-') and not identity['verified']
        assert original_id in (None,identity['id'])
        original_id = identity['id']
        assert request('identity_qr').startswith('iVBOR')
        assert (cfg/'identity/device.bin').stat().st_mode & 0o777 == 0o600
        assert all(path.read_bytes()==value for path,value in files.items())
    status = request('status')
    assert status['issues']==0 and len(status['devices'])==len(known)
    db = Path(status['root'])/'data/mini-remote.db'
    with sqlite3.connect(db) as conn:
        assert conn.execute('pragma integrity_check').fetchone()==('ok',)
        assert conn.execute("select count(*) from settings where key in ('access.json','host-access.bin')").fetchone()==(0,)
    assert request('history_policy')==dict(chat=True,transfer=False,connection=False,days=0)
    assert request('history_list')==[]
    archive = dict(path=str(root/'备份.mrbak'), password='testing-only-示例')
    assert request('export', **archive)
    assert request('restore', **archive)
    assert request('identity')['id']==original_id
    assert helper('--known')==known
    for path,value in files.items():
        if path.name=='access.json' or path.parent.name=='trusted':
            assert path.read_bytes()==value
    print('PASS: migrated twice, integrity, backup/restore, unchanged credentials.',
          'Legacy files:',len(files), 'Bindings:',len(known),'Host profile:',(cfg/'access.json').exists())
