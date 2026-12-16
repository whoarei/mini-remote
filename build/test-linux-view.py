"""Exercise GTK viewing, decode acknowledgement and input against a synthetic peer."""
import os
import sys
import socket
import runpy
import time
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

assert os.environ['DISPLAY'] != ':0'
sys.path.insert(0, str(Path('host').resolve()))
m = runpy.run_path('host/mini-remote.py',run_name='viewer_test')
m['access_settings'].HOST = Path(os.environ['LAB_BIN'])
app = m['Pairing']()
app.set_application_id('com.mini.Remote.ViewTest')
assert app.register()
app.activate()
ctx = m['GLib'].MainContext.default()
gdk = m['Gdk']


def wait(predicate, seconds=15):
    start = time.monotonic()
    while not predicate():
        if time.monotonic()-start > seconds:
            raise AssertionError((app.remote_hint.get_text(),app.viewer and app.viewer.label.get_text()))
        ctx.iteration(False)
        time.sleep(.002)


def invite():
    return next(line.strip() for line in sys.stdin if len(line.strip()) == 8 and line.strip().isdigit())


def join():
    return m['remote_view'].Viewer(app, dict(ip=os.environ['LAB_IP'], mode='code', code=invite()))


with patch.object(m['access_settings'],'helper',return_value=[]):
    app.remote_tab.clicked()
if os.environ.get('LAB_CLI'):
    from cli_test import attach
    cli = attach(m, app, wait)
    assert cli('status')['management']
    assert cli('client', 'connect', os.environ['LAB_IP'], '--code-stdin', secret=invite())['accepted']
else:
    app.target_ip.set_text(os.environ['LAB_IP'])
    app.secret.set_text(invite())
    app.start_remote.clicked()
v = app.viewer
assert v, app.remote_hint.get_text()
second = replacement = None
try:
    wait(lambda: v.enabled)
    if os.environ.get('LAB_CLI'):
        assert cli('client', 'status')['state'] == 'connected'
        assert cli('host', 'invite', expected=1)['error'] == 'busy'
    assert v.received and v.layout and v.frame.get_width()==640 and v.frame.get_height()==480
    assert not app.child and app.session_action.get_visible()
    assert not v.screens.get_visible() and v.quality.get_visible()
    assert '控制屏幕' not in v.label.get_text()
    v.expand.clicked()
    assert v.full and v.expand.get_label() == '退出全屏'
    v.expand.clicked()
    assert not v.full and v.expand.get_label() == '全屏'
    print('GTK displayed 640x480 and received input permission',flush=True)
    if os.environ.get('LAB_AUDIO'):
        runpy.run_path('build/test-linux-audio.py')['verify_session'](v, wait)
    rejected = join()
    wait(lambda: rejected.closed)
    assert v.enabled
    second = join()
    wait(lambda: second.enabled, 30 if os.getenv('LAB_SLOW_APPROVAL') else 15)
    assert second.received and second.frame.get_width() == 640 and v.enabled
    wait(lambda: ' FPS · ' in app.session_info.get_text(), 4)
    assert app.session_info.get_text().endswith(' ms')
    print('Two separately paired viewers are receiving video', flush=True)
    with socket.socket() as probe:
        probe.settimeout(1)
        assert probe.connect_ex((os.environ['LAB_IP'], 47321)) != 0, 'invitation listener remained open after pairing'
    # Only the isolated lab harness supplies an Xvfb peer for input.
    test_input = os.environ.get('LAB_INPUT') == 'xvfb' and os.environ['LAB_IP'] == '192.168.88.1'
    if test_input:
        def move(viewer, fraction):
            left, top, w, h = viewer.layout
            viewer.mouse(None, SimpleNamespace(type=gdk.EventType.MOTION_NOTIFY,
                                               x=left+w*fraction, y=top+h/2))
            # Simulate a delayed pointer packet on the unordered channel.
            viewer.event(dict(t='cursor', epoch=viewer.epoch, id=viewer.target, x=1, y=1))
            assert viewer.pointer is None and not viewer.cursor.get_visible()

        move(v, .25)
        wait(lambda: second.pointer and second.pointer[1] < 20000)
        assert second.cursor.get_visible() and v.pointer is None
        # One move during the first controller's quiet period must survive it.
        move(second, .75)
        wait(lambda: v.pointer and v.pointer[1] > 45000)
        assert v.cursor.get_visible() and second.pointer is None
        print('Cursor handoff between two controllers passed', flush=True)
        left,top,w,h=v.layout
        for kind in (gdk.EventType.BUTTON_PRESS,gdk.EventType.BUTTON_RELEASE):
            v.mouse(None,SimpleNamespace(type=kind,button=1,x=left+w/2,y=top+h/2))
        for down in (True,False):
            v.key(None,SimpleNamespace(keyval=gdk.KEY_a,hardware_keycode=38,state=0),down)
    start=time.monotonic()
    wait(lambda: time.monotonic()-start>0.55)
    if test_input:
        assert v.pointer is None and not v.cursor.get_visible()
        assert second.pointer and 30000 < second.pointer[1] < 36000
    epoch = v.epoch
    v.quality.set_active_id('smooth')
    wait(lambda: v.enabled and v.epoch > epoch and second.enabled and second.quality.get_active_id() == 'smooth')
    if test_input:
        wait(lambda: second.pointer and 30000 < second.pointer[1] < 36000)
        assert v.pointer is None
    assert second.hevc == v.hevc == bool(os.getenv('LAB_HEVC'))
    if second.hevc:
        second.send('fallback', epoch=second.epoch)
        wait(lambda: v.enabled and second.enabled and not v.hevc and not second.hevc)
        print('Both viewers switched from HEVC to AVC without reconnecting', flush=True)
    print('Shared quality change acknowledged',flush=True)
    # Both clients have the same address. Disconnect only the first at the host.
    (Path.home() / 'disconnect-first').touch()
    wait(lambda: app.viewer is None and app.action.get_sensitive(), 4)
    assert second.enabled
    if test_input:
        left, top, w, h = second.layout
        for kind in (gdk.EventType.BUTTON_PRESS, gdk.EventType.BUTTON_RELEASE):
            second.mouse(None, SimpleNamespace(type=kind, button=3, x=left+w/3, y=top+h/3))
        for down in (True, False):
            second.key(None, SimpleNamespace(keyval=gdk.KEY_b, hardware_keycode=56, state=0), down)
    epoch = second.epoch
    second.quality.set_active_id('standard')
    start = time.monotonic()
    while not second.enabled and time.monotonic() - start < 4:
        ctx.iteration(False)
        time.sleep(.005)
    assert second.enabled and second.epoch > epoch
    print('Remaining viewer switched quality after first disconnected',flush=True)
    replacement = join()
    wait(lambda: replacement.enabled)
    assert second.enabled and second.epoch > epoch
    assert replacement.quality.get_active_id() == 'standard'
    print('New viewer inherited existing quality', flush=True)
    replacement.close()
    replacement.worker.wait(timeout=3)
    second.close()
    second.worker.wait(timeout=3)
finally:
    if replacement:
        replacement.close()
    if second:
        second.close()
    if v:
        v.close()
    app.exit_app()
