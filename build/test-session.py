"""Run with dbus-run-session -- xvfb-run -a /usr/bin/python3 build/test-session.py."""
import json
import os
from pathlib import Path
import runpy
import shlex
import shutil
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import time
from unittest.mock import Mock, patch

contract = json.loads(Path(__file__).with_name('ui-contract.json').read_text(encoding='utf-8'))


def wait(predicate):
    deadline = time.monotonic() + 4
    while not predicate():
        if time.monotonic() > deadline:
            raise AssertionError('Session state did not change')
        context.iteration(False)
        time.sleep(.005)


def screenshot(name, widget=None):
    directory = os.getenv('MINI_UI_PREVIEW')
    if not directory:
        return
    deadline = time.monotonic() + .34
    wait(lambda: time.monotonic() >= deadline)
    window = (widget or app.window).get_window()
    image = module['Gdk'].pixbuf_get_from_window(window, 0, 0, window.get_width(), window.get_height())
    image.savev(str(Path(directory) / ('deepin-' + name + '.png')), 'png', [], [])


def start(events, ignore_stop=False):
    # Deliver multiple events in one write, as when GTK has been busy.
    script = 'import signal, time\n'
    if ignore_stop:
        script += 'signal.signal(signal.SIGTERM, signal.SIG_IGN)\n'
    script += f'print({events!r}, flush=True)\n'
    if events.startswith('PAIR ') and 'PAIRED ' not in events:
        script += "input()\nassert input() == 'CLOSE_WINDOW'\nprint('CLOSING',flush=True)\n"
    elif 'CONNECTED 1' in events and 'CONNECTED 2' not in events:
        script += "input()\nassert input() in ('DISCONNECT 1', 'DISCONNECT_ALL')\n"
    elif ignore_stop:
        script += 'time.sleep(10)'
    else:
        script += "input()\nwhile input() not in ('STOP','DISCONNECT_ALL'): pass\n"
    spawn = subprocess.Popen
    def worker(args, **kwargs):
        return spawn([sys.executable, '-c', script], **kwargs)
    with patch.object(subprocess, 'Popen', worker):
        app.action.clicked()
    return app.child


def check_tab_strip():
    # Even if expansion moves the panel up near the bottom of the screen,
    # no disconnect action may overlap the old tab's horizontal span.
    bar = app.bar
    for right in (False, True):
        bar.right = right
        bar.expand(False)
        wait(lambda: bar.get_allocated_width() <= 40)
        tab_width = bar.get_allocated_width()
        assert tab_width >= 30
        bar.expand(True, 3)
        wait(lambda: bar.get_allocated_width() > 200)
        buttons = [row[2] for row in bar.rows.values()]
        if bar.footer.get_visible():
            buttons.append(bar.end_all)
        for button in buttons:
            x, _ = button.translate_coordinates(bar, 0, 0)
            assert button.get_allocated_width() > 1
            if right:
                assert x + button.get_allocated_width() <= bar.get_allocated_width() - tab_width
            else:
                assert x >= tab_width


def walk(widget):
    from gi.repository import Gtk
    yield widget
    if isinstance(widget, Gtk.Container):
        for child in widget.get_children():
            yield from walk(child)


def check_main_zoom():
    from gi.repository import Gdk, Gtk
    ctrl = Gdk.ModifierType.CONTROL_MASK

    def press(key, state=ctrl):
        return app.help_key(None, Mock(keyval=key, state=state))

    assert not press(Gdk.KEY_minus, 0)
    assert not press(Gdk.KEY_equal, ctrl | Gdk.ModifierType.MOD1_MASK)
    assert press(Gdk.KEY_plus, ctrl | Gdk.ModifierType.SHIFT_MASK)
    assert press(Gdk.KEY_equal)
    assert app.zoom_label.get_visible() and app.zoom_label.get_text() == '120%'
    assert app.brand.get_pixbuf().get_width() == 34
    app.window_state.flush()
    other = Gtk.Window()
    assert module['WindowState'](other, 'main', (950, 600)).zoom == 120
    other.destroy()
    for _ in range(4):
        assert press(Gdk.KEY_KP_Add)
    assert app.appearance.zoom == 150
    screenshot('zoom-in')
    assert press(Gdk.KEY_KP_0) and app.appearance.zoom == 100
    assert press(Gdk.KEY_KP_Subtract) and app.appearance.zoom == 90
    assert press(Gdk.KEY_minus) and press(Gdk.KEY_minus)
    assert app.appearance.zoom == 80
    assert press(Gdk.KEY_0) and not app.zoom_label.get_visible()
    assert app.brand.get_pixbuf().get_width() == 28


def check_login_settings():
    from gi.repository import GLib, Gtk
    import login_screen
    button = next(b for b in walk(app.access_page)
                  if isinstance(b, Gtk.Button) and b.get_label() == '管理登录前远控…')
    def fill():
        dialog = app.login_dialog
        fields = [e for e in walk(dialog) if isinstance(e, Gtk.Entry)]
        for entry in fields:
            entry.set_text('isolated-fixture')
        dialog.response(Gtk.ResponseType.OK)
        return False
    with patch.object(login_screen, 'status', return_value='已关闭'), \
            patch.object(subprocess, 'run', return_value=Mock(returncode=0)) as action:
        GLib.idle_add(fill)
        button.clicked()
        wait(lambda: button.get_sensitive())
        assert app.login_dialog is None and app.editing
        assert action.call_args.args[0] == ['/usr/bin/pkexec', login_screen.HELPER, 'configure']
        assert json.loads(action.call_args.kwargs['input']) == dict(
            action='enable', interface='test0', secret='isolated-fixture')
        def disable():
            app.login_dialog.response(Gtk.ResponseType.REJECT)
            return False
        GLib.idle_add(disable)
        button.clicked()
        wait(lambda: button.get_sensitive())
        assert json.loads(action.call_args.kwargs['input']) == {'action': 'disable'}


def check_transfers(chat, send, clipboard):
    import base64
    from gi.repository import GdkPixbuf, GLib, Gtk
    from chat_transfers import receive_directory

    def action(item, name):
        matches = [b for b in walk(item['widget']) if isinstance(b,Gtk.Button)
                   and b.get_accessible().get_name()==name]
        assert len(matches)==1,name
        assert matches[0].get_tooltip_text().startswith(name)
        assert not matches[0].get_label()
        return matches[0]

    def event(t, id='4', **values):
        chat.event(dict(t=t,sid='r2',id=id,**values))

    room=chat.rooms['r2']
    photo=room['items'][-1]
    folder=Path(config)/'文档'/'mini-remote'/'received'
    with patch.object(GLib,'get_user_special_dir',return_value=str(folder.parent.parent)):
        assert receive_directory()==folder
    chat.transfers.folder=folder
    action(photo,'复制图片').clicked()
    send.assert_called_with('copy_image',room,id='4')
    full=GdkPixbuf.Pixbuf.new(GdkPixbuf.Colorspace.RGB,False,8,600,340)
    full.fill(0x101829ff)
    event('copy_image',data=base64.b64encode(full.save_to_bufferv('png',[],[])[1]))
    assert clipboard.wait_for_image().get_width()==600 and not folder.exists()
    action(photo,'放大预览').clicked()
    send.assert_called_with('preview',room,id='4')
    event('preview',data=base64.b64encode(full.save_to_bufferv('png',[],[])[1]))
    preview=next(w for w in Gtk.Window.list_toplevels() if w.get_title()==photo['name'])
    assert any(b.get_tooltip_text()=='另存为' for b in walk(preview))
    preview.destroy()
    action(photo,'保存原图').clicked()
    assert folder.is_dir()
    send.assert_called_with('save_image',room,id='4',dir=str(folder))
    target=folder/'月下湖畔 (1).png'
    event('saved',path=str(target),name=target.name)
    assert photo['name']==target.name
    with patch.object(chat.transfers,'reveal') as reveal:
        action(photo,'打开所在目录').clicked()
        reveal.assert_called_once_with(str(target))
    names=[]
    def cancel_picker():
        dialog=next(w for w in Gtk.Window.list_toplevels() if isinstance(w,Gtk.FileChooserDialog))
        names.append(dialog.get_current_name())
        dialog.response(Gtk.ResponseType.CANCEL)
        return False
    send.reset_mock()
    GLib.idle_add(cancel_picker)
    action(photo,'另存为').clicked()
    assert names==[target.name]
    send.assert_not_called()
    with patch.object(chat.transfers,'choose',return_value=str(folder/'月下湖畔.png')):
        action(photo,'另存为').clicked()
        send.assert_called_with('save_image',room,id='4',dir=str(folder),name='月下湖畔.png')
    event('saved',path=str(folder/'月下湖畔.png'),name='月下湖畔.png')
    event('file','6',out=False,name='测试资料.pdf',size=4096)
    doc=room['items'][-1]
    action(doc,'接收').clicked()
    send.assert_called_with('accept',room,id='6',dir=str(folder))
    event('error','6',retry=True,message='不可写')
    assert action(doc,'重试接收').get_sensitive()
    with patch.object(chat.transfers,'choose',return_value=str(folder/'验收.pdf')):
        action(doc,'另存为').clicked()
        send.assert_called_with('accept',room,id='6',dir=str(folder),name='验收.pdf')
    event('started','6')
    assert chat.hint.get_text()!='不可写'
    event('progress','6',bytes=1024,bytes_per_second=1572864,eta_seconds=3720)
    assert doc['rate_label'].get_text()=='1.5 MB/s'
    assert doc['eta_label'].get_text()=='剩余 1 小时 2 分'
    action(doc,'暂停传输').clicked()
    send.assert_called_with('pause',room,id='6')
    event('paused','6',paused=True)
    event('progress','6',bytes=2048)
    assert doc['bar'].get_fraction()==.5 and '已暂停' in doc['status_label'].get_text()
    assert doc['rate_label'] is None
    action(doc,'继续传输').clicked()
    send.assert_called_with('resume',room,id='6')
    event('paused','6',paused=False)
    assert doc['rate_label'].get_text()=='测速中…'
    wait(lambda:not app.pages.get_transition_running())
    screenshot('transfers')
    event('done','6',path=str(folder/'验收.pdf'),name='验收.pdf')
    with patch.object(chat.transfers,'choose',return_value=str(folder/'副本.pdf')):
        action(doc,'另存为').clicked()
        send.assert_called_with('save_copy',room,id='6',source=str(folder/'验收.pdf'),
                                size=4096,dir=str(folder),name='副本.pdf')
    event('saved','6',path=str(folder/'副本.pdf'),name='副本.pdf')
    chat.filter.set_active(True)
    action(doc,'定位到消息').clicked()
    assert not chat.filter.get_active()


def check_idle():
    wait(lambda: app.child is None)
    assert app.peer_ip is None and app.connected_at is None
    assert not app.bar.is_visible() and not app.end_item.get_sensitive()
    assert not app.end_item.get_visible() and not app.cancel_pairing.get_visible()
    assert app.client_address.get_label() == '暂无连接的客户端'
    assert not app.client_status.get_visible() and not app.client_status.get_label()
    assert app.action.get_visible() and app.action.get_sensitive() and not app.digits.get_visible() and not app.code.get_text()
    assert app.address_view.get_visible_child() is app.local_ip
    assert app.local_ip.get_text() == '192.168.1.2'
    assert not app.copy_code.get_visible() and not app.progress.get_visible()
    assert app.details.get_visible_child_name() == 'help' and not app.member_rows
    assert '2 分钟' in app.detail.get_text() and not app.bottom.get_visible()
    assert ip not in app.item.get_label() and ip not in app.bar.status.get_text()


with TemporaryDirectory() as config:
    os.environ['XDG_CONFIG_HOME'] = config
    os.environ['XDG_CACHE_HOME'] = config
    host = Path(__file__).resolve().parents[1] / 'host'
    if '--package-layout' in sys.argv:
        root = host.parent
        host = Path(config) / 'usr/lib/mini-remote'
        host.mkdir(parents=True)
        for line in (root / 'build/package.sh').read_text().splitlines():
            if line.startswith('install -m ') and line.endswith('"$bin/"'):
                for source in shlex.split(line)[3:-1]:
                    if source.startswith('host/'):
                        shutil.copy2(root / source, host)
        version = json.loads((root / 'client/tauri.conf.json').read_text())['version']
        (host / 'VERSION').write_text(version)
    sys.path.insert(0, str(host))
    module = runpy.run_path(str(host / 'mini-remote.py'), run_name='session_test')
    for name in ('diagnostics','host_session','host_access','viewer_controls','conversation','chat_transfers','device_name','login_screen','window_state'):
        assert Path(sys.modules[name].__file__).parent == host
    app = module['Pairing']()
    app.unlocked = lambda: not app.locked
    # Never register against the running desktop application's bus name.
    app.set_application_id('com.mini.Remote.SessionTest')
    assert app.register()
    context = module['GLib'].MainContext.default()
    # Use only this test's temporary XDG profile and virtual desktop.
    state_dir = Path(config) / 'mini-remote'
    state_dir.mkdir(exist_ok=True)
    main_path = state_dir / 'main-window.json'
    main_path.write_text('{"page":"settings"}')
    fit = sys.modules['window_state'].fit
    primary = Mock(x=0, y=32, width=1280, height=992)
    left = Mock(x=-1600, y=0, width=1600, height=900)
    bounds = (-1460, 40, 950, 600)
    assert fit(bounds, [left, primary], primary) == bounds
    assert fit(bounds, [primary], primary) == (165, 228, 950, 600)
    assert fit((70, 30, 4096, 2160), [primary], primary, (0, 46)) == (0, 32, 1280, 946)
    viewer_path = state_dir / 'viewer-window.json'
    viewer_path.write_text('{')
    viewer = module['Gtk'].Window()
    state = module['WindowState'](viewer, 'viewer', (960, 620))
    assert viewer.get_default_size() == (960, 620)
    viewer.show_all()
    viewer.move(53, 61)
    viewer.resize(825, 551)
    wait(lambda: state.bounds == (53, 61, 825, 551))
    viewer.destroy()
    restored = module['Gtk'].Window()
    state = module['WindowState'](restored, 'viewer', (960, 620))
    assert restored.get_default_size() == (825, 551) and restored.get_position() == (53, 61)
    restored.destroy()
    # Keep the GTK test off the LAN. Model helper lifetime using stdin EOF.
    helper = Path(config) / 'presence'
    helper.write_text('#!/usr/bin/python3\nimport sys\n'
                      'if sys.argv[1]=="--local-desktop":print(\'{"name":"机灵的耳廓狐","hostname":"Studio-PC"}\');sys.exit()\n'
                      'assert sys.argv[1:] in (["--presence"],["--conversation"])\n'
                      'if sys.argv[1]=="--conversation":print(\'{"t":"listen_ready"}\',flush=True)\nassert not sys.stdin.read()\n')
    helper.chmod(0o700)
    with patch('socket.gethostname', return_value='Studio-PC'), patch.object(module['access_settings'], 'HOST', helper):
        updates = module['updates']
        with patch.object(updates, 'check', return_value=updates.Release('99.0.0', 1024, '0'*64)) as query:
            # Drive the five-second discovery tick explicitly under the mock
            # below, so screenshot timings cannot start a real LAN scan.
            with patch.object(app, 'refresh_visible', return_value=False):
                app.prepare()
            wait(lambda: app.background_check is None)
            assert app.update_dot.get_visible() and '99.0.0' in app.version_button.get_tooltip_text()
            assert updates.read_check(app.check_path) == (app.last_check, '99.0.0')
            app.check_if_due()
            query.assert_called_once()
            app.last_check -= updates.WEEK
            query.side_effect = OSError('offline')
            app.check_if_due()
            wait(lambda: app.background_check is None)
            assert query.call_count == 2 and app.update_dot.get_visible()
        initial = app.presence
        chat_worker = app.chat.child
        assert chat_worker and chat_worker.poll() is None
        assert initial.poll() is None and app.child is None
        app.maintain_presence()
        assert app.presence is initial
        assert app.chat.child is chat_worker
        initial.kill()
        initial.wait()
        app.maintain_presence()
        presence = app.presence
        assert presence is not initial and presence.poll() is None and initial.stdin.closed
    assert app.clients_item in app.menu.get_children()
    assert app.clients_item.get_label() == '客户端'
    assert app.end_item in app.clients_item.get_submenu().get_children()
    app.interfaces = lambda: {'192.168.1.2': 'test0'}
    assert not app.window.get_visible()
    app.show_window()
    assert app.pages.get_visible_child_name() == 'settings'
    app.host_tab.set_active(True)
    header = app.window.get_titlebar()
    assert not header.get_show_close_button()
    assert app.window.get_default_size() == tuple(contract['window'])
    buttons = [b for b in header.get_children() if isinstance(b, module['Gtk'].Button)]
    assert set(buttons) == {app.version_button, app.palette, app.minimize_button}
    assert app.minimize_button.get_accessible().get_name() == '最小化到托盘'
    assert app.show_item.get_label() == '打开主窗口'
    ip = '192.168.1.30'
    paired = f'PAIR 12345678 1\nPAIRED {ip} 1 code'
    try:
        check_idle()
        screenshot('update-available')
        with patch.object(updates, 'check', return_value=None), patch.object(app, 'update_notice') as notice:
            app.version_button.clicked()
            notice.assert_called_once()
            assert not app.update_dot.get_visible()
        assert app.pages.get_visible_child_name() == 'host'
        picker = app.theme_picker
        app.palette.clicked()
        picker.buttons['light'].clicked()
        picker.buttons['#ff8066'].clicked()
        assert app.appearance.path.read_text() == 'light #ff8066'
        assert app.brand.get_pixbuf().get_has_alpha()
        assert app.tray.get_pixbuf() and module['Gtk'].Window.get_default_icon_list()
        orange = app.tray.get_pixbuf().get_pixels()
        app.check_tray()
        if app.fallback:
            assert Path(app.fallback.get_icon()).is_file()
        screenshot('palette')
        picker.change(accent='#ffffff')
        assert app.appearance.foreground != '#ffffff'
        assert app.tray.get_pixbuf().get_pixels() != orange
        picker.buttons['#225de9'].clicked()
        picker.popdown()
        check_main_zoom()
        screenshot('idle')
        if os.getenv('MINI_UI_PREVIEW'):
            app.menu.popup(None, None, None, None, 0, 0)
            screenshot('tray', app.menu)
            app.menu.popdown()
        with patch.object(app, 'open_help') as opened:
            app.help_button.clicked()
            app.help_item.activate()
            assert [c.args for c in opened.call_args_list] == [(), ()]
            key = Mock(keyval=module['Gdk'].KEY_F1, state=0)
            assert app.help_key(None, key)
            opened.assert_called_with('host')
            assert app.host_tab.get_active() and app.child is None
        app.settings_tab.clicked()
        assert app.pages.get_visible_child_name() == 'settings'
        settings = app.preferences.get_children()
        assert [r.get_children()[-1].get_accessible().get_name() for r in settings] == [name for name,_ in contract['settings']]
        assert [r.get_children()[-1].get_label() for r in settings
                if isinstance(r.get_children()[-1], module['Gtk'].Button)
                and r.get_children()[-1] is not app.theme] == contract['actions']
        assert app.host_access_button.get_label() == app.access_button.get_label()
        screenshot('settings')
        saved = ['10.22.33.44']
        def direct_helper(action, value=None):
            if action == '--direct-remove':
                saved.remove(value)
                return {'addresses':saved.copy()}
            if action == '--direct-peers':
                assert value is None
                return {'addresses':saved.copy()}
            assert action == '--direct-status'
            return [dict(ip=a, source='192.168.1.102', device=dict(name='Studio-PC',ip=a,idle=True)
                         if a=='10.22.33.44' else None) for a in saved]
        with patch.object(module['access_settings'], 'helper', side_effect=direct_helper), patch.object(app.chat,'send') as send, \
                patch.object(app, 'interfaces', return_value={'10.1.1.1':'test0','192.168.1.102':'test1'}):
            app.edit_direct()
            dialog = app.direct_dialog
            def direct_button(name):
                return next(w for w in walk(dialog) if isinstance(w,module['Gtk'].Button) and w.get_label()==name)
            entry = next(w for w in walk(dialog) if isinstance(w,module['Gtk'].Entry))
            wait(lambda: any(w.get_name()=='online' for w in walk(dialog)))
            direct_button('复制邀请').clicked()
            invitation = module['Gtk'].Clipboard.get(module['Gdk'].SELECTION_CLIPBOARD).wait_for_text()
            assert '192.168.1.102' in invitation
            entry.set_text(invitation.replace('192.168.1.102','10.2.3.4'))
            assert entry.get_text() == '10.2.3.4'
            entry.activate()
            assert send.call_args.args[0]=='direct_add' and send.call_args.kwargs['value']=='10.2.3.4'
            sid = send.call_args.args[1]['sid']
            app.chat.event(dict(t='direct_progress',sid=sid,ip='10.2.3.4',waiting=True))
            assert '等待对方确认' in app.direct_editor.progress.get_text()
            assert saved == ['10.22.33.44']
            saved.append('10.2.3.4')
            app.chat.event(dict(t='direct_result',sid=sid,error=''))
            wait(lambda: any(w.get_name()=='pending' for w in walk(dialog)))
            assert saved == ['10.22.33.44','10.2.3.4']
            screenshot('direct', dialog)
            remove=next(w for w in walk(dialog) if w.get_tooltip_text()=='移除 10.2.3.4')
            assert remove.get_always_show_image()
            remove.clicked()
            direct_button('确认移除').clicked()
            assert saved == ['10.22.33.44']
            dialog.destroy()
            assert app.direct_dialog is None
        import data_panel
        checks = []
        def simulated(op, **fields):
            if op=='history_policy':
                return dict(chat=True, transfer=False, connection=False, days=0)
            if op=='history_list':
                return [dict(kind='chat', stamp=123456789, media=False,
                             data=dict(text='示例消息', out=False, ip='192.168.1.1',session='abcd'))]
        def inspect_history():
            windows=[w for w in module['Gtk'].Window.list_toplevels() if w.get_title()=='数据与存储']
            if not windows:
                return True
            panel=windows[0]
            book=panel.get_content_area().get_children()[0]
            if not book.get_sensitive():
                return True
            controls=book.get_nth_page(1).get_children()
            checks.append([c.get_active() for c in controls[0].get_children()])
            screenshot('history',panel)
            panel.response(module['Gtk'].ResponseType.CLOSE)
            return False
        with patch.object(data_panel.user_store,'optional',side_effect=simulated):
            module['GLib'].timeout_add(80, inspect_history)
            data_panel.open_panel(app,True)
        assert checks==[[True,False,False]]
        app.name_button.clicked()
        assert app.name_dialog and app.device_name == '机灵的耳廓狐'
        app.name_dialog.response(module['Gtk'].ResponseType.CANCEL)
        assert app.name_dialog is None
        app.edit_name.clicked()
        with patch.object(module['access_settings'], 'helper', side_effect=['机灵的海鹦', '慢悠悠的树懒', '好奇的水獭']) as generate:
            row = app.name_dialog.get_content_area().get_children()[1]
            entry, suggest = row.get_children()
            assert entry.get_text() == '机灵的耳廓狐'
            suggest.clicked()
            assert entry.get_text() == '机灵的海鹦'
            suggest.clicked()
            assert entry.get_text() == '慢悠悠的树懒'
            suggest.clicked()
            assert {'机灵的海鹦', '慢悠悠的树懒'}.issubset(generate.call_args.args[1])
            assert entry.get_text() == '好奇的水獭' and '机灵的耳廓狐' in generate.call_args.args[1]
            assert app.machine.get_text() == '机灵的耳廓狐'
            screenshot('device-name',app.name_dialog)
        with patch.object(module['access_settings'], 'helper', return_value={'name':'好奇的水獭'}) as save:
            app.name_dialog.response(module['Gtk'].ResponseType.OK)
            save.assert_called_once_with('--save-device-name','好奇的水獭')
        assert app.machine.get_text() == app.name_detail.get_text() == '好奇的水獭'
        app.edit_name.clicked()
        app.name_dialog.response(module['Gtk'].ResponseType.APPLY)
        with patch.object(module['access_settings'], 'helper', return_value={'error':'无法保存'}) as save:
            app.name_dialog.response(module['Gtk'].ResponseType.OK)
            save.assert_called_once_with('--save-device-name','')
            assert app.name_dialog and app.device_name == '好奇的水獭'
        with patch.object(module['access_settings'], 'helper', return_value={'name':'Studio-PC'}):
            app.name_dialog.response(module['Gtk'].ResponseType.OK)
        assert app.device_name == app.hostname == 'Studio-PC'
        with patch.object(app, 'open_help') as opened:
            assert app.help_key(None, key)
            opened.assert_called_with('settings')
            for row in app.preferences.get_children():
                row.get_children()[1].get_children()[0].get_children()[1].clicked()
            assert [c.args[0] for c in opened.call_args_list[1:]] == [topic for _,topic in contract['settings']]
            assert not app.clipboard_enabled.get_active() and app.cli_enabled.get_active()
        app.autostart.set_active(False)
        assert not app.auto_menu.get_active() and not module['autostart'].enabled()
        app.auto_menu.set_active(True)
        assert app.autostart.get_active() and module['autostart'].enabled()
        with patch.object(module['diagnostics'], 'collect', return_value=contract['diagnosis']) as collect:
            app.diagnose.clicked()
            dialog = app.diagnostics_dialog
            copy = dialog.get_widget_for_response(module['Gtk'].ResponseType.APPLY)
            wait(copy.get_sensitive)
            assert sorted(collect.call_args.args[0]) == contract['healthKeys']
            screenshot('diagnostics',dialog)
            copy.clicked()
            assert module['Gtk'].Clipboard.get(module['Gdk'].SELECTION_CLIPBOARD).wait_for_text() == contract['diagnosis']['summary']
            refresh = dialog.get_content_area().get_children()[0].get_children()[-1]
            collect.return_value = None
            refresh.clicked()
            wait(refresh.get_sensitive)
            assert not copy.get_sensitive()
            collect.return_value = contract['diagnosis']
            refresh.clicked()
            wait(copy.get_sensitive)
            dialog.response(module['Gtk'].ResponseType.CLOSE)
            assert app.diagnostics_dialog is None
        with patch.object(app.chat, 'refresh'), patch.object(app, 'discover') as discover:
            for i, name in enumerate(contract['tabs']):
                shortcut = Mock(keyval=module['Gdk'].KEY_1+i, state=module['Gdk'].ModifierType.CONTROL_MASK)
                assert app.help_key(None, shortcut)
                tab = next(t for t in (app.chat_tab,app.remote_tab,app.host_tab,app.settings_tab) if t.get_active())
                assert tab.get_accessible().get_name()==name
                assert app.window_state.page == app.pages.get_visible_child_name()
                if i==1:
                    discover.reset_mock()
                    assert app.help_key(None, Mock(keyval=module['Gdk'].KEY_F5, state=0))
                    discover.assert_called_once()
        app.window_state.flush()
        saved = json.loads(main_path.read_text())
        assert saved['page'] == 'settings' and saved['width'] == app.window.get_size()[0]
        assert set(saved) == {'page','x','y','width','height','maximized','frame'}
        with patch.object(app.settings, 'enabled', return_value=True):
            for delay in contract['retrySeconds']:
                app.listener_failed()
                assert app.retry_seconds() == delay and app.recovery.get_visible()
            with patch.object(app,'maintain') as maintain:
                app.host_retry.clicked()
                assert not app.retry_seconds()
                maintain.assert_called_once()
            app.listener_recovered()
            assert not app.recovery.get_visible()
        app.host_tab.clicked()
        app.copy_ip.clicked()
        clipboard = module['Gtk'].Clipboard.get(module['Gdk'].SELECTION_CLIPBOARD)
        assert clipboard.wait_for_text() == '192.168.1.2'
        app.interfaces = lambda: {}
        app.update_ips()
        assert not app.copy_ip.get_sensitive() and not app.addr.get_active_id()
        app.action.clicked()
        assert not app.child and '未找到' in app.hint.get_text()
        app.interfaces = lambda: {'192.168.1.2': 'test0', '10.0.0.3': 'test1'}
        app.update_ips()
        assert app.address_view.get_visible_child() is app.addr
        app.interfaces = lambda: {'192.168.1.2': 'test0'}
        app.update_ips()
        devices = [
            {'name': 'Test-PC', 'ip': ip, 'index': '63', 'os': 'windows'},
            {'name': 'RK3588-01', 'ip': '192.168.1.36', 'password': True, 'os': 'linux'},
            {'name': 'RK3588-02', 'ip': '192.168.1.38', 'trusted': True},
            {'name': 'Idle-PC', 'ip': '192.168.1.40', 'idle': True, 'os': 'windows'}]
        with patch.object(app.chat,'refresh'), patch.object(app.chat,'send') as send:
            app.chat_tab.clicked()
            chat=app.chat
            chat.refresh.reset_mock()
            assert app.refresh_visible()
            chat.refresh.assert_called_once()
            with patch.object(chat,'event') as on_event:
                mock_pipe=Mock()
                mock_pipe.read.side_effect=[b'{"t":"preview","data":"'+b'x'*65000,b'xxx"}\n{"t":"text"}\n']
                assert chat.read(mock_pipe,None,chat_worker)
                on_event.assert_not_called()
                assert chat.read(mock_pipe,None,chat_worker)
                assert [c.args[0]['t'] for c in on_event.call_args_list]==['preview','text']
                assert len(on_event.call_args_list[0].args[0]['data'])==65003
            with patch.object(module['GLib'], 'timeout_add_seconds') as timer:
                chat.event(dict(t='listen_failed'))
                assert '47322' in chat.hint.get_text()
                delay, retry, child = timer.call_args.args
                assert delay == 15 and child is chat_worker
                retry(None)
                send.assert_not_called()
                retry(child)
                send.assert_called_once_with('listen', on=True)
                assert '47322' in chat.hint.get_text()
                chat.event(dict(t='listen_restored'))
                assert not chat.hint.get_text()
                send.reset_mock()
            chat.found([dict(devices[0],name='好奇的水獭')])
            assert '好奇的水獭' in chat.title.get_text()
            chat.found(devices)
            assert devices[0]['name'] in chat.title.get_text()
            chat.editor.get_buffer().set_text('保留草稿')
            chat.found(devices[1:])
            assert '正在确认' in chat.title.get_text()
            chat.found(devices[1:])
            assert '离线' in chat.title.get_text() and not chat.editor.get_sensitive()
            chat.found([dict(devices[0], chat_reachable=False), *devices[1:]])
            assert '会话未响应' in chat.title.get_text() and chat.text() == '保留草稿'
            chat.found(devices)
            assert chat.editor.get_sensitive() and chat.text() == '保留草稿'
            chat.editor.get_buffer().set_text('')
            rows = chat.list.get_children()
            assert rows[0].get_style_context().has_class('active')
            assert devices[1]['ip'] in rows[1].get_accessible().get_name()
            rows[1].clicked()
            assert devices[1]['name'] in chat.title.get_text()
            rows = chat.list.get_children()
            assert [r for r in rows if r.get_style_context().has_class('active')] == [rows[1]]
            rows[0].clicked()
            assert chat.editor.get_sensitive()
            chat.editor.get_buffer().set_text('第一条消息')
            chat.submit()
            send.assert_called_with('connect',chat.current,ip=ip,identity=False,expected='')
            assert not chat.editor.get_sensitive()
            chat.event(dict(t='closed',sid='bad',ip=ip,out=True))
            assert chat.text()=='第一条消息' and chat.editor.get_sensitive()
            chat.submit()
            chat.event(dict(t='ready',sid='r1',ip=ip,local='192.168.1.2',out=True,peer='mr1-'+'a'*64,binding='b'*64,verified=False))
            send.assert_called_with('text',chat.rooms['r1'],text='第一条消息')
            assert chat.editor.get_sensitive()
            chat.event(dict(t='verify_request',sid='r1',token='check'))
            assert chat.verify_button.get_label()=='输入验证码'
            chat.verify_button.clicked()
            box=chat.rooms['r1']['identity_box']
            field=next(w for w in walk(box) if isinstance(w,module['Gtk'].Entry))
            field.set_text('07364028')
            box.response(module['Gtk'].ResponseType.OK)
            send.assert_called_with('verify_input',chat.rooms['r1'],token='check',code='07364028')
            chat.event(dict(t='verified',sid='r1',peer='mr1-'+'a'*64))
            assert chat.verify_button.get_label()=='已验证'
            chat.editor.get_buffer().set_text('第一台的草稿')
            chat.event(dict(t='ready',sid='r2',ip='192.168.1.36',local='192.168.1.2',out=False))
            chat.event(dict(t='text',sid='r2',text='直接接收',out=False))
            assert chat.rooms['r2']['items'][0]['text']=='直接接收'
            unread = chat.list.get_children()[0]
            assert '未读' in unread.get_accessible().get_name()
            unread.clicked()
            assert chat.current is chat.rooms['r2'] and not chat.current['unread']
            assert not chat.text()
            import base64
            night=(Path(__file__).parent/'fixtures/chat-night.png').read_bytes()
            chat.event(dict(t='file',sid='r2',id='4',out=False,image=True,name='月下湖畔.png',size=len(night)))
            chat.event(dict(t='done',sid='r2',id='4',picture=base64.b64encode(night)))
            assert chat.rooms['r2']['items'][-1]['picture'].get_width()==298
            check_transfers(chat,send,clipboard)
            chat.select(chat.rooms['r1'])
            assert chat.text()=='第一台的草稿'
            send.return_value=False
            chat.submit()
            assert chat.text()=='第一台的草稿'
            send.return_value=True
            chat.submit()
            send.assert_called_with('text',chat.rooms['r1'],text='第一台的草稿')
            chat.event(dict(t='text',sid='r1',out=False,text='请发一下最新的测试计划。'))
            chat.event(dict(t='text',sid='r1',out=True,text='好的，发给你了。'))
            chat.event(dict(t='file',sid='r1',out=True,name='测试计划.pdf',size=124629,id='3'))
            chat.event(dict(t='started',sid='r1',id='3'))
            chat.event(dict(t='done',sid='r1',id='3'))
            chat.event(dict(t='screen',sid='r1',id='screen',screen=1,out=False))
            screenshot('devices')
            chat.filter.set_active(True)
            assert len(chat.messages.get_children())==1
            chat.event(dict(t='closed',sid='r1'))
            assert not chat.editor.get_sensitive()
            chat.event(dict(t='closed',sid='r2'))
        app.choose_peer(None,dict(devices[1],enroll_v2=True))
        assert app.enroll.get_visible()
        with patch.object(app, 'known', {'saved'}):
            for advertised in (False, True):
                app.choose_peer(None, dict(devices[1], id='saved', enroll_v2=True, trusted=advertised))
                assert app.enroll.get_visible() and not app.enroll.get_active()
                app.enroll.set_active(True)
                app.set_auth(False)
                assert not app.enroll.get_visible() and not app.enroll.get_active()
                app.set_auth(True)
        app.enroll.set_active(True)
        app.target_ip.set_text('')
        app.set_auth(False)
        assert not app.enroll.get_active() and not app.enroll.get_visible()
        first = dict(devices[1], id='first', trusted=True, trust_status=True, enroll_v2=True)
        second = dict(devices[2], id='second', trust_status=True)
        app.finish_discovery([first,second], '', {'first','second'})
        row = app.peers.get_children()[0].get_children()
        with patch.object(app, 'start_viewer') as launch_viewer:
            row[-2].get_children()[0].clicked()
            launch_viewer.assert_called_once_with(dict(mode='trusted',ip=first['ip'],id='first',code=''))
        # CLI and GTK share the same reservation, including startup and teardown.
        def fake_viewer(owner, q):
            return Mock(ip=q['ip'], watch=q['mode']=='watch', binding=q.get('id'),
                        expected=q.get('expected'), closed=False, connected=False, checks_binding=False)
        def cli_connect(address):
            return module['cli_server'].dispatch(app, dict(cmd='client.connect', mode='code',
                                                           ip=address, code='36001234'))
        with patch.object(module['remote_view'], 'Viewer', side_effect=fake_viewer) as launch, \
                patch.object(app, 'discover'):
            row[-2].get_children()[0].clicked()
            original = app.viewer
            first_sid = app.selected_client
            assert cli_connect(first['ip'])['error']=='busy'
            assert cli_connect(second['ip'])['accepted']
            other = app.viewer
            assert original is not other and len(app.viewers)==2
            original.connected = True
            row[-2].get_children()[0].clicked()
            assert app.viewer is original and app.viewer_picker.get_active_id()==first_sid
            original.window.present.assert_called_once()
            assert app.start_viewer(dict(ip='192.168.1.201', mode='trusted', id='first'))==first_sid
            assert cli_connect(first['ip'])['error']=='busy'
            original.closed = True
            assert cli_connect(first['ip'])['error']=='busy'
            assert launch.call_count==2 and not app.pending_view
            app.viewer_done(original, '远程会话已结束')
            assert cli_connect(first['ip'])['accepted']
            assert app.selected_client != first_sid
            app.viewer_done(app.viewer, '远程会话已结束')
            app.viewer_done(other, '远程会话已结束')
        app.finish_discovery([dict(first,trust_paused=True), second], '', {'first','second'})
        row = app.peers.get_children()[0].get_children()
        assert '已暂停' in row[-3].get_text() and row[-2].get_children()[0].get_label()=='重试'
        app.finish_discovery([first,second], '', {'second'})
        rows = app.peers.get_children()
        assert '长期密码' in rows[0].get_children()[-3].get_text()
        assert '已绑定' in rows[1].get_children()[-3].get_text()
        assert app.enroll.get_visible() and not app.enroll.get_active()
        app.target_ip.set_text('')
        app.set_auth(False)
        with patch.object(module['access_settings'], 'helper', return_value=devices):
            app.remote_tab.clicked()
            wait(lambda: app.refresh.get_sensitive())
        with patch.object(module['access_settings'], 'helper', side_effect=OSError('offline')):
            assert app.refresh_visible()
            wait(lambda: app.refresh.get_sensitive())
            assert '查找失败' in app.remote_hint.get_text()
            assert '正在确认' in app.peers.get_children()[0].get_children()[-3].get_text()
            assert app.refresh_visible()
            wait(lambda: app.refresh.get_sensitive())
            assert '查找失败' in app.peers.get_children()[0].get_text()
        with patch.object(module['access_settings'], 'helper', return_value=devices):
            app.help_key(None, Mock(keyval=module['Gdk'].KEY_F5, state=0))
            wait(lambda: app.refresh.get_sensitive())
        assert app.count.get_text() == '4'
        app.finish_discovery([dict(devices[0], control_reachable=False), *devices[1:]], '')
        assert '远控未响应' in app.peers.get_children()[0].get_children()[-3].get_text()
        app.finish_discovery(devices, '')
        idle = app.peers.get_children()[-1].get_children()
        status, actions, copy_ip = idle[-3:]
        assert '在线 · 未开启被控' in status.get_text()
        request = actions.get_children()[0]
        assert request.get_label() == '请求控制'
        with patch.object(app, 'start_viewer') as start_viewer:
            request.clicked()
            start_viewer.assert_called_once_with(dict(ip=devices[-1]['ip'], mode='request', code=''))
        app.target_ip.set_text('')
        app.set_auth(False)
        copy_ip.clicked()
        assert clipboard.wait_for_text() == devices[-1]['ip']
        assert not app.manual.get_visible()
        screenshot('remote')
        now_idle = [dict(devices[0], idle=True, index='')]
        app.choose_peer(None, devices[0])
        app.secret.set_text('001234')
        app.finish_discovery(now_idle, '')
        assert not app.pair_index and not app.code_prefix.get_visible()
        assert not app.target_ip.get_text() and not app.secret.get_text()
        app.choose_peer(None, devices[1])
        app.target_ip.set_text(ip)
        app.finish_discovery(now_idle, '')
        assert app.target_ip.get_text() == ip and app.password_mode
        app.target_ip.set_text('')
        app.set_auth(False)
        app.finish_discovery(devices, '')
        app.secret.set_text('12345678')
        assert app.manual.get_visible()
        app.manual.clicked()
        assert app.target_ip.get_visible()
        assert app.clear_entry(None, module['Gdk'].Event.new(module['Gdk'].EventType.KEY_PRESS)) is False
        event = module['Gdk'].Event.new(module['Gdk'].EventType.KEY_PRESS)
        event.keyval = module['Gdk'].KEY_Escape
        assert app.clear_entry(None, event)
        assert not app.manual.get_visible() and not app.secret.get_text()
        picker.buttons['dark'].clicked()
        assert app.appearance.path.read_text() == 'dark'
        screenshot('dark')
        app.settings_tab.clicked()
        screenshot('settings-dark')
        app.theme.clicked()
        picker.buttons['system'].clicked()
        picker.popdown()
        with patch.object(module['access_settings'], 'helper', return_value=devices):
            app.remote_tab.clicked()
            wait(lambda: app.refresh.get_sensitive())
        assert app.appearance.path.read_text() == 'system'
        app.secret.set_text('192.168.1.999')
        app.start_remote.clicked()
        assert 'IPv4' in app.remote_hint.get_text() and not app.viewer
        app.secret.set_text(ip)
        assert app.start_remote.get_label() == '下一步'
        assert not hasattr(app, 'login_windows')
        app.start_remote.clicked()
        assert app.target_ip.get_text() == ip and app.target_ip.get_visible()
        assert not app.secret.get_text() and not app.viewer
        assert app.start_remote.get_label() == '请求控制'
        with patch.object(app, 'start_viewer') as start_viewer:
            app.start_remote.clicked()
            start_viewer.assert_called_once_with(dict(ip=ip, mode='request', code=''))
        app.manual.clicked()
        assert not app.target_ip.get_visible() and not app.target_ip.get_text()
        app.choose_peer(None, devices[0])
        assert app.code_prefix.get_visible() and app.code_prefix.get_text() == '63-'
        assert '后 6 位' in app.secret.get_placeholder_text()
        screenshot('pair')
        with patch.object(module['remote_view'], 'Viewer', side_effect=RuntimeError) as viewer:
            app.secret.set_text('99001234')
            app.start_remote.clicked()
            assert '不符' in app.remote_hint.get_text()
            assert app.troubleshoot.get_visible()
            with patch.object(app, 'open_help') as opened:
                app.troubleshoot.clicked()
                opened.assert_called_with('faq')
            viewer.assert_not_called()
            for code in ('001234', '63001234', '63-001234'):
                app.secret.set_text(code)
                assert app.code_prefix.get_visible() == (len(code) == 6)
                app.start_remote.clicked()
                viewer.assert_called_once_with(app, dict(ip=ip, mode='code', code='63001234'))
                viewer.reset_mock()
            app.target_ip.set_text('192.168.1.31')
            assert not app.code_prefix.get_visible()
            app.secret.set_text('001234')
            app.start_remote.clicked()
            assert '8 位' in app.remote_hint.get_text()
            viewer.assert_not_called()
        actions, copy_ip = app.peers.get_children()[1].get_children()[-2:]
        copy_ip.clicked()
        assert clipboard.wait_for_text() == devices[1]['ip']
        actions.get_children()[0].clicked()
        assert app.password_mode and not app.secret.get_visibility()
        assert app.target_ip.get_text() == devices[1]['ip']
        app.secret.set_text('not-saved')
        app.minimize_button.clicked()
        assert not app.window.is_visible() and not app.secret.get_text()
        app.window.show_all()
        app.secret.set_text('not-saved')
        app.settings_tab.clicked()
        assert not app.secret.get_text()
        app.configure()
        assert app.pages.get_visible_child_name() == 'access'
        screenshot('access')
        check_login_settings()
        with patch.object(app, 'open_help') as opened:
            assert app.help_key(None, key)
            opened.assert_called_with('trust')
            assert app.editing
        app.host_tab.clicked()
        assert not app.editing and app.access_page is None
        assert not app.settings.path.exists()
        incoming = dict(t='control_request', sid='only-ip', ip=ip, local='192.168.1.2',
                        peer='mr1-'+'a'*64, verified=False)
        with patch.object(app.chat, 'send') as send, patch.object(app, 'launch') as launch:
            add = dict(incoming,t='direct_request',sid='add',ip='10.2.3.4',name='Office-PC')
            app.chat.event(add)
            screenshot('direct-request', app.chat.direct_prompt[1])
            app.chat.direct_prompt[1].response(module['Gtk'].ResponseType.CANCEL)
            send.assert_called_with('direct_reply',add,allow=False)
            app.chat.event(add)
            app.chat.event(dict(t='direct_end',sid='add',accepted=False))
            assert not app.chat.direct_prompt
            app.chat.event(add)
            with patch.object(app,'unlocked',return_value=False):
                app.chat.direct_prompt[1].response(module['Gtk'].ResponseType.OK)
            send.assert_called_with('direct_reply',add,allow=False)
            app.chat.event(add)
            app.chat.direct_prompt[1].response(module['Gtk'].ResponseType.OK)
            send.assert_called_with('direct_reply',add,allow=True)
            launch.assert_not_called()
            app.chat.event(incoming.copy())
            app.chat.control_dialog.response(module['Gtk'].ResponseType.CANCEL)
            assert send.call_args.args[0] == 'close' and not app.chat.incoming
            app.chat.event(incoming.copy())
            app.chat.event(dict(t='closed', sid='only-ip', out=False))
            assert not app.chat.control_dialog
            launch.assert_not_called()
            app.chat.event(incoming.copy())
            app.chat.control_dialog.response(module['Gtk'].ResponseType.OK)
            assert launch.call_args.args == ('192.168.1.2', False)
            assert launch.call_args.kwargs['request']['peer'] == incoming['peer']
        app.choose_peer(None, devices[0])
        assert not app.password_mode and app.secret.get_visibility()
        worker = start('PAIR 12345678 1')
        wait(lambda: app.until is not None)
        deadline = app.until
        app.settings_tab.clicked()
        assert app.pages.get_visible_child_name() == 'settings' and app.settings_tab.get_active()
        assert not app.host_tab.get_active() and not app.remote_tab.get_active()
        app.host_tab.clicked()
        assert app.child is worker and app.until == deadline and not app.stopping
        with patch.object(module['access_settings'], 'helper', return_value=[
                {'name': 'Test-PC', 'ip': ip, 'index': '63'}]):
            app.remote_tab.clicked()
            wait(lambda: app.refresh.get_sensitive())
        assert app.pages.get_visible_child_name() == 'controller'
        assert 'Test-PC' in app.peers.get_children()[0].get_children()[1].get_accessible().get_name()
        assert app.session_action.get_visible() and app.child is worker and app.until == deadline
        app.host_tab.clicked()
        assert app.pages.get_visible_child_name() == 'host'
        assert app.info_label.get_text() == '一次性配对码'
        assert app.code.get_text() == '12-345678' and app.detail.get_text().startswith('剩余 ')
        assert app.detail.get_text().count(':') == 1
        assert '等待配对' in app.status.get_text()
        assert not app.action.get_visible() and app.session_action.get_label() == '停止配对'
        assert app.address_view.get_visible_child() is app.local_ip
        assert app.local_ip.get_text() == '192.168.1.2'
        assert app.digits.get_visible() and app.copy_code.get_visible() and app.progress.get_visible()
        app.until -= 30
        app.tick()
        assert .74 < app.progress.get_fraction() < .76
        screenshot('share')
        app.copy_code.clicked()
        assert clipboard.wait_for_text() == '12345678'
        wait(lambda: not app.pages.get_transition_running())
        pairing_size = app.window.get_size()
        assert not app.bar.is_visible()
        assert app.cancel_pairing.get_visible() and not app.end_item.get_visible()
        deadline = app.until
        app.minimize_button.clicked()
        assert not app.window.is_visible() and worker.poll() is None
        press = Mock(button=1, type=module['Gdk'].EventType.BUTTON_PRESS)
        for _ in range(2):
            app.tray_press(app.tray, press)
        assert app.window.is_visible() and app.child is worker
        assert app.current_code() == '12345678' and app.until == deadline
        with patch.object(app, 'confirm_action', return_value=False) as confirm:
            app.configure()
            app.request_exit()
            assert confirm.call_count == 2 and not app.exiting and not app.stopping
            assert app.child is worker and app.until == deadline
        app.window.close()
        check_idle()
        assert not app.window.is_visible()
        assert app.presence is presence and presence.poll() is None

        for control in ('row', 'main-row', app.end_item, app.session_action):
            worker = start(paired + '\nCONNECTED 1')
            wait(lambda: app.connected_at is not None)
            tray = app.tray.get_pixbuf()
            assert tray.get_pixels() == app.appearance.icon(tray.get_width(), live=True).get_pixels()
            assert app.until is None and app.bar.is_visible() and not app.window.is_visible()
            assert '1' in app.bar.rows and ip in app.client_address.get_label()
            assert app.client_address.get_visible() and app.client_status.get_visible()
            assert app.end_item.get_visible() and app.end_item.get_sensitive()
            assert not app.cancel_pairing.get_visible()
            assert '远程控制中' in app.client_status.get_label()
            assert app.bar.get_sensitive() and not app.bar.footer.get_visible()
            app.show_item.activate()
            assert app.window.is_visible() and app.code.get_text() == '1 台设备'
            assert app.info_label.get_text() == '共享桌面'
            assert app.details.get_visible_child_name() == 'clients'
            assert ip in app.member_rows['1'][0].get_children()[0].get_text()
            assert app.local_ip.get_text() == '192.168.1.2'
            assert '远程控制中' in app.status.get_text()
            assert app.member_rows['1'][1].get_text() == app.bar.rows['1'][1].get_text()
            assert not app.action.get_visible() and app.session_action.get_visible()
            size = app.window.get_size()
            assert (size.width, size.height) == (pairing_size.width, pairing_size.height)
            assert app.session_action.get_label() == app.end_item.get_label() == '断开连接'
            if control == 'main-row':
                control = app.member_rows['1'][2]
            if control == 'row':
                control = app.bar.rows['1'][2]
                with patch.object(app, 'confirm_action', return_value=False) as confirm:
                    app.request_exit()
                    app.configure()
                    assert confirm.call_count == 2 and not app.stopping and not app.exiting
                app.close()
                assert app.bar.is_visible() and worker.poll() is None
                wait(lambda: app.bar.rows['1'][1].get_text() > '00:00:00')
                assert app.bar.rows['1'][1].get_text() in app.client_status.get_label()
                assert app.bar.rows['1'][1].get_text() == app.member_rows['1'][1].get_text()
                check_tab_strip()
            if control is app.end_item:
                control.activate()
            else:
                control.clicked()
            row = control in (app.bar.rows['1'][2], app.member_rows['1'][2])
            assert not (control if row else app.bar).get_sensitive()
            check_idle()
            assert worker.returncode == 0

        worker = start(paired + '\nCONNECTED 1\nPAIRED 192.168.1.31 2 code\nCONNECTED 2')
        wait(lambda: len(app.members) == 2 and app.members['2'][2])
        assert app.add_peer.get_visible()
        assert app.session_action.get_label() == '断开全部' and ip in app.client_address.get_label()
        assert '192.168.1.31' in app.client_address.get_label()
        assert app.bar.footer.get_visible() and len(app.bar.rows) == 2
        wait(lambda: not app.bar.expanded and app.bar.get_size().width <= 40)
        assert app.bar.count.get_text() == '2'
        check_tab_strip()
        app.show_item.activate()
        screenshot('peers')
        from io import BytesIO
        for sid in range(3, 17):
            app.read(BytesIO(f'PAIRED {ip} {sid} code\n'.encode()), None, worker)
            app.read(BytesIO(f'CONNECTED {sid}\n'.encode()), None, worker)
        assert len(app.member_rows) == 16 and not app.add_peer.get_visible()
        app.member_rows['16'][2].clicked()
        assert not app.bar.rows['16'][2].get_sensitive() and app.bar.rows['1'][2].get_sensitive()
        for sid in range(16, 2, -1):
            app.read(BytesIO(f'LEFT {sid}\n'.encode()), None, worker)
        assert len(app.member_rows) == 2 and app.add_peer.get_visible()
        app.member_rows['1'][2].clicked()
        assert not app.bar.rows['1'][2].get_sensitive() and app.bar.rows['2'][2].get_sensitive()
        assert worker.poll() is None and not app.stopping
        app.read(BytesIO(b'LEFT 1\n'), None, worker)
        assert app.peer_ip == '192.168.1.31' and app.add_peer.get_visible()
        assert list(app.member_rows) == ['2'] and app.member_rows['2'][2].get_sensitive()
        app.add_peer.clicked()
        app.read(BytesIO(b'PAIR 01234567 1\n'), None, worker)
        assert app.until and app.code.get_text() == '01-234567'
        app.until = time.monotonic() - 1
        app.tick()
        assert app.current_code() is None and not app.copy_code.get_visible()
        assert not app.stopping and worker.poll() is None
        app.read(BytesIO(b'EXPIRED\n'), None, worker)
        assert app.peer_ip == '192.168.1.31' and app.add_peer.get_visible()
        # A verified update must wait for explicit consent and actual worker exit.
        updates = module['updates']
        release = updates.Release('99.0.0', 1024, '0' * 64)
        package = Path(config) / release.filename
        ask = module['access_settings'].ask
        responses = module['Gtk'].ResponseType
        answers = iter([responses.OK, responses.CANCEL, responses.OK, responses.OK])
        buttons = []

        def answer(parent, title, detail, button):
            dialog = ask(parent, title, detail, button)
            buttons.append(button)
            module['GLib'].idle_add(dialog.response, next(answers))
            return dialog

        with patch.object(updates, 'check', return_value=release), \
                patch.object(updates, 'download', return_value=package), \
                patch.object(module['access_settings'], 'ask', answer), \
                patch.object(app, 'open_installer') as install:
            app.check_update()
            assert buttons == ['下载更新', '断开并安装']
            assert not app.stopping and worker.poll() is None and app.peer_ip
            install.assert_not_called()
            app.check_update()
            assert app.stopping
            install.assert_not_called()
            wait(lambda: app.child is None)
            install.assert_called_once_with(release, package)
            install.reset_mock()
            # The remote viewer also reports completion asynchronously.
            viewer = Mock(ip='192.168.1.30')
            other = Mock(ip='192.168.1.31')
            app.viewers.update(c1=viewer, c2=other)
            answers = iter([responses.OK, responses.OK])
            app.check_update()
            viewer.close.assert_called_once_with()
            other.close.assert_called_once_with()
            install.assert_not_called()
            app.viewer_done(viewer, '远程会话已结束')
            install.assert_not_called()
            app.viewer_done(other, '远程会话已结束')
            install.assert_called_once_with(release, package)
        # A launched installer is not proof of success. While authorization is
        # pending do not quit the tray, then restore access on failure.
        with patch.object(updates, 'install', side_effect=updates.InstallError('授权已取消')), \
                patch.object(app, 'update_notice') as notice, patch.object(app, 'maintain') as resume, \
                patch.object(updates, 'restart') as restart:
            app.open_installer(release, package)
            assert app.installing and app.editing
            app.exit_app()
            assert not app.exiting
            wait(lambda: notice.called)
            assert '授权已取消' in notice.call_args.args[1]
            assert not app.exiting and not app.installing and not app.editing and resume.called
            restart.assert_not_called()
        with patch.object(updates, 'install') as done, patch.object(app, 'update_notice') as notice, \
                patch.object(updates, 'restart', side_effect=OSError()) as restart:
            app.open_installer(release, package)
            wait(lambda: notice.called)
            done.assert_called_once_with(release, package)
            restart.assert_called_once()
            assert not app.installing and not app.exiting and '自动重启失败' in notice.call_args.args[1]
        check_idle()

        worker = start(paired)
        wait(lambda: app.peer_ip == ip)
        answers = iter([responses.CANCEL, responses.OK])
        buttons = []
        with patch.object(module['access_settings'], 'ask', answer):
            app.request_exit()
            assert not app.exiting and worker.poll() is None
            app.configure()
            assert buttons == ['退出', '断开并继续']
            assert app.stopping and not app.access_page
        wait(lambda: app.access_page is not None)
        assert worker.poll() is not None and app.child is None
        app.finish_access()
        check_idle()

        worker = start(paired, ignore_stop=True)
        wait(lambda: app.peer_ip == ip)
        assert app.connected_at is None and app.bar.is_visible()
        assert app.client_status.get_label() == '正在连接'
        app.end_item.activate()
        assert app.client_status.get_label() == '正在断开'
        assert not app.end_item.get_sensitive()
        check_idle()
        assert worker.returncode == -signal.SIGKILL
        assert '失败' not in app.hint.get_text()
        app.pause_access()
        assert app.code.get_text() == '已暂停' and '已暂停' in app.status.get_text()
        app.action.clicked()
        check_idle()
        assert '暂停' not in app.hint.get_text()
        print('Session status, disconnect controls, re-pairing and forced stop passed')
    finally:
        if app.child:
            app.child.kill()
            app.child.wait()
        app.exit_app()
    assert presence.returncode == 0 and app.presence is None and not app.maintain_presence()
    assert chat_worker.poll() == 0 and app.chat.child is None
