"""Device conversations. Only local UI events can accept offers or choose file paths."""
import json
import base64
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from gi.repository import Gtk, GLib, Gdk, Gio, Pango, GdkPixbuf
import access_settings


def button(label, callback):
    b = Gtk.Button(label=label)
    b.connect('clicked', lambda _: callback())
    return b


def label(text, **kwargs):
    return Gtk.Label(label=text, xalign=0, wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, **kwargs)


class Conversations:
    def __init__(self, app):
        self.app = app
        self.child = self.current = None
        self.rooms = {}
        self.offers = {}
        self.nearby = []
        self.temp = tempfile.TemporaryDirectory(prefix='mini-chat-')
        self.page = Gtk.Box(spacing=12, margin=12)
        app.pages.add_named(self.page, 'conversations')
        self.side = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, width_request=194)
        self.page.add(self.side)
        top = Gtk.Box(spacing=3)
        top.pack_start(label('设备会话', name='heading'), True, True, 0)
        top.add(button('刷新', self.refresh))
        top.add(button('＋', self.dial))
        self.side.add(top)
        self.search = Gtk.SearchEntry(placeholder_text='搜索设备或 IP', width_chars=12)
        self.search.connect('changed', lambda _: self.list_devices())
        self.side.add(self.search)
        self.list = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        self.scroll(self.side, self.list)
        self.listen = Gtk.CheckButton(label='允许接收会话')
        self.listen.connect('toggled', lambda b: self.send('listen', on=b.get_active()))
        self.side.add(self.listen)
        self.side.add(button('本机访问与配对码', lambda: app.host_tab.set_active(True)))
        body = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=7)
        self.page.pack_start(body, True, True, 0)
        top = Gtk.Box(spacing=4)
        self.title = label('选择设备', name='heading')
        self.title.set_ellipsize(Pango.EllipsizeMode.END)
        top.pack_start(self.title, True, True, 0)
        self.filter = Gtk.ToggleButton(label='会话文件')
        self.filter.connect('toggled', lambda _: self.draw())
        top.add(self.filter)
        top.add(button('结束会话', lambda: self.send('close') if self.current else None))
        body.add(top)
        self.messages = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=9, margin=6)
        self.timeline = self.scroll(body, self.messages)
        self.timeline.set_name('conversation')
        self.staged = Gtk.Box(spacing=4)
        self.staged_label = label('', name='detail')
        self.staged_label.set_ellipsize(Pango.EllipsizeMode.END)
        self.staged.pack_start(self.staged_label, True, True, 0)
        self.staged.add(button('移除附件', self.clear_files))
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
        for text, cb in [('文件', self.choose), ('图片', lambda: self.choose(True)), ('分享屏幕', self.offer)]:
            b = button(text, cb)
            actions.add(b)
            self.tools.append(b)
        self.control = button('请求控制', self.request_control)
        actions.add(self.control)
        submit = button('发送', self.submit)
        submit.set_name('action')
        self.tools.append(submit)
        actions.pack_end(submit, False, False, 0)
        body.add(actions)
        self.hint = label('对方需开启「允许接收会话」。', name='detail')
        self.hint.set_ellipsize(Pango.EllipsizeMode.END)
        body.add(self.hint)
        body.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
        body.drag_dest_add_uri_targets()
        body.connect('drag-data-received', self.drop)
        self.draw()

    @staticmethod
    def scroll(parent, content):
        sc = Gtk.ScrolledWindow(hscrollbar_policy=Gtk.PolicyType.NEVER, min_content_height=70)
        sc.add(content)
        parent.pack_start(sc, True, True, 0)
        return sc

    def refresh(self):
        def scan():
            try:
                rows = access_settings.helper('--nearby')
            except (OSError, ValueError, subprocess.SubprocessError):
                rows = []
            GLib.idle_add(self.found, rows)
        threading.Thread(target=scan, daemon=True).start()

    def found(self, rows):
        self.nearby = rows
        self.list_devices()

    def list_devices(self):
        for child in self.list.get_children():
            child.destroy()
        q = self.search.get_text().lower()
        open_ips = {r['ip'] for r in self.rooms.values() if not r.get('closed')}
        for r in list(self.rooms.values())[::-1] + [d for d in self.nearby if d['ip'] not in open_ips]:
            name = r.get('name') or r['ip']
            if q not in (name+' '+r['ip']).lower():
                continue
            state = '已结束' if r.get('closed') else '已核对' if r.get('ready') else '待核对' if 'sid' in r else r['ip']
            b = button(('● ' if r.get('unread') else '')+name+'\n'+state, lambda r=r: self.select(r))
            b.get_child().set_ellipsize(Pango.EllipsizeMode.END)
            b.set_name('action' if self.current is r else 'quick')
            self.list.add(b)
        self.list.show_all()
        self.app.chat_label.set_text('设备 •' if any(r.get('unread') for r in self.rooms.values()) else '设备')

    def dial(self):
        box = Gtk.Dialog(title='发起会话', transient_for=self.app.window, modal=True)
        entry = Gtk.Entry(placeholder_text='输入设备 IPv4 地址', margin=15)
        box.get_content_area().add(entry)
        box.add_buttons('取消', Gtk.ResponseType.CANCEL, '连接', Gtk.ResponseType.OK)
        box.show_all()
        if box.run() == Gtk.ResponseType.OK:
            self.send('connect', ip=entry.get_text().strip())
        box.destroy()

    def select(self, r):
        if self.current:
            self.current['draft'] = self.text()
        self.current = r
        self.editor.get_buffer().set_text(r.get('draft', ''))
        self.filter.set_active(False)
        r['unread'] = False
        self.list_devices()
        self.draw()

    def text(self):
        buf = self.editor.get_buffer()
        return buf.get_text(*buf.get_bounds(), True)

    def send(self, op, room=None, **fields):
        room = room or self.current or {}
        try:
            if self.child is None:
                self.child = subprocess.Popen([access_settings.HOST, '--conversation'],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0)
                GLib.io_add_watch(self.child.stdout, GLib.IO_IN | GLib.IO_HUP, self.read, self.child)
            self.child.stdin.write(json.dumps(dict(op=op, sid=room.get('sid'), **fields),ensure_ascii=False).encode()+b'\n')
        except OSError:
            self.hint.set_text('会话服务不可用，请检查安装。')

    def stop(self):
        self.listen.set_active(False)
        if self.child:
            self.child.stdin.close()
            try:
                self.child.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()
            self.child = None
        for r in self.rooms.values():
            r.update(closed=True, code=None, ready=False, files=[])
        self.draw()
        self.list_devices()

    def read(self, stream, _, child):
        if child is not self.child:
            return False
        raw = stream.readline()
        if not raw:
            self.child = None
            self.hint.set_text('会话服务已停止')
            for r in self.rooms.values():
                r.update(closed=True, ready=False)
            self.draw()
            return False
        self.event(json.loads(raw))
        return True

    def event(self, e):
        kind = e['t']
        if kind == 'error':
            self.hint.set_text(e['message'])
            return
        sid = e['sid']
        if kind == 'verify':
            device=next((d for d in self.nearby if d['ip']==e['ip']),{})
            r = dict(e, items=[], files=[], unread=True, name=device.get('name'))
            self.rooms[sid] = r
            if e['out'] or not self.current:
                self.select(r)
            else:
                self.list_devices()
            self.hint.set_text(e['ip']+' 请求会话，请核对连接码')
            return
        r = self.rooms.get(sid)
        if not r:
            if kind == 'closed' and e['out']:
                self.hint.set_text('连接失败，请确认对方已允许接收会话')
            return
        if kind == 'ready':
            r.update(ready=True, code=None)
            self.hint.set_text('已核对，可发送消息与附件')
        elif kind=='preview':
            if r is self.current:
                try:
                    loader=GdkPixbuf.PixbufLoader()
                    loader.connect('size-prepared', lambda l,w,h:l.set_size(max(1,int(w*min(1,640/w,450/h))),max(1,int(h*min(1,640/w,450/h)))))
                    loader.write(base64.b64decode(e['data']))
                    loader.close()
                    dialog=Gtk.Dialog(title='已接收的图片',transient_for=self.app.window)
                    dialog.get_content_area().add(Gtk.Image.new_from_pixbuf(loader.get_pixbuf()))
                    dialog.show_all()
                except GLib.Error:
                    self.hint.set_text('无法预览图片')
            return
        elif kind == 'closed':
            r.update(closed=True, ready=False, code=None, files=[])
            if self.app.watch and self.app.watch['room'] is r:
                self.app.stop()
        elif kind in ('file', 'text', 'screen'):
            e.update(state='等待接收' if e['out'] else '待接收', until=time.monotonic()+60)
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
                m['state']=f"{e['bytes']*100//max(1,m['size'])}%"
            elif kind=='started':
                m.update(started=True,state='传输中')
            elif kind=='paused':
                m.update(paused=e['paused'],state='已暂停' if e['paused'] else '传输中')
            elif kind=='done':
                m.update(done=True,state='已完成',path=e.get('path'))
            else:
                m.update(done=True,state=('已完成' if kind=='done' else '失败，请检查文件或同名冲突' if e.get('error') else '已取消或拒绝'))
        if r is self.current:
            self.draw()
        if kind!='progress':
            self.list_devices()

    def request_control(self):
        r = self.current
        if r:
            self.app.remote_tab.set_active(True)
            self.app.choose_peer(None,next((d for d in self.nearby if d['ip']==r['ip']),r))

    def stage(self, paths):
        if self.current and self.current.get('ready'):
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
        if not self.current or not self.current.get('ready'):
            return
        if len(self.text().encode())>8192:
            self.hint.set_text('每条消息最多 8 KiB，请分段发送')
            return
        if self.text().strip():
            self.send('text',text=self.text())
        self.editor.get_buffer().set_text('')
        for path in self.current['files']:
            self.send('file',path=path)
        self.clear_files()
        self.filter.set_active(False)

    def accept(self,r,m):
        dialog = Gtk.FileChooserDialog(title='保存到目录 · '+m['name'], transient_for=self.app.window,
                                       action=Gtk.FileChooserAction.SELECT_FOLDER)
        dialog.add_buttons('取消', Gtk.ResponseType.CANCEL, '接收', Gtk.ResponseType.OK)
        if dialog.run()==Gtk.ResponseType.OK:
            self.send('accept',r,id=m['id'],dir=dialog.get_filename())
        dialog.destroy()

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
            self.offers[r['sid']]=d
            self.send('screen',r,screen=d['id'])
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
            a.start_viewer(dict(ip=r['ip'],mode='watch',code=ticket))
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
        ready=bool(r.get('ready'))
        for b in self.tools+[self.editor]:
            b.set_sensitive(ready)
        self.control.set_sensitive(bool(r) and not r.get('closed'))
        self.staged.set_visible(bool(r.get('files')))
        if r.get('files'):
            self.staged_label.set_text('、'.join(Path(p).name for p in r['files']))
        self.title.set_text(((r.get('name')+' · ') if r.get('name') else '')+r.get('ip','选择一台设备')+(' · 已结束' if r.get('closed') else ''))
        for child in self.messages.get_children():
            child.destroy()
        box=self.messages
        if r.get('code'):
            box.add(label('请通过可信渠道核对双方的连接码'))
            box.add(label(r['code'],name='title'))
            box.add(button('相同，允许会话',self.approve))
            box.add(button('拒绝',lambda:self.send('close')))
        elif not r.get('sid') and r:
            box.add(button('发起会话',lambda:self.send('connect',ip=r['ip'])))
        elif not r.get('items'):
            box.add(label('发送消息、粘贴截图或拖入文件' if ready else '请选择设备或核对会话。',name='detail'))
        for m in r.get('items',[]):
            if self.filter.get_active() and m['t']!='file':
                continue
            bubble=Gtk.Box(orientation=Gtk.Orientation.VERTICAL,spacing=4,margin=3,
                           name='chat-out' if m['out'] else 'chat-in',
                           halign=Gtk.Align.END if m['out'] else Gtk.Align.START)
            box.add(bubble)
            row=Gtk.Box(spacing=4)
            if m['t']=='text':
                content=label(m['text'],selectable=True,max_width_chars=38)
                bubble.add(content)
                row.add(button('复制',lambda m=m:Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(m['text'],-1)))
            else:
                name=m.get('name') or '仅观看 · 显示器 '+str(m['screen'])
                if m['t']=='file':
                    name+=f" · {m['size']:,} B"
                bubble.add(label(name,name='heading',max_width_chars=34))
                row.add(label(m['state'] if ready or m.get('done') else '已中止',name='detail'))
                if self.filter.get_active():
                    row.add(button('定位',lambda m=m:self.locate(m)))
                if ready and m.get('path') and m['size']<=4194304 and m['name'].lower().endswith(('.png','.jpg','.jpeg')):
                    row.add(button('预览图片',lambda m=m:self.send('preview',r,id=m['id'])))
                if not m.get('done') and ready:
                    if m['t']=='screen':
                        if not m['out']:
                            row.add(button('观看',lambda m=m:self.answer(r,m,True)))
                            row.add(button('拒绝',lambda m=m:self.answer(r,m,False)))
                        else:
                            row.add(button('取消邀请',lambda m=m:self.answer_cancel(m)))
                    else:
                        if m.get('started'):
                            row.add(button('继续' if m.get('paused') else '暂停',
                                lambda m=m:self.send('resume' if m.get('paused') else 'pause',id=m['id'])))
                        elif not m['out']:
                            row.add(button('接收',lambda m=m:self.accept(r,m)))
                        row.add(button('取消' if m['out'] or m.get('started') else '拒绝',
                            lambda m=m:self.send('cancel',id=m['id'])))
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

    def approve(self):
        self.current['code']=None
        self.send('approve')
        self.draw()

    def answer_cancel(self,m):
        m.update(done=True,state='已取消')
        self.draw()
