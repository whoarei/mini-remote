"""Exercise GTK viewing, decode acknowledgement and input against a synthetic peer."""
import os
import sys
import socket
import re
import runpy
import time
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

assert os.environ['DISPLAY'] != ':0'
os.environ['XDG_CONFIG_HOME'] = str(Path.home()/'first-controller')
os.environ['XDG_DATA_HOME'] = str(Path.home()/'first-data')
sys.path.insert(0, str(Path(__file__).resolve().parent / 'fixtures/gtk'))
sys.path.insert(0, str(Path('host').resolve()))
m = runpy.run_path('build/fixtures/gtk/mini-remote.py',run_name='viewer_test')
m['access_settings'].HOST = m['remote_view'].HOST = Path(os.environ['LAB_BIN'])
m['user_store'].HOST = m['access_settings'].HOST
app = m['RemoteApp']()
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



def focus(viewer):
    # Xvfb has no window manager to activate a newly shown viewer for us.
    viewer.window.get_window().focus(0)
    wait(viewer.window.is_active)


def join(password, profile):
    # Separate device keys behind the same source IP.
    with patch.dict(os.environ, XDG_CONFIG_HOME=str(Path.home()/profile),
                    XDG_DATA_HOME=str(Path.home()/(profile+'-data'))):
        assert m['user_store'].request('initialize')
        return m['remote_view'].Viewer(app, dict(ip=os.environ['LAB_IP'], mode='password',
                                                  identity=True, secret=password))


with patch.object(m['access_settings'],'helper',return_value=[]):
    app.remote_tab.clicked()
if os.environ.get('LAB_CLI'):
    from cli_test import attach
    cli = attach(m, app, wait)
    assert cli('status')['management']
assert not app.target_ip.get_text()
app.target_ip.set_text(os.environ['LAB_IP'])
if os.getenv('LAB_LOCAL_EDIT'):
    password = next(line.split()[1] for line in sys.stdin if line.startswith('LAB_ACCESS '))
    assert len(password)==32
else:
    # Xvfb helpers may print diagnostics before the lab host reports readiness.
    password = next(line.strip() for line in sys.stdin if re.fullmatch(r'[A-Za-z0-9_-]{32}', line.strip()))
# Both controllers share an IP. Authenticate both device identities for admission.
app.remote_identity = True
app.secret.set_text(password)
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
        stats = cli('client', 'stats')
        assert stats['input_ready'] and stats['target_fps'] == 60 and stats['target_mbps'] == 16
        assert stats['automatic_quality'] and stats['quality'] == 'high'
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
    wait(lambda: v.frame_rate.get_sensitive())
    focus(v)
    epoch = v.epoch
    with patch.object(v, 'send') as send:
        def key(symbol, code, down, state=0):
            v.key(None, SimpleNamespace(keyval=symbol, hardware_keycode=code, state=state), down)
        for button in (v.picture_button, v.audio.button):
            panel = button.get_popover()
            key(gdk.KEY_Shift_L, 50, True)
            send.reset_mock()
            panel.popup()
            wait(lambda: panel.get_visible())
            send.assert_any_call('release')
            send.reset_mock()
            if button is v.picture_button:
                assert panel.wide and v.quality.get_mapped() and v.display.mode.get_mapped()
                with patch.multiple(v, view=0):
                    v.set_options_enabled(True)
                    assert not v.native_video.get_sensitive() and not v.frame_rate.buttons['60'].is_sensitive()
                    assert v.frame_rate.get_active_id() == '30' and v.prefer_rate == 60
                with patch.multiple(v, video_modes=False, picture_controls=False):
                    v.set_options_enabled(True)
                    assert not v.frame_rate.get_sensitive() and v.video_hint.get_visible()
                v.set_options_enabled(True)
                assert v.frame_rate.get_active_id() == '60' and v.native_video.get_active_id() == 'native'
                v.display.mode.buttons[1000].clicked()
                assert v.display.zoom == 1000 and not v.display.filter.get_sensitive()
                assert '100%' in button.get_label()
                v.display.up.clicked()
                v.display.filter.buttons[3].clicked()
                assert v.display.zoom > 1000 and v.display.sharpness == 3
                size = v.window.get_size()
                v.window.resize(552, 310)
                wait(lambda: panel.tabs.get_mapped() and panel.get_allocated_width() <= 552)
                assert not v.display.mode.get_mapped() and v.reset_video.get_mapped()
                panel.tabs.buttons['display'].clicked()
                wait(lambda: v.display.reset.get_mapped() and not v.quality.get_mapped())
                assert not v.reset_video.get_mapped()
                v.display.reset.clicked()
                assert (v.display.zoom, v.display.sharpness) == (0, 2)
                for symbol, code, zoom in ((gdk.KEY_1, 10, 1000), (gdk.KEY_0, 19, 0)):
                    for down in (True, False):
                        key(symbol, code, down, gdk.ModifierType.CONTROL_MASK)
                    assert v.display.zoom == zoom
                assert v.control_timer is None and panel.get_visible()
                assert not any(call.args[0] == 'view' for call in send.call_args_list)
                v.window.resize(*size)
                wait(lambda: panel.wide and v.quality.get_mapped() and panel.get_allocated_width() > 552)
                assert not panel.tabs.get_mapped() and v.display.mode.get_mapped()
            for down in (True, False):
                key(gdk.KEY_Tab, 23, down)
                key(gdk.KEY_a, 38, down)
            panel.popdown()
            wait(lambda: not panel.get_visible())
            key(gdk.KEY_Escape, 9, False)
            key(gdk.KEY_Shift_L, 50, False)
            assert not any(call.args[0] == 'key' for call in send.call_args_list)
        send.reset_mock()
        for symbol, code, zoom in ((gdk.KEY_1, 10, 1000), (gdk.KEY_0, 19, 0)):
            key(gdk.KEY_Control_L, 37, True)
            for down in (True, False):
                key(symbol, code, down, gdk.ModifierType.CONTROL_MASK)
            key(gdk.KEY_Control_L, 37, False)
            assert v.display.zoom == zoom
        assert not any(call.args[0] in ('key', 'view', 'mouse') for call in send.call_args_list)
        send.reset_mock()
        key(gdk.KEY_Control_L, 37, True)
        key(gdk.KEY_c, 54, True)
        key(gdk.KEY_c, 54, False)
        key(gdk.KEY_Control_L, 37, False)
        assert [(call.kwargs['scan'],call.kwargs['down']) for call in send.call_args_list
                if call.args[0]=='key'] == [(29,True),(46,True),(46,False),(29,False)]
        # A panned dual canvas puts the split 32 logical pixels from
        # the left edge. One pixel to its left is the last point of view 1.
        assert v.target == 1
        with patch.multiple(v, view=0, enabled=True,
                            layout=(-928, 0, 1920, 540)):
            send.reset_mock()
            for x in (31, 32):
                v.mouse(None, SimpleNamespace(type=gdk.EventType.BUTTON_PRESS,
                                               button=1, x=x, y=20))
            assert [call.args[0] for call in send.call_args_list] == ['mouse', 'select']
            assert send.call_args_list[0].kwargs['x'] == 65535
            assert send.call_args_list[1].kwargs['id'] == 2 and not v.enabled
    assert v.epoch == epoch
    print('Local menus, Ctrl shortcuts, zoom and panned dual input passed', flush=True)
    if os.environ.get('LAB_AUDIO'):
        runpy.run_path('build/test-linux-audio.py')['verify_session'](v, wait)
    if os.environ.get('LAB_CLI'):
        assert cli('client', 'connect', os.environ['LAB_IP'], '--password-stdin', secret=password,
                   expected=1)['error']=='busy'
        assert [s['id'] for s in cli('client','sessions')]==[first_id]
    with patch.object(v.window, 'present') as present:
        app.start_viewer(dict(mode='password',ip=os.environ['LAB_IP'],secret=password))
        wait(lambda: len(app.viewers)==1)
        present.assert_called_once()
    # Respect the existing same-address login interval even on a fast local machine.
    start = time.monotonic()
    wait(lambda: time.monotonic() - start > 1.1)
    if os.getenv('LAB_OLD_BIN'):
        # Use a real pre-0.38 protocol worker alongside the current controller.
        owner = v.control.copy()
        with patch.object(m['remote_view'], 'HOST', Path(os.environ['LAB_OLD_BIN'])):
            old = join(password, 'old-controller')
        try:
            # Android keeps its loading overlay until this virtual screen is selected.
            wait(lambda: old.enabled or old.closed)
            assert not old.closed and old.received
            assert (old.frame.get_width(), old.frame.get_height()) == (960, 540)
            events = Path(os.environ['EVENTS'])
            before = events.read_text().count('button 2,')
            for down in (True, False):
                old.send('mouse', epoch=old.epoch, id=old.target, seq=1 + int(not down),
                         x=1234, y=1234, button=2, down=down)
            shown = time.monotonic()
            wait(lambda: old.closed, 11)
            assert time.monotonic() - shown >= 4
            assert events.read_text().count('button 2,') == before
            assert v.enabled and v.control == owner
            print('Old controller saw only the upgrade notice. Current owner unchanged.', flush=True)
        finally:
            old.close()
    second = join(password, 'second-controller')
    if os.environ.get('LAB_CLI'):
        # Mount the independent viewer in the routing fixture to exercise
        # ambiguous IP selection and cross-session frame protection.
        second_id = app.new_client_id()
        app.viewers[second_id] = second
        app.refresh_viewers()
    wait(lambda: second.enabled)
    assert second.received and second.frame.get_width() == 640 and v.enabled
    assert v.owns_input() and not second.owns_input() and v.control['version'] > 0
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
        assert cli('-s',second_id,'click','1','2',expected=1)['error']=='busy'
        assert cli('-s',second_id,'screenshot','-o',str(Path.home()/'observer.png'))['session']==second_id
        selected = cli('-s', first_id, 'screenshot', '-o', str(out))
        assert selected['session'] == first_id and selected['frame'].split(':')[0] == snap['frame'].split(':')[0]
        assert cli('client', 'stats', '--session', second_id)['session'] == second_id
        print('CLI isolated two sessions with identical IP, including frame and disconnect checks', flush=True)
    wait(lambda: ' FPS · ' in app.session_info.get_text(), 4)
    assert app.session_info.get_text().endswith(' ms')
    print('Two authenticated viewers are receiving video', flush=True)
    assert v.video_modes and second.video_modes
    wait(lambda: v.frame_rate.get_sensitive())
    assert v.picture_controls and second.picture_controls
    assert v.quality.get_active_id()=='auto' and v.effective_quality=='high'
    epoch = v.epoch
    v.frame_rate.buttons['30'].clicked()
    wait(lambda: v.enabled and v.epoch > epoch and '30 fps' in second.target_info)
    assert '30 fps' in v.target_info and second.frame_rate.get_active_id()=='60'
    assert v.target_fps == second.target_fps == 30
    wait(lambda:v.frame_rate.get_sensitive())
    epoch=v.epoch
    v.frame_rate.set_active_id('15')
    wait(lambda:v.enabled and v.epoch>epoch and '15 fps' in second.target_info)
    wait(lambda:v.frame_rate.get_sensitive())
    epoch=v.epoch
    v.display.filter.buttons[1].clicked()
    v.reset_video.clicked()
    wait(lambda:v.enabled and v.epoch>epoch and '60 fps' in v.target_info)
    assert v.display.sharpness == 1
    v.display.reset.clicked()
    print('Shared video respects the second controller’s 30 fps ceiling', flush=True)
    # Only the isolated lab harness supplies an Xvfb peer for input.
    test_input = os.environ.get('LAB_INPUT') == 'xvfb' and os.environ['LAB_IP'] == '192.168.88.1'
    if test_input:
        def move(viewer, fraction):
            left, top, w, h = viewer.layout
            with patch.object(viewer.window, 'is_active', return_value=True):
                for step in ([0] if viewer.mouse_gate.active else [-3, -2, -1, 0]):
                    with patch.object(time, 'monotonic_ns', return_value=(1000+step*100)*1000000):
                        viewer.mouse(None, SimpleNamespace(type=gdk.EventType.MOTION_NOTIFY,
                                                           x=left+w*fraction+step*5, y=top+h/2))
            # Simulate a delayed pointer packet on the unordered channel.
            viewer.event(dict(t='cursor', epoch=viewer.epoch, id=viewer.target, x=1, y=1))
            assert viewer.pointer is None and not viewer.cursor.get_visible()

        if os.getenv('LAB_LOCAL_EDIT'):
            import fcntl
            root = Path.home()
            (root/'rotate-password').touch()
            wait(lambda: (root/'rotated').exists())
            password = (root/'new-login').read_text()
            assert second.enabled and v.enabled
            with (root/'mini-remote/.local-edit.lock').open('w') as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                start = time.monotonic()
                wait(lambda: time.monotonic() - start > .15)
                for viewer in (v, second):
                    focus(viewer)
                    for down in (True, False):
                        viewer.key(None,SimpleNamespace(keyval=gdk.KEY_z,hardware_keycode=52,state=0),down)
                wait(lambda: time.monotonic() - start > .65)
                assert 'keycode 52 ' not in Path(os.environ['EVENTS']).read_text()
            start = time.monotonic()
            wait(lambda: time.monotonic() - start > .1)
            print('Live policy replaced and both remote keyboards paused', flush=True)
        if os.getenv('LAB_CURSOR'):
            move(v, .4)
            wait(lambda: second.pointer and 25000 < second.pointer[1] < 27000)
            viewers = (v,second)
            wait(lambda: all(w.shape_image for w in viewers))
            original = [w.shape_image.get_pixels() for w in viewers]
            assert original[0] == original[1]
            (Path.home()/'change-cursor').touch()
            wait(lambda: all(w.shape_image and w.hotspot == (9,13) for w in viewers), 4)
            assert v.shape_image.get_pixels() == second.shape_image.get_pixels()
            assert v.shape_image.get_pixels()[:8] == bytes([255,0,0,128,0,0,255,255])
            wait(lambda: all(w.shape_image and w.shape_image.get_pixels() == original[0]
                             for w in viewers), 4)
            print('Stationary cursor shape and hotspot reached both WebRTC viewers',flush=True)
        move(v, .25)
        wait(lambda: second.pointer and 15500 < second.pointer[1] < 17000)
        assert second.cursor.get_visible() and v.pointer is None
        # A second viewer cannot take control by moving, even over 300 ms.
        left, top, w, h = second.layout
        point = dict(button=1, x=left+w*.65, y=top+h/2)
        with patch.object(second.window, 'is_active', return_value=True):
            for dx in range(5):
                second.mouse(None, SimpleNamespace(type=gdk.EventType.MOTION_NOTIFY,
                                                     x=point['x']+dx*6, y=point['y']))
        assert not second.owns_input() and not second.mouse_gate.active
        v.send_key(42, True)
        wait(lambda: second.control['mode'] == 'held')
        assert not second.request_control('take')
        v.send_key(42, False)
        wait(lambda: second.control['mode'] == 'busy')
        for kind in (gdk.EventType.BUTTON_PRESS, gdk.EventType.BUTTON_RELEASE):
            second.mouse(None, SimpleNamespace(type=kind, **point))
        assert not second.mouse_gate.claiming
        wait(lambda: second.control['mode'] == 'idle', 7)
        old = v.control['version']
        recorded = Path(os.environ['EVENTS'])
        before = recorded.read_text().count('button 1,')
        second.mouse(None, SimpleNamespace(type=gdk.EventType.BUTTON_PRESS, **point))
        wait(lambda: second.owns_input() and not v.owns_input())
        second.mouse(None, SimpleNamespace(type=gdk.EventType.BUTTON_RELEASE, **point))
        assert second.mouse_gate.active and not second.mouse_gate.buttons
        with patch.object(second.window, 'is_active', return_value=True):
            second.mouse(None, SimpleNamespace(type=gdk.EventType.MOTION_NOTIFY, **point))
        assert recorded.read_text().count('button 1,') == before
        assert second.pointer and 15500 < second.pointer[1] < 17000
        move(second, .75)
        wait(lambda: v.pointer and v.pointer[1] > 45000)
        assert v.cursor.get_visible() and second.pointer is None
        if os.environ.get('LAB_CLI'):
            assert cli('-s', first_id, 'client', 'control', 'take')['requested']
        else:
            assert v.request_control('take')
        wait(lambda: v.owns_input() and not second.owns_input())
        # Same operator and view again, but a queued pre-transfer input is stale.
        for down in (True, False):
            v.input.put_nowait(dict(t='key', epoch=v.epoch, id=v.target, lease=old, scan=44, down=down))
        if os.getenv('LAB_CONTROL'):
            (Path.home()/'input-pause').touch()
            wait(lambda: v.control['mode'] == second.control['mode'] == 'paused')
            assert not second.request_control('take')
            (Path.home()/'input-resume').touch()
            wait(lambda: v.control['mode'] == 'local')
            assert not v.request_control('take')
            wait(lambda: v.control['mode'] == 'free', 5)
            assert v.request_control('claim')
            wait(v.owns_input)
        print('Exclusive input, held keys, idle claim and explicit takeover passed', flush=True)
        focus(v)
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
        assert 'keycode 52 ' not in recorded.read_text()
    epoch = v.epoch
    v.quality.set_active_id('smooth')
    wait(lambda: v.enabled and v.epoch > epoch and second.enabled and second.effective_quality == 'smooth')
    if os.environ.get('LAB_CLI'):
        assert cli('-s', first_id, 'move', '0', '0', '--frame', snap['frame'], expected=1)['error'] == 'stale_frame'
    if test_input:
        wait(lambda: second.pointer and 30000 < second.pointer[1] < 36000)
        assert v.pointer is None
        # Changing quality on the same monitor must not require another click.
        # The plain F11 is local, Ctrl+F11 and the menu chord reach only Xvfb.
        assert v.window.is_active() and not v.needs_target_click
        for symbol, code, down in [(gdk.KEY_Control_L, 37, True), (gdk.KEY_F11, 95, True),
                                   (gdk.KEY_F11, 95, False), (gdk.KEY_Control_L, 37, False)]:
            v.key(None, SimpleNamespace(keyval=symbol, hardware_keycode=code, state=0), down)
        assert not v.full
        v.control_menu.popup()
        wait(v.control_menu.get_visible)
        assert v.remote_alt_f4.get_sensitive()
        v.remote_alt_f4.clicked()
        wait(lambda: all(recorded.read_text().count(f'keycode {code} ') >= 2 for code in (95, 64, 70)))
        assert v.enabled and not v.closed
        print('Ctrl+F11 and remote Alt+F4 reached Xvfb after a quality change', flush=True)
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
        wait(lambda: second.control['mode'] == 'free')
        assert second.request_control('claim')
        wait(second.owns_input)
        focus(second)
        left, top, w, h = second.layout
        for kind in (gdk.EventType.BUTTON_PRESS, gdk.EventType.BUTTON_RELEASE):
            second.mouse(None, SimpleNamespace(type=kind, button=3, x=left+w/3, y=top+h/3))
        for down in (True, False):
            second.key(None, SimpleNamespace(keyval=gdk.KEY_b, hardware_keycode=56, state=0), down)
    epoch = second.epoch
    second.quality.set_active_id('standard')
    start = time.monotonic()
    wait(lambda: second.enabled and second.epoch > epoch, 4)
    print('Remaining viewer switched quality after first disconnected',flush=True)
    replacement = join(password, 'first-controller')
    wait(lambda: replacement.enabled)
    assert second.enabled and second.epoch > epoch
    assert replacement.effective_quality == 'standard'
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
