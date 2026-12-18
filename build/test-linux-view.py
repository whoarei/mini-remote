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
os.environ['XDG_CONFIG_HOME'] = str(Path.home()/'first-controller')
os.environ['XDG_DATA_HOME'] = str(Path.home()/'first-data')
sys.path.insert(0, str(Path('host').resolve()))
m = runpy.run_path('host/mini-remote.py',run_name='viewer_test')
m['access_settings'].HOST = Path(os.environ['LAB_BIN'])
m['user_store'].HOST = m['access_settings'].HOST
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


def join(code, profile):
    # Separate device keys behind the same source IP.
    with patch.dict(os.environ, XDG_CONFIG_HOME=str(Path.home()/profile),
                    XDG_DATA_HOME=str(Path.home()/(profile+'-data'))):
        assert m['user_store'].request('initialize')
        return m['remote_view'].Viewer(app, dict(ip=os.environ['LAB_IP'], mode='code',
                                                  identity=True, code=code))


with patch.object(m['access_settings'],'helper',return_value=[]):
    app.remote_tab.clicked()
if os.environ.get('LAB_CLI'):
    from cli_test import attach
    cli = attach(m, app, wait)
    assert cli('status')['management']
assert not app.target_ip.get_text()
app.secret.set_text(invite())
app.start_remote.clicked()
first_id = app.selected_client
v = app.viewer
assert v, app.remote_hint.get_text()
second = replacement = None
try:
    wait(lambda: v.enabled)
    assert v.ip == os.environ['LAB_IP'] and v.window.get_visible()
    if os.environ.get('LAB_CLI'):
        assert cli('client', 'status')['state'] == 'connected'
        assert cli('host', 'invite', expected=1)['error'] == 'busy'
        assert cli('client', 'stats')['input_ready']
        assert cli('client', 'display', 'list')['view'] == v.view
        assert cli('client', 'display', 'select', '99', expected=2)['error'] == 'invalid_args'
        file = Path.home() / 'cli-crop.png'
        app.cli_enabled.set_active(False)
        assert cli('screenshot', '-o', str(file), expected=1)['error'] == 'disabled'
        assert not file.exists()
        app.cli_enabled.set_active(True)
        snap = cli('client', 'screenshot', '--region', '40,20,320,240', '--width', '160', '-o', str(file))
        image = m['remote_view'].GdkPixbuf.Pixbuf.new_from_file(str(file))
        assert (image.get_width(), image.get_height()) == (160, 120)
        assert cli('wait', 'change', '--timeout', '0', expected=1)['error'] == 'timeout'
        assert cli('click', '160', '0', '--frame', snap['frame'], expected=2)['error'] == 'invalid_args'
        if os.environ.get('LAB_INPUT') == 'xvfb' and os.environ['LAB_IP'] == '192.168.88.1':
            assert cli('click', '0', '0', '--frame', snap['frame'])['accepted']
            assert cli('key', 'ctrl+c')['accepted']
            assert cli('type', 'Test42')['accepted']
            assert cli('drag', '80', '90', '120', '130')['accepted']
            # Leave the cursor at center so a previously sampled position
            # cannot satisfy the first viewer's quarter-screen movement below.
            assert cli('scroll', '1', '320', '240')['accepted']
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
    code = invite()
    if os.environ.get('LAB_CLI'):
        assert cli('client', 'connect', os.environ['LAB_IP'], '--code-stdin', secret=code,
                   expected=1)['error']=='busy'
        assert [s['id'] for s in cli('client','sessions')]==[first_id]
    # Code-only discovery must also stop before consuming the invitation.
    with patch.object(v.window, 'present') as present:
        app.start_viewer(dict(mode='code',ip='',code=code))
        wait(lambda: len(app.viewers)==1)
        present.assert_called_once()
    second = join(code, 'second-controller')
    if os.environ.get('LAB_CLI'):
        # Mount the independent viewer in the routing fixture to exercise
        # ambiguous IP selection and cross-session frame protection.
        second_id = app.new_client_id()
        app.viewers[second_id] = second
        app.refresh_viewers()
    wait(lambda: second.enabled)
    assert second.received and second.frame.get_width() == 640 and v.enabled
    if os.environ.get('LAB_CLI'):
        assert [s['id'] for s in cli('client', 'sessions')] == [first_id, second_id]
        assert cli('status')['client']['state'] == 'multiple'
        out = Path.home() / 'selected.png'
        assert cli('screenshot', '-o', str(out), expected=1)['error'] == 'ambiguous_session'
        assert not out.exists()
        assert cli('-s', os.environ['LAB_IP'], 'client', 'stats', expected=1)['error'] == 'ambiguous_session'
        assert cli('client', 'disconnect', expected=1)['error'] == 'ambiguous_session'
        assert cli('click', '30', '40', expected=1)['error'] == 'ambiguous_session'
        assert cli('-s',second_id,'click','1','2','--frame',snap['frame'],expected=1)['error']=='stale_frame'
        selected = cli('-s', first_id, 'screenshot', '-o', str(out))
        assert selected['session'] == first_id and selected['frame'].split(':')[0] == snap['frame'].split(':')[0]
        assert cli('client', 'stats', '--session', second_id)['session'] == second_id
        print('CLI isolated two sessions with identical IP, including frame and disconnect checks', flush=True)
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
        wait(lambda: second.pointer and 15500 < second.pointer[1] < 17000)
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
    if os.environ.get('LAB_CLI'):
        assert cli('-s', first_id, 'move', '0', '0', '--frame', snap['frame'], expected=1)['error'] == 'stale_frame'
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
    if os.environ.get('LAB_CLI'):
        wait(lambda: first_id not in app.viewers, 4)
        assert app.viewer is second and not app.action.get_sensitive()
        assert cli('-s', first_id, 'client', 'disconnect', expected=1)['error'] == 'not_found'
        assert cli('-s', os.environ['LAB_IP'], 'client', 'status')['id'] == second_id
        assert cli('client', 'stats')['session'] == second_id
    else:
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
    replacement = join(invite(), 'first-controller')
    wait(lambda: replacement.enabled)
    assert second.enabled and second.epoch > epoch
    assert replacement.quality.get_active_id() == 'standard'
    print('New viewer inherited existing quality', flush=True)
    replacement.close()
    replacement.worker.wait(timeout=3)
    if os.environ.get('LAB_CLI'):
        assert cli('-s', second_id, 'client', 'disconnect')['accepted']
        wait(lambda: not app.viewers and app.action.get_sensitive())
    else:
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
