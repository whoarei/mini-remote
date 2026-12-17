"""Two independent GTK/Xvfb desktops, real encrypted RTC, temporary clipboards."""
import json
import os
from pathlib import Path
import runpy
import sys
import time

assert os.environ['DISPLAY'] != ':0' and os.environ['LAB_IP'] == '192.168.88.1'
assert os.environ['LAB_INPUT'] == 'xvfb' and os.geteuid() == 0
sys.path.insert(0,str(Path('host').resolve()))
m = runpy.run_path('host/mini-remote.py', run_name='text_test')
m['access_settings'].HOST = Path(os.environ['LAB_BIN'])
gtk, glib = m['Gtk'], m['GLib']
app = m['Pairing']()
app.unlocked = lambda: not app.locked
app.set_application_id('com.mini.Remote.TextTest')
assert app.register()
app.activate()
context = glib.MainContext.default()
clip = gtk.Clipboard.get(m['Gdk'].SELECTION_CLIPBOARD)
root = Path.home()


def wait(condition, timeout=12):
    start = time.monotonic()
    while not condition():
        if time.monotonic()-start > timeout:
            raise AssertionError('Timed out waiting for isolated text test')
        context.iteration(False)
        time.sleep(.003)


def host():
    assert not app.clipboard_enabled.get_active()
    app.clipboard_enabled.set_active(True)
    app.launch(os.environ['LAB_IP'], False)
    wait(lambda: app.until)
    print(app.current_code(), flush=True)
    wait(lambda: app.prompt)
    app.prompt.response(gtk.ResponseType.OK)
    wait(lambda: app.connected_at)
    win = gtk.Window()
    entry = gtk.Entry()
    win.add(entry)
    win.show_all()
    win.present()
    entry.grab_focus()
    win.get_window().focus(0)
    wait(lambda: entry.has_focus())
    (root/'focus-ready').touch()
    wait(lambda: entry.get_text() == '远程输入 ✓🌍')
    (root/'typed').touch()
    wait(lambda: clip.wait_for_text() == '发送给远端')
    clip.set_text('来自远端 🎯', -1)
    (root/'pushed').touch()
    wait(lambda: (root/'revoke').exists())
    app.clipboard_enabled.set_active(False)
    (root/'revoked').touch()
    wait(lambda: not app.child)
    win.destroy()


def client():
    from cli_test import attach
    cli = attach(m, app, wait)
    code=next(line.strip() for line in sys.stdin if len(line.strip())==8 and line.strip().isdigit())
    assert cli('client','connect',os.environ['LAB_IP'],'--code-stdin',secret=code)['accepted']
    wait(lambda: app.viewer and app.viewer.enabled and (root/'focus-ready').exists())
    assert cli('client','stats')['text_supported']
    log = root/'activity.jsonl'
    batch = root/'actions.json'
    image = root/'result.png'
    steps = [['wait','stable','--stable-ms','240'],['screenshot','--width','320','-o',str(image)],
             ['type','远程输入 ✓🌍','--frame','@last']]
    batch.write_text(json.dumps(steps))
    result = cli('run',str(batch),'--record',str(log))
    assert result['completed']==3 and image.exists() and result['results'][0]['stable']
    wait(lambda: (root/'typed').exists())
    assert '远程输入' not in log.read_text() and len(log.read_text().splitlines()) == 3
    clip.set_text('发送给远端',-1)
    assert cli('clipboard','push')['accepted']
    wait(lambda: (root/'pushed').exists())
    assert cli('client','clipboard','pull')['accepted']
    assert clip.wait_for_text() == '来自远端 🎯'
    (root/'revoke').touch()
    wait(lambda: (root/'revoked').exists())
    assert cli('clipboard','pull',expected=1)['error']=='disabled'
    batch.write_text(json.dumps([['wait','stable','--stable-ms','120'],['clipboard','push'],['type','unreachable']]))
    failed=cli('run',str(batch),expected=1)
    assert failed['failed_step']==2 and failed['completed']==1 and failed['error']=='disabled'
    assert cli('client','disconnect')['accepted']
    wait(lambda: not app.viewers)
    print('Unicode entry, push/pull, revocation, stable, batch, stop on error and redacted log passed')


try:
    if __name__ == 'text_host':
        host()
    else:
        client()
finally:
    app.exit_app()
