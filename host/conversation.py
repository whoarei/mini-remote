"""Device conversations. Only local UI events can accept offers or choose file paths."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from gi.repository import Gtk, GLib, Gdk, Gio, Pango
from chat_transfers import Transfers, bitmap, tool
import access_settings
import appearance
import user_store

LISTEN_FAILED = '暂时无法接收会话，请检查端口 47322，稍后自动重试'
SERVICE_FAILED = '会话服务已停止，稍后自动重试'
SCAN_FAILED = '查找失败，请检查网络后刷新'


def button(label, callback, **kwargs):
    b = Gtk.Button(label=label, **kwargs)
    b.connect('clicked', lambda _: callback())
    return b


def label(text, **kwargs):
    return Gtk.Label(label=text, xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, **kwargs)


class Conversations:
    def __init__(self, app):
        self.app = app
        self.profiles = {d["id"]: d for d in user_store.optional("devices") or []}
        self.transfers = Transfers(self)
        self.child = self.current = None
        self.read_source = None
        self.receiver = 'stopped'
        self.scanning = False
        self.rooms = {}
        self.pending = {}
        self.incoming = None
        self.control_dialog = None
        self.direct_prompt = None
        self.offers = {}
        self.nearby = []
        self.history = access_settings.DeviceHistory()
        self.last_scan = None
        self.temp = tempfile.TemporaryDirectory(prefix='mini-chat-')
        self.page = Gtk.Box(name='chatpage', spacing=16, margin=14)
        app.pages.add_named(self.page, 'conversations')
        self.side = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, width_request=208)
        self.page.add(self.side)
        top = Gtk.Box(name='chat-tools', spacing=3)
        top.pack_start(label('设备会话', name='heading'), True, True, 0)
        self.reload = button('刷新', self.refresh)
        top.add(self.reload)
        add = button('＋', self.dial, tooltip_text='添加设备或粘贴直连邀请')
        add.get_accessible().set_name('添加设备')
        top.add(add)
        self.side.add(top)
        self.search = Gtk.SearchEntry(placeholder_text='搜索设备或 IP', width_chars=12)
        self.search.connect('changed', lambda _: self.list_devices())
        self.side.add(self.search)
        self.list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=3)
        self.scroll(self.side, self.list)
        inbox = tool('folder', '打开接收目录', self.transfers.inbox, self.transfers.folder)
        inbox.set_label('默认接收位置')
        self.side.add(inbox)
        import data_panel
        self.side.add(button('历史记录', lambda: data_panel.open_panel(app, True)))
        self.side.add(button('本机访问与配对码', lambda: app.host_tab.set_active(True), name='chatlocal'))
        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7)
        self.page.pack_start(body, True, True, 0)
        top = Gtk.Box(name='chat-tools', spacing=4)
        self.title = label('选择设备', name='heading')
        self.title.set_ellipsize(Pango.EllipsizeMode.END)
        top.pack_start(self.title, True, True, 0)
        self.filter = Gtk.ToggleButton(label='会话文件')
        self.filter.connect('toggled', lambda _: self.draw())
        self.verify_button = button('身份', self.inspect_peer)
        top.add(self.verify_button)
        top.add(self.filter)
        top.add(tool('folder', '打开接收目录', self.transfers.inbox, self.transfers.folder))
        top.add(button('结束会话', lambda: self.send('close') if self.current else None, name='endchat'))
        body.add(top)
        self.messages = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=9, margin=6)
        self.timeline = self.scroll(body, self.messages)
        self.timeline.set_name('conversation')
        self.staged = Gtk.Box(spacing=4)
        self.staged_label = label('', name='detail')
        self.staged_label.set_ellipsize(Pango.EllipsizeMode.END)
        self.staged.pack_start(self.staged_label, True, True, 0)
        self.staged.add(tool('x', '移除附件', self.clear_files))
        self.staged.set_no_show_all(True)
        body.add(self.staged)
        self.editor = Gtk.TextView(wrap_mode=Gtk.WrapMode.WORD_CHAR, top_margin=6, left_margin=6)
        self.editor.connect('key-press-event', self.key)
        self.editor.set_tooltip_text('Enter 发送，Shift + Enter 换行，可粘贴截图')
        edit = Gtk.ScrolledWindow(height_request=64)
        edit.set_name('message-box')
        edit.add(self.editor)
        body.add(edit)
        actions = Gtk.Box(spacing=2)
        self.tools = []
        for glyph, text, cb in [('clip', '添加文件', self.choose), ('photo', '添加图片', lambda: self.choose(True)), ('cast', '分享屏幕', self.offer)]:
            b = tool(glyph, text, cb)
            actions.add(b)
            self.tools.append(b)
        self.control = tool('pointer', '请求控制', self.request_control)
        actions.add(self.control)
        submit = tool('send', '发送', self.submit)
        self.tools.append(submit)
        actions.pack_end(submit, False, False, 0)
        body.add(actions)
        self.hint = label('聊天和传文件无需开启远控。', name='detail')
        self.hint.set_ellipsize(Pango.EllipsizeMode.END)
        body.add(self.hint)
        body.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
        body.drag_dest_add_uri_targets()
        body.connect('drag-data-received', self.drop)
        self.compact = app.window.get_size()[1] <= 740
        self.page.connect('size-allocate', self.resize)
        self.draw()

    def resize(self, *_):
        compact = self.app.window.get_size()[1] <= 740
        if compact != self.compact:
            self.compact = compact
            self.draw()

    @staticmethod
    def scroll(parent, content):
        sc = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, min_content_height=70)
        sc.add(content)
        parent.pack_start(sc, True, True, 0)
        return sc

    def refresh(self):
        if self.scanning or self.app.exiting or self.app.locked:
            return
        self.scanning = True
        self.reload.set_sensitive(False)
        def scan():
            try:
                rows = access_settings.helper('--nearby')
            except (OSError, ValueError, subprocess.SubprocessError):
                rows = None
            GLib.idle_add(self.found, rows)
        threading.Thread(target=scan, daemon=True).start()

    def found(self, rows):
        self.scanning = False
        self.reload.set_sensitive(True)
        if self.app.exiting:
            return
        if rows is None:
            self.hint.set_text(SCAN_FAILED)
            rows = []
        elif self.hint.get_text() == SCAN_FAILED:
            self.hint.set_text('')
        rows = self.history.update(rows)
        if self.last_scan == rows:
            return
        self.last_scan = rows
        nearby = []
        for entry in rows:
            d=dict(entry)
            d.setdefault("identity",False)
            old = next((item for item in self.nearby if not item.get('sid') and not item.get('manual') and
                        all(item.get(k) == d.get(k) for k in ('ip','name','id'))), None)
            if old and old is not d:
                for k in ('identity','index','password','trusted','trust_status','trust_paused','idle','enroll_v2',
                          'utf8_name','temporary_only','checking','offline','chat_reachable','control_reachable'):
                    old.pop(k, None)
                old.update(d)
            nearby.append(old or d)
        nearby.sort(key=lambda d: not self.profiles.get(d.get('id'), {}).get('favorite'))
        for item in self.nearby:
            if item.get('sid') or any(d is item for d in nearby):
                continue
            draft = self.text() if item is self.current else item.get('draft')
            manual = item.get('manual') and not any(d['ip'] == item['ip'] for d in nearby)
            if manual or item.get('busy') or draft or item.get('files'):
                if not item.get('manual') and not item.get('busy'):
                    item['offline'] = True
                nearby.append(item)
        self.nearby = nearby
        if not self.current and nearby:
            self.select(nearby[0])
            return
        # Only follow a changed name when the selection has no private state.
        current = self.current
        if current and not current.get('sid') and not any(d is current for d in nearby):
            renamed = next((d for d in nearby if d['ip'] == current['ip']
                            and (current.get('manual') or d.get('id') == current.get('id'))), None)
            if renamed:
                self.select(renamed)
                return
            current.update(offline=True, checking=False)
            nearby.append(current)
        self.list_devices()
        if current and not current.get('sid'):
            self.draw()

    @staticmethod
    def availability(room):
        if room.get('sid'):
            return ''
        if room.get('offline'):
            return '离线'
        if room.get('checking'):
            return '正在确认'
        return '会话未响应' if room.get('chat_reachable') is False else ''

    def list_devices(self):
        for child in self.list.get_children():
            child.destroy()
        q = self.search.get_text().lower()
        open_ips = {r['ip'] for r in self.rooms.values() if not r.get('closed')}
        for r in list(self.rooms.values())[::-1] + [d for d in self.nearby if d['ip'] not in open_ips]:
            name = r.get('name') or r['ip']
            d = self.profiles.get(r.get('peer') or r.get('expected') or r.get('id'), {})
            if q not in (name+' '+r['ip']+' '+d.get('alias','')+' '+d.get('group','')).lower():
                continue
            state = '已结束' if r.get('closed') else '已连接' if r.get('ready') else '连接中' if r.get('busy') else self.availability(r) or r['ip']
            name = ('★ ' if d.get('favorite') else '') + (d.get('alias') or name)
            self.list.add(self.device_row(r, name, state))
        if not self.list.get_children():
            self.list.add(label('没有匹配的设备' if q else '未发现设备。点 ＋ 输入 IP 或粘贴邀请。', name='detail'))
        self.list.show_all()
        self.app.chat_label.set_text('设备 •' if any(r.get('unread') for r in self.rooms.values()) else '设备')

    def device_row(self, room, name, state):
        row = Gtk.Button(name='chatrow')
        row.connect('clicked', lambda _: self.select(room))
        if room is self.current:
            row.get_style_context().add_class('active')
        unread = room.get('unread')
        row.get_accessible().set_name(('未读，' if unread else '') + name + '，' + state)
        title = ('● ' if unread else '') + name
        line = Gtk.Box(spacing=11)
        line.add(appearance.symbol('computer', 18))
        caption = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4, valign=Gtk.Align.CENTER)
        for text, role in [(title, 'chatname'), (state, 'detail')]:
            caption.add(Gtk.Label(label=text, name=role, xalign=0, ellipsize=Pango.EllipsizeMode.END))
        line.pack_start(caption, True, True, 0)
        row.add(line)
        return row

    def dial(self):
        self.app.edit_direct(origin='chat')

    def open_peer(self, device):
        expected = device.get('expected')
        room = next((r for r in [*self.rooms.values(), *self.nearby]
                     if r['ip'] == device['ip'] and not r.get('closed') and not r.get('offline')
                     and (not expected or expected in (r.get('peer'), r.get('expected')))), None)
        if room is None:
            room = dict(device)
            self.nearby.append(room)
        self.search.set_text('')
        self.select(room)
        self.editor.grab_focus()

    def select(self, r):
        if self.current:
            self.current['draft'] = self.text()
        self.current = r
        r.setdefault('files',[])
        r.setdefault('items',[])
        self.editor.get_buffer().set_text(r.get('draft', ''))
        self.filter.set_active(False)
        r['unread'] = False
        self.list_devices()
        self.draw()

    def text(self):
        buf = self.editor.get_buffer()
        return buf.get_text(*buf.get_bounds(), True)

    def when_connected(self,r,run):
        if not r or r.get('offline') or r.get('closed') or r.get('busy') or r.get('ip') in self.pending:
            return
        if r.get('ready'):
            run(r)
            return
        self.pending[r['ip']]=(r,run)
        r['busy']=True
        self.draw()
        if not self.send('connect',r,ip=r['ip'],identity=r.get('identity'),expected=r.get('expected','')):
            self.failed(r['ip'])

    def failed(self,ip):
        pending=self.pending.pop(ip,None)
        if pending:
            pending[0]['busy']=False
            self.hint.set_text('连接失败，请确认对方也已打开新版 mini-remote')
            self.list_devices()
            self.draw()

    def start(self):
        if self.child is not None:
            return
        if self.app.exiting or self.app.installing or self.app.locked:
            return
        # A missing logind session (e.g. a virtual desktop) doesn't grant any
        # desktop access. Explicit lock and inactive session signals still stop chat.
        if self.app.proxy and self.app.proxy.get_cached_property('Active') is not None and not self.app.unlocked():
            return
        try:
            self.child = subprocess.Popen([access_settings.HOST, '--conversation'],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
            self.event_buffer = bytearray()
            self.receiver = 'starting'
            self.read_source = GLib.io_add_watch(
                self.child.stdout, GLib.IO_IN | GLib.IO_HUP, self.read, self.child)
        except OSError:
            self.receiver = 'retrying'
            self.hint.set_text(SERVICE_FAILED)

    def send(self, op, room=None, **fields):
        room = room or self.current or {}
        self.start()
        if self.child is None:
            return
        try:
            self.child.stdin.write(json.dumps(dict(op=op, sid=room.get('sid'), **fields),ensure_ascii=False).encode()+b'\n')
            return True
        except OSError:
            self.hint.set_text('会话服务不可用，请检查安装。')

    def stop(self):
        self.dismiss_control(notify=False)
        self.dismiss_direct()
        editor = self.app.direct_editor
        if editor and editor.outgoing:
            editor.event(dict(t='direct_result',sid=editor.outgoing,error='会话服务已停止，请重试。'))
        self.receiver = 'stopped'
        # Closing a pipe before removing its watch leaves GLib polling an
        # invalid fd continuously for the duration of the screen lock.
        if self.read_source is not None:
            GLib.source_remove(self.read_source)
            self.read_source = None
        if self.child:
            try:
                self.child.stdin.close()
            except OSError:
                pass
            try:
                self.child.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()
            self.child.stdout.close()
            self.child = None
        for r,_ in self.pending.values():
            r['busy']=False
        self.pending.clear()
        for r in self.rooms.values():
            self.close_room(r)
        self.draw()
        self.list_devices()

    def close_room(self, r):
        if self.transfers.copying and self.transfers.copying[0] == r.get('sid'):
            self.transfers.copying = None
        box=r.pop('identity_box',None)
        if box:
            box.destroy()
        r.update(closed=True, ready=False, files=[])
        for m in r['items']:
            m['saving'] = False
            if m.get('id') and not m.get('done'):
                m.update(done=True, state='已中止')

    def read(self, stream, _, child):
        if child is not self.child:
            return False
        try:
            # A full-resolution clipboard PNG may span many pipe reads. Never
            # block GTK waiting for the rest of a line, or lose coalesced events.
            data = stream.read(65536)
            if not data:
                raise ValueError()
            lines = data.split(b'\n')
            for line in lines[:-1]:
                self.event_buffer.extend(line)
                event = json.loads(self.event_buffer)
                self.event_buffer.clear()
                if not isinstance(event, dict) or not isinstance(event.get('t'), str):
                    raise ValueError()
                self.event(event)
                if child is not self.child:
                    return False
            self.event_buffer.extend(lines[-1])
            # 24 MP of RGBA plus PNG and base64 overhead.
            if len(self.event_buffer) > 144*1024*1024:
                raise ValueError()
        except (OSError, ValueError, KeyError, TypeError):
            self.stop()
            if self.app.watch:
                self.app.stop()
            self.receiver = 'retrying'
            self.hint.set_text(SERVICE_FAILED)
            return False
        return True

    def can_receive_control(self):
        a = self.app
        return (a.unlocked() and not (a.exiting or a.installing or a.stopping or a.editing
                or a.viewer or a.prompt or a.peer_ip or a.after_stop or a.watch or a.cli_stopped
                or a.settings.error or a.settings.data.get('paused'))
                and (not a.child or a.standby or a.until))

    def dismiss_control(self, notify=True):
        request, self.incoming = self.incoming, None
        if self.control_dialog:
            self.control_dialog.destroy()
            self.control_dialog = None
        if request and notify and self.child:
            self.send('close', request)
        if request and self.app.cli:
            self.app.cli.publish()

    def incoming_control(self, request):
        if self.incoming or self.direct_prompt or not self.can_receive_control():
            self.send('close', request)
            return
        self.incoming = request
        request['until'] = time.monotonic() + 45
        identity = '身份已核验' if request['verified'] else '身份未核验'
        source = f"{request['ip']} · {identity} · {request['peer'][:16]}"
        dialog = access_settings.ask(self.app.window, '允许本次远程控制？',
            source + '\n对方未提供密码或配对码。允许后，对方可查看所有屏幕并操作键鼠。'
            '请先核对请求人，45 秒内未答复将自动拒绝。', '允许本次控制')
        self.control_dialog = dialog
        dialog.get_widget_for_response(Gtk.ResponseType.CANCEL).set_label('拒绝')

        def reply(_, response):
            if self.control_dialog is not dialog:
                return
            self.control_dialog = None
            dialog.destroy()
            if response == Gtk.ResponseType.OK:
                self.begin_control(request)
            else:
                self.dismiss_control()

        def expire():
            if self.incoming is request:
                self.dismiss_control()
            return False

        dialog.connect('response', reply)
        GLib.timeout_add_seconds(45, expire)
        dialog.show_all()
        dialog.present()
        if self.app.cli:
            self.app.cli.publish()

    def begin_control(self, request):
        a = self.app
        if self.incoming is not request:
            return
        if not self.can_receive_control() or time.monotonic() >= request['until']:
            self.dismiss_control()
            return
        if a.child:
            a.after_stop = lambda: self.begin_control(request)
            a.stop()
            return
        a.launch(request['local'], False, request=request)
        if not a.child:
            self.dismiss_control()

    def permit_control(self, worker, key):
        request = self.incoming
        if not request or request.get('worker') is not worker:
            return False
        if not self.app.unlocked() or time.monotonic() >= request['until']:
            self.dismiss_control()
            return False
        self.incoming = None
        return self.send('permit_control', request, key=key)

    def dismiss_direct(self):
        if self.direct_prompt:
            _, dialog = self.direct_prompt
            self.direct_prompt = None
            dialog.destroy()

    def incoming_direct(self, request):
        app = self.app
        if (self.incoming or self.direct_prompt or not self.can_receive_control()
                or (app.direct_editor and app.direct_editor.outgoing)):
            self.send('direct_reply', request, allow=False, busy=True)
            return
        until = time.monotonic() + 45
        identity = '身份已核验' if request['verified'] else '身份未核验'
        source = f"{request['name']} · {request['ip']}\n{identity} · {request['peer'][:16]}"
        dialog = access_settings.ask(app.direct_dialog or app.window, '允许添加为直连设备？',
            source + '\n\n同意后双方会保存对方的 IP，可以互相发现、聊天和传文件。远程控制仍需单独授权。'
            '\n请先核对请求人。45 秒内未确认将自动拒绝。', '同意添加')
        dialog.get_widget_for_response(Gtk.ResponseType.CANCEL).set_label('拒绝')
        self.direct_prompt = (request['sid'], dialog)

        def reply(_, response):
            if not self.direct_prompt or self.direct_prompt[1] is not dialog:
                return False
            self.dismiss_direct()
            allow = (response == Gtk.ResponseType.OK and time.monotonic() < until
                     and not self.incoming and self.can_receive_control())
            self.send('direct_reply', request, allow=allow)
            return False

        dialog.connect('response', reply)
        GLib.timeout_add_seconds(45, reply, dialog, Gtk.ResponseType.CANCEL)
        dialog.show_all()
        dialog.present()

    def event(self, e):
        kind = e['t']
        if kind == 'direct_request':
            self.incoming_direct(e)
            return
        if kind == 'direct_end':
            if self.direct_prompt and self.direct_prompt[0] == e['sid']:
                self.dismiss_direct()
            if e['accepted']:
                editor = self.app.direct_editor
                if editor and not editor.outgoing:
                    editor.priority = e['ip']
                    editor.update()
                else:
                    self.app.refresh_visible()
            return
        if kind in ('direct_progress','direct_result'):
            if self.app.direct_editor:
                self.app.direct_editor.event(e)
            return
        if kind == 'control_request':
            self.incoming_control(e)
            return
        if kind == 'closed' and self.incoming and e['sid'] == self.incoming['sid']:
            self.dismiss_control(notify=False)
            return
        if kind in ('listen_ready','listen_restored'):
            self.receiver = 'ready'
            if self.hint.get_text() in (LISTEN_FAILED, SERVICE_FAILED):
                self.hint.set_text('')
            return
        if kind == 'listen_failed':
            self.receiver = 'retrying'
            self.hint.set_text(LISTEN_FAILED)
            def retry(child):
                if self.child is child and child is not None and self.receiver == 'retrying':
                    self.send('listen', on=True)
                return False
            GLib.timeout_add_seconds(15, retry, self.child)
            return
        if kind == 'error':
            self.hint.set_text(e['message'])
            r = self.rooms.get(e.get('sid'))
            if r and e.get('id'):
                m = next((item for item in r['items'] if item.get('id')==e['id']),None)
                if m:
                    m.update(saving=False, save_error=e['message'])
                    if e.get('retry'):
                        m.update(retry=True,state='接收失败')
                    if r is self.current:
                        self.draw()
            return
        sid = e['sid']
        if kind=='ready':
            pending=self.pending.pop(e['ip'],None) if e['out'] else None
            if e['out'] and not pending:
                self.send('close',e)
                return
            d=next((d for d in self.nearby if d['ip']==e['ip'] and not d.get('offline')),{})
            editing=self.current is d and self.text()
            r=pending[0] if pending else (d if d and (not d.get('expected') or d['expected']==e.get('peer')) and not (editing or d.get('busy') or d.get('draft') or d.get('files')) else {'name':d.get('name')})
            if e.get('peer'):
                r['expected']=e['peer']
            if d is r:
                self.nearby[self.nearby.index(d)]={k:v for k,v in d.items() if k not in ('items','files','busy','draft')}
            r.update(e,ready=True,busy=False,unread=False)
            r.setdefault('items',[])
            r.setdefault('files',[])
            self.rooms[sid]=r
            if not self.current:
                self.select(r)
            if pending:
                self.hint.set_text('已连接，可以发送消息和附件')
                pending[1](r)
            if self.current is r:
                self.draw()
            self.list_devices()
            return
        r=self.rooms.get(sid)
        if not r:
            if kind=='closed' and e['out']:
                self.failed(e['ip'])
                if e.get('conflict'):
                    box=Gtk.MessageDialog(transient_for=self.app.window,modal=True,
                        message_type=Gtk.MessageType.WARNING,buttons=Gtk.ButtonsType.CLOSE,text='设备身份已变化，已保留待发送的内容')
                    box.format_secondary_text('请在对方设备上核对身份。\n原设备 ID\n'+e['conflict']['expected']+'\n当前设备 ID\n'+e['conflict']['actual'])
                    box.connect('response',lambda b,_: b.destroy())
                    box.show_all()
                if e.get('identity_error') and not e.get('upgrade'):
                    self.hint.set_text('设备身份无法确认，未发送内容。请核对对方设备 ID 和版本。')
            if kind=='closed' and e.get('upgrade'):
                self.hint.set_text('会话版本不兼容，请将两台设备的 mini-remote 都更新到最新版后重试。')
            return
        if kind.startswith('verify_') or kind=='verified':
            self.identity_event(r,e)
            return
        if kind in ('preview','copy_image'):
            if not r.get('closed') and (r is self.current or kind=='copy_image'):
                self.transfers.show_image(r,e)
            return
        if kind == 'closed':
            self.close_room(r)
            if not r['items']:
                self.rooms.pop(sid,None)
                if self.current is r:
                    self.current=None
                    self.draw()
            if self.app.watch and self.app.watch['room'] is r:
                self.app.stop()
        elif kind in ('file', 'text', 'screen'):
            e.update(state='等待接收' if e['out'] else '待接收', until=time.monotonic()+60)
            if e.get('image'):
                e.update(state='传输图片…',started=not e['out'])
            if kind == 'screen':
                for prev in r['items']:
                    if prev['t']=='screen' and prev['out']==e['out'] and not prev.get('done'):
                        prev.update(done=True,state='已替换')
                if e['out']:
                    e['display'] = self.offers.get(sid)
                    if not e['display'] or e['display']['id']!=e['screen']:
                        e.update(done=True,state='已取消')
                GLib.timeout_add_seconds(60,self.expire,r,e)
            r['items'].append(e)
            if len(r['items']) > 500:
                for old in r['items']:
                    if old['t']=='text' or old.get('done'):
                        r['items'].remove(old)
                        break
            r['unread'] = r is not self.current or not self.app.chat_tab.get_active()
        else:
            m = next((m for m in r['items'] if m.get('id')==e.get('id')),None)
            if not m:
                return
            if kind=='answer' and e['yes'] and m.get('display') and not m.get('done'):
                m.update(done=True,state='对方接受观看')
                self.screen(r,m)
            elif kind=='ticket' and m.get('accepted'):
                m.update(accepted=False,state='仅观看')
                self.screen(r,m,e['key'])
            elif kind=='progress':
                m.update(bytes=e['bytes'],speed=e.get('bytes_per_second'),eta=e.get('eta_seconds'))
                if r is self.current and m.get('bar'):
                    self.transfers.progress(m)
                return
            elif kind=='started':
                m.update(started=True,retry=False,saving=False,state='发送中' if m['out'] else '接收中')
            elif kind=='paused':
                m.update(paused=e['paused'],bytes=e.get('bytes',m.get('bytes',0)),speed=None,eta=None,
                         state='已暂停' if e['paused'] else '发送中' if m['out'] else '接收中')
            elif kind=='expired':
                m.update(picture=None,state='已保存' if m.get('path') else '已发送' if m['out'] else '图片已过期')
            elif kind in ('done','saved'):
                m.update(done=True,saving=False,state='已保存' if kind=='saved' else '已发送' if m['out'] else '已接收',
                         name=e.get('name',m['name']),path=e.get('path'))
                if e.get('path'):
                    self.hint.set_text(m['state']+' '+m['name'])
                if e.get('picture'):
                    m['picture']=bitmap(e['picture'])
            elif kind=='cancel':
                state = ('发送失败' if m['out'] else '接收失败，请对方重发') if e.get('error') else '已取消或拒绝'
                m.update(done=True,saving=False,failed=e.get('error'),state=state)
            else:
                m.update(done=True,state='已拒绝')
        if r is self.current:
            self.draw()
        if kind!='progress':
            self.list_devices()

    def inspect_peer(self):
        self.when_connected(self.current, lambda r:self.identity_event(r,dict(t='inspect')))

    def identity_event(self,room,e):
        kind=e['t']
        if not room.get('peer'):
            self.hint.set_text('旧版会话未核验，请双方升级后重新连接')
            return
        if kind=='verify_request':
            room['verify_token']=e['token']
            self.hint.set_text('对方请求核验，请点击会话顶部的「输入验证码」')
            self.draw()
            return
        old=room.pop('identity_box',None)
        if old:
            old.destroy()
        if kind in ('verified','verify_failed'):
            room.pop('verify_token',None)
            if kind=='verified':
                room['verified']=True
            self.hint.set_text(e.get('message','设备身份已验证'))
            self.draw()
            return
        dialog=Gtk.Dialog(title='设备身份', transient_for=self.app.window,modal=True)
        room['identity_box']=dialog
        box=dialog.get_content_area()
        box.set_spacing(12)
        box.set_border_width(15)
        dialog.add_button('关闭',Gtk.ResponseType.CANCEL)
        box.add(Gtk.Label(label='对端设备 ID\n'+room['peer'],xalign=0,selectable=True,wrap=True,wrap_mode=2,max_width_chars=40))
        token=room.get('verify_token')
        if kind=='verify_code':
            box.add(label('请让对方在其设备上输入验证码，120 秒有效。请勿通过本次聊天发送。'))
            box.add(label(e['code'],name='title'))
            def expire_code():
                if room.get('identity_box') is dialog:
                    room.pop('identity_box').destroy()
                return False
            GLib.timeout_add_seconds(120,expire_code)
        elif kind=='verify_confirm':
            box.add(label('对方已正确输入验证码，是否核验这台设备？不会授予远控权限。'))
            dialog.add_button('确认核验',Gtk.ResponseType.OK)
        else:
            box.add(label('核验仅确认设备身份，不授予控制权限。'))
            if token:
                entry=Gtk.Entry(max_length=8,placeholder_text='对方显示的 8 位验证码')
                box.add(entry)
            dialog.add_button('该设备历史',Gtk.ResponseType.APPLY)
            dialog.add_button('提交核验' if token else '显示验证码',Gtk.ResponseType.OK)

        def reply(_,response):
            if response==Gtk.ResponseType.OK and token and kind=='inspect':
                code=entry.get_text()
                if len(code)!=8 or not code.isascii() or not code.isdecimal():
                    return
                room.pop('verify_token',None)
                self.send('verify_input',room,token=token,code=code)
            elif response==Gtk.ResponseType.OK:
                if kind=='verify_confirm':
                    self.send('verify_approve',room,token=e['token'])
                else:
                    self.send('verify_show',room)
            elif kind in ('verify_code','verify_confirm'):
                self.send('verify_cancel',room,token=e['token'])
            room.pop('identity_box',None)
            dialog.destroy()
            if response==Gtk.ResponseType.APPLY:
                import data_panel
                data_panel.open_panel(self.app,True,room['peer'])
        dialog.connect('response',reply)
        dialog.show_all()

    def request_control(self):
        r = self.current
        if r:
            self.app.remote_tab.set_active(True)
            target=next((d for d in self.nearby if d['ip']==r['ip']),r)
            device = dict(target, expected=r.get('peer') or r.get('expected') or target.get('expected',''))
            if not self.app.show_control(device):
                self.app.choose_peer(None, device)

    def stage(self, paths):
        if self.current and not self.current.get('closed') and not self.current.get('busy'):
            self.current['files'].extend(p for p in paths if p)
            del self.current['files'][16:]
            self.draw()

    def clear_files(self):
        self.current['files'].clear()
        self.draw()

    def drop(self, _, ctx, x, y, data, *args):
        self.stage([Gio.File.new_for_uri(u).get_path() for u in data.get_uris()])

    def key(self, _, event):
        if event.keyval==Gdk.KEY_Return and not event.state & Gdk.ModifierType.SHIFT_MASK:
            self.submit()
            return True
        if event.keyval in (Gdk.KEY_v,Gdk.KEY_V) and event.state & Gdk.ModifierType.CONTROL_MASK:
            image = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_image()
            if image:
                path = os.path.join(self.temp.name, '截图-'+str(time.time_ns())+'.png')
                image.savev(path,'png',[],[])
                self.stage([path])
                return True
        return False

    def choose(self, images=False):
        dialog = Gtk.FileChooserDialog(title='添加文件', transient_for=self.app.window, action=Gtk.FileChooserAction.OPEN)
        dialog.add_buttons('取消', Gtk.ResponseType.CANCEL, '添加', Gtk.ResponseType.OK)
        dialog.set_select_multiple(True)
        if images:
            f = Gtk.FileFilter()
            f.add_pixbuf_formats()
            dialog.add_filter(f)
        if dialog.run()==Gtk.ResponseType.OK:
            self.stage(dialog.get_filenames())
        dialog.destroy()

    def submit(self):
        r=self.current
        text=self.text()
        if not r or not (text.strip() or r['files']):
            return
        if len(text.encode())>8192:
            self.hint.set_text('每条消息最多 8 KiB，请分段发送')
            return
        def deliver(room):
            if text.strip() and not self.send('text',room,text=text):
                return
            room['draft']=''
            if self.current is room:
                self.editor.get_buffer().set_text('')
                self.filter.set_active(False)
            for path in room['files'][:]:
                if not self.send('file',room,path=path):
                    break
                room['files'].remove(path)
            if self.current is room:
                self.draw()
                self.editor.grab_focus()
        self.when_connected(r,deliver)

    def offer(self):
        r=self.current
        try:
            displays=access_settings.helper('--audio-settings')['displays']
        except (OSError,ValueError,subprocess.SubprocessError):
            displays=[]
        if not displays:
            self.hint.set_text('无法获取本机显示器')
            return
        dialog=Gtk.Dialog(title='仅分享画面 · '+r['ip'], transient_for=self.app.window,modal=True)
        combo=Gtk.ComboBoxText(margin=15)
        for d in displays:
            combo.append_text('显示器 %s · %s × %s'%(d['id'],d['w'],d['h']))
        combo.set_active(0)
        dialog.get_content_area().add(combo)
        dialog.add_buttons('取消',Gtk.ResponseType.CANCEL,'邀请观看',Gtk.ResponseType.OK)
        dialog.show_all()
        if dialog.run()==Gtk.ResponseType.OK:
            d=displays[combo.get_active()]
            def invite(room):
                self.offers[room['sid']]=d
                self.send('screen',room,screen=d['id'])
            self.when_connected(r,invite)
        dialog.destroy()

    def screen(self,r,m,ticket=None):
        a=self.app
        if (not r.get('ready') or time.monotonic()>m['until'] or a.stopping or a.exiting or a.locked or
                a.editing or a.prompt or a.peer_ip or a.until or (not ticket and (a.viewer or a.settings.data.get('paused')))):
            m['state']='当前无法开启屏幕会话'
            return
        if a.child:
            if a.standby:
                a.after_stop=lambda:self.screen(r,m,ticket)
                a.stop()
            return
        if ticket:
            params=dict(ip=r['ip'],mode='watch',code=ticket)
            if r.get('peer'):
                params['source']=dict(expected=r['peer'],binding=r['binding'],invite=m['id'],display=m['screen'])
            a.start_viewer(params)
        else:
            a.launch(r['local'],False,dict(room=r,screen=m['display'],id=m['id']))

    def answer(self,r,m,yes):
        m.update(accepted=yes,done=True,state='等待画面' if yes else '已拒绝')
        self.send('answer',r,id=m['id'],yes=yes)
        self.draw()

    def expire(self,r,m):
        if not m.get('done') or m.get('accepted'):
            m.update(done=True,accepted=False,state='邀请已过期')
            if self.current is r:
                self.draw()
        return False

    def draw(self):
        r=self.current or {}
        ready=bool(r) and not r.get('closed') and not r.get('busy') and not r.get('offline')
        for b in self.tools+[self.editor]:
            b.set_sensitive(ready)
        self.verify_button.set_sensitive(ready)
        self.verify_button.set_label('输入验证码' if r.get('verify_token') else '已验证' if r.get('verified') else '未核验' if r.get('peer') else '旧版' if r.get('ready') else '身份')
        self.control.set_sensitive(bool(r) and not r.get('closed') and not r.get('offline'))
        self.staged.set_visible(bool(r.get('files')))
        if r.get('files'):
            self.staged_label.set_text('、'.join(Path(p).name for p in r['files']))
        status = '已结束' if r.get('closed') else self.availability(r)
        self.title.set_text(((r.get('name')+' · ') if r.get('name') else '')+r.get('ip','选择一台设备')+(' · '+status if status else ''))
        for child in self.messages.get_children():
            child.destroy()
        box=self.messages
        if not r.get('items'):
            title='正在连接…' if r.get('busy') else '发送消息、粘贴截图或拖入文件' if ready else '设备离线' if r.get('offline') else '请选择设备'
            box.add(label(title,name='detail'))
            if not r:
                box.add(button('添加设备', self.dial, halign=Gtk.Align.CENTER))
            elif r.get('offline') or r.get('chat_reachable') is False:
                box.add(button('检查直连设置', lambda: self.app.edit_direct(origin='chat', address=r['ip']),
                               halign=Gtk.Align.CENTER))
        for m in r.get('items',[]):
            if self.filter.get_active() and m['t']!='file':
                continue
            if m['t']=='file':
                m['widget'] = self.transfers.card(r,m)
                box.add(m['widget'])
                continue
            bubble=Gtk.Box(orientation=Gtk.Orientation.VERTICAL,spacing=4,margin=3,
                           name='chat-out' if m['out'] else 'chat-in',
                           halign=Gtk.Align.END if m['out'] else Gtk.Align.START)
            box.add(bubble)
            row=Gtk.Box(spacing=4)
            if m['t']=='text':
                content=label(m['text'],selectable=True,max_width_chars=38)
                row.add(content)
                row.add(tool('copy','复制内容',lambda m=m:Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(m['text'],-1)))
            else:
                bubble.add(label('仅观看 · 显示器 '+str(m['screen']),name='heading',max_width_chars=34))
                row.add(label(m['state'] if ready or m.get('done') else '已中止',name='detail'))
                if not m.get('done') and ready:
                    if not m['out']:
                        row.add(button('观看',lambda m=m:self.answer(r,m,True)))
                        row.add(button('拒绝',lambda m=m:self.answer(r,m,False)))
                    else:
                        row.add(button('取消邀请',lambda m=m:self.answer_cancel(m)))
            bubble.add(row)
            m['widget']=bubble
        box.show_all()
        adj=self.timeline.get_vadjustment()
        GLib.idle_add(lambda:adj.set_value(adj.get_upper()))

    def locate(self,m):
        self.filter.set_active(False)
        def jump():
            self.timeline.get_vadjustment().set_value(m['widget'].get_allocation().y)
        GLib.idle_add(jump)

    def answer_cancel(self,m):
        m.update(done=True,state='已取消')
        self.draw()
