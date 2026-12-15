"""Exercise GTK viewing, decode acknowledgement and input against a synthetic peer."""
import os
import sys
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
        if time.monotonic()-start > seconds or app.viewer is None:
            raise AssertionError((app.remote_hint.get_text(),app.viewer and app.viewer.label.get_text()))
        ctx.iteration(False)
        time.sleep(.002)


with patch.object(m['access_settings'],'helper',return_value=[]):
    app.remote_tab.clicked()
app.target_ip.set_text(os.environ['LAB_IP'])
app.secret.set_text(next(line.strip() for line in sys.stdin if len(line.strip()) == 8 and line.strip().isdigit()))
app.start_remote.clicked()
v = app.viewer
assert v, app.remote_hint.get_text()
try:
    wait(lambda: v.enabled)
    assert v.received and v.layout and v.frame.get_width()==640 and v.frame.get_height()==480
    assert not app.child and app.session_action.get_visible()
    print('GTK displayed 640x480 and received input permission',flush=True)
    # Only the isolated lab harness supplies an Xvfb peer for input.
    if os.environ.get('LAB_INPUT')=='xvfb' and os.environ['LAB_IP']=='192.168.88.1':
        left,top,w,h=v.layout
        for kind in (gdk.EventType.BUTTON_PRESS,gdk.EventType.BUTTON_RELEASE):
            v.mouse(None,SimpleNamespace(type=kind,button=1,x=left+w/2,y=top+h/2))
        for down in (True,False):
            v.key(None,SimpleNamespace(keyval=gdk.KEY_a,hardware_keycode=38,state=0),down)
    start=time.monotonic()
    wait(lambda: time.monotonic()-start>0.55)
    v.quality.set_active_id('smooth')
    wait(lambda: v.enabled and v.epoch>=2)
    print('Quality change acknowledged',flush=True)
    app.session_action.clicked()
    start = time.monotonic()
    while app.viewer and time.monotonic()-start < 3:
        ctx.iteration(False)
        time.sleep(.005)
    assert app.viewer is None and app.action.get_sensitive()
    print('Controller disconnected and returned to idle',flush=True)
finally:
    if v:
        v.close()
    app.exit_app()
