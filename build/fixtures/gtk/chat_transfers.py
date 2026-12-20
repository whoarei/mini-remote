"""GTK attachment cards and local-only pickers for device conversations."""
import base64
from functools import lru_cache
from pathlib import Path

from gi.repository import Gdk, GdkPixbuf, Gio, GLib, Gtk, Pango
import appearance


ICONS = {
    'download': 'M12 3v12M7 10l5 5 5-5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4',
    'folder': 'M3 19V6q0-2 2-2h4l2.5 2.5H19q2 0 2 2V10M3 19l2-7.5q.3-1.5 2-1.5h14a1 1 0 0 1 1 1.4l-1.8 7.4c-.2.8-.7 1.2-1.5 1.2H4q-1 0-1-1Z',
    'as': 'M10 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h10l4 4v2M7 3v6h8V3M7 20v-7h5m1 5 6.5-6.5a1.4 1.4 0 0 1 2 2L15 20l-3 1Z',
    'play': 'M7 4v16l13-8Z',
    'pause': 'M8 5v14m8-14v14',
    'x': 'M6 6l12 12M6 18 18 6',
    'locate': 'M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0ZM12 2v4m0 12v4M2 12h4m12 0h4m-8-10a2 2 0 1 1-4 0 2 2 0 1 1 4 0Z',
    'refresh': 'M20.5 10a8.5 8.5 0 0 0-15-4L3 9m0-5v5h5M3.5 14a8.5 8.5 0 0 0 15 4l2.5-3m0 5v-5h-5',
    'clip': 'M20.5 11.5 12 20a6 6 0 0 1-8.5-8.5l9-9a4.25 4.25 0 0 1 6 6L9.4 17.6a2.3 2.3 0 0 1-3.2-3.2l8.6-8.6',
    'photo': 'M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM4 18l5-5 3 3 4-5 5 6M10 8a1.5 1.5 0 1 1-3 0 1.5 1.5 0 1 1 3 0Z',
    'send': 'M3 10 21 3l-7 18-3-8ZM11 13 21 3',
    'cast': 'M3 14V5q0-2 2-2h14q2 0 2 2v11q0 2-2 2h-4m-12 3h.1M3 16q5 0 5 5m-5-10q10 0 10 10',
    'pointer': 'M8.5 19H4q-2 0-2-2V5q0-2 2-2h15q2 0 2 2v6M11 10l11 5-5 1.5-2 5.5Z',
    'check': 'm4 12 5 5L20 6',
    'files': 'M6 3h9l5 5v11a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM14 3v6h6M8 13h8m-8 4h5',
    'done': 'M22 12a10 10 0 1 1-20 0 10 10 0 1 1 20 0ZM7 12l3.5 3.5 6.5-7',
    'copy': 'M10 8h9a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2h-9a2 2 0 0 1-2-2v-9a2 2 0 0 1 2-2ZM4 15a2 2 0 0 1-1-1.73V5a2 2 0 0 1 2-2h8.27A2 2 0 0 1 15 4',
    'expand': 'M6 18 18 6M7 6h11v11'
}


@lru_cache(maxsize=80)
def _glyph(name, color):
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" '
           f'fill="none" stroke="{color}" stroke-width="{2.5 if name == "pause" else 1.75}" '
           f'stroke-linecap="round" stroke-linejoin="round"><path d="{ICONS[name]}"/></svg>')
    return appearance.render_svg(svg, 19)


def icon(name):
    image = Gtk.Image()
    def paint(widget):
        color = widget.get_style_context().get_color(Gtk.StateFlags.NORMAL)
        rgb = '#%02x%02x%02x' % tuple(round(v*255) for v in (color.red, color.green, color.blue))
        if getattr(widget, 'ink', None) != rgb:
            widget.ink = rgb
            widget.set_from_pixbuf(_glyph(name, rgb))
    image.connect('style-updated', paint)
    image.connect('realize', paint)
    return image


def tool(name, title, callback, detail=None):
    widget = Gtk.Button(image=icon(name), always_show_image=True, name='transfer-tool')
    widget.set_tooltip_text(title + ('\n'+str(detail) if detail else ''))
    widget.get_accessible().set_name(title)
    widget.connect('clicked', lambda _: callback())
    return widget


def receive_directory():
    import user_store
    custom = user_store.optional('read', key='receive_directory')
    if isinstance(custom, str) and Path(custom).is_absolute():
        return Path(custom)
    docs = GLib.get_user_special_dir(GLib.UserDirectory.DIRECTORY_DOCUMENTS)
    return (Path(docs) if docs else Path.home()/'Documents') / 'mini-remote' / 'received'


def size(n):
    if n >= 1048576:
        return f'{n/1048576:.1f} MB'
    if n >= 1024:
        return f'{n/1024:.1f} KB'
    return f'{n} B'


def remaining(seconds):
    if seconds is None:
        return '估算中…'
    hours, rest = divmod(seconds, 3600)
    minutes, seconds = divmod(rest, 60)
    if hours:
        return f'{hours} 小时 {minutes} 分'
    return (f'{minutes} 分 ' if minutes else '') + f'{seconds} 秒'


def bitmap(data, preview=False):
    # Both thumbnail and copy come from the bounded PNG decoder in mini-core.
    loader = GdkPixbuf.PixbufLoader.new_with_type('png')
    if preview:
        def fit(l, w, h):
            scale = min(1, 800/w, 550/h)
            l.set_size(max(1, int(w*scale)), max(1, int(h*scale)))
        loader.connect('size-prepared', fit)
    loader.write(base64.b64decode(data))
    loader.close()
    return loader.get_pixbuf()


def caption(text, detail=False):
    label = Gtk.Label(label=text, xalign=0, name='transfer-detail' if detail else 'transfer-name')
    label.set_ellipsize(Pango.EllipsizeMode.END)
    label.set_max_width_chars(28)
    return label


class Transfers:
    def __init__(self, chat):
        self.chat = chat
        self.window = chat.app.window
        self.folder = receive_directory()
        self.copying = None

    def inbox(self):
        try:
            self.folder.mkdir(parents=True, exist_ok=True)
            self.open_directory(self.folder)
        except OSError:
            self.chat.hint.set_text('无法创建默认接收目录，请使用另存为')

    def open_directory(self, directory):
        try:
            Gio.AppInfo.launch_default_for_uri(directory.as_uri(), None)
        except (GLib.Error, ValueError):
            self.chat.hint.set_text('无法打开接收目录，请检查文件管理器')

    def reveal(self, source):
        path = Path(source)
        if not path.is_absolute() or not path.is_file():
            self.chat.hint.set_text('文件已移动或删除')
            return
        def finished(bus, result):
            try:
                bus.call_finish(result)
            except GLib.Error:
                self.open_directory(path.parent)
        try:
            bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
            bus.call('org.freedesktop.FileManager1', '/org/freedesktop/FileManager1',
                     'org.freedesktop.FileManager1', 'ShowItems', GLib.Variant('(ass)', ([path.as_uri()], '')),
                     None, Gio.DBusCallFlags.NONE, 3000, None, finished)
        except GLib.Error:
            self.open_directory(path.parent)

    def choose(self, name):
        dialog = Gtk.FileChooserDialog(title='另存为（同名自动编号）', transient_for=self.window,
                                       modal=True, action=Gtk.FileChooserAction.SAVE)
        dialog.add_buttons('取消', Gtk.ResponseType.CANCEL, '保存', Gtk.ResponseType.OK)
        dialog.set_local_only(True)
        try:
            try:
                self.folder.mkdir(parents=True, exist_ok=True)
                dialog.set_current_folder(str(self.folder))
            except OSError:
                pass  # Another location may still be writable.
            dialog.set_current_name(name)
            if dialog.run() == Gtk.ResponseType.OK:
                return dialog.get_filename()
        finally:
            dialog.destroy()

    def save(self, r, m, change=False):
        if m.get('saving'):
            return
        options = {'id':m['id']}
        if change:
            chosen = self.choose(m['name'])
            if not chosen:
                return
            target = Path(chosen)
            options.update(dir=str(target.parent), name=target.name)
        else:
            try:
                self.folder.mkdir(parents=True, exist_ok=True)
            except OSError:
                m['save_error'] = '无法创建默认接收目录，请使用另存为'
                self.chat.hint.set_text(m['save_error'])
                return
            options['dir'] = str(self.folder)
        if m.get('picture') and not r.get('closed'):
            op = 'save_image'
        elif m.get('path'):
            op = 'save_copy'
            options.update(source=m['path'], size=m['size'])
        elif not m.get('done') and not r.get('closed'):
            op = 'accept'
        else:
            self.chat.hint.set_text('附件已失效，请对方重新发送')
            return
        if m.pop('save_error', None) == self.chat.hint.get_text():
            self.chat.hint.set_text('')
        if self.chat.send(op, r, **options):
            m['saving'] = True
            self.chat.draw()

    def cancel(self, r, m):
        if m.get('started'):
            dialog = Gtk.MessageDialog(transient_for=self.window, modal=True,
                message_type=Gtk.MessageType.QUESTION, text='取消传输？')
            dialog.format_secondary_text(m['name']+'\n将清除本次传输进度，已保存的文件不受影响。')
            dialog.add_buttons('返回', Gtk.ResponseType.CANCEL, '取消传输', Gtk.ResponseType.OK)
            ok = dialog.run() == Gtk.ResponseType.OK
            dialog.destroy()
            if not ok:
                return
        if not m.get('done') and not r.get('closed'):
            self.chat.send('cancel', r, id=m['id'])

    def copy(self, r, m):
        if self.chat.send('copy_image', r, id=m['id']):
            self.copying = (r['sid'], m['id'])

    def show_image(self, r, event):
        copy = event['t'] == 'copy_image'
        if copy:
            if self.copying != (event['sid'], event['id']):
                return
            self.copying = None
        try:
            pixbuf = bitmap(event['data'], preview=not copy)
            if copy:
                Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_image(pixbuf)
                self.chat.hint.set_text('图片已复制')
            else:
                m = next((item for item in r['items'] if item.get('id')==event['id']), None)
                if not m or not m.get('picture'):
                    return
                dialog = Gtk.Dialog(title=m['name'], transient_for=self.window,
                                    destroy_with_parent=True, modal=True)
                dialog.connect('response', lambda d, _: d.destroy())
                dialog.get_content_area().add(Gtk.Image.new_from_pixbuf(pixbuf))
                dialog.get_content_area().add(self.tools(r, m, dialog))
                dialog.show_all()
        except (GLib.Error, ValueError):
            self.chat.hint.set_text('无法复制或预览图片')

    def tools(self, r, m, preview=None):
        row = Gtk.Box(spacing=2, halign=Gtk.Align.END, name='transfer-actions')
        def add(name, title, callback, detail=None):
            def run_action():
                if preview:
                    preview.destroy()
                callback()
            b = tool(name, title, run_action, detail)
            if m.get('saving') and name in ('download', 'as', 'refresh'):
                b.set_sensitive(False)
            row.add(b)
        def run(op):
            self.chat.send(op, r, id=m['id'])
        available = m.get('picture') and not r.get('closed')
        source = m.get('path') or m.get('source')
        if available:
            add('copy', '复制图片', lambda: self.copy(r,m))
        if m.get('done'):
            if source:
                add('folder', '打开所在目录', lambda: self.reveal(source), source)
            elif available and not m['out']:
                add('download', '保存原图', lambda: self.save(r,m), self.folder)
            if not m['out'] and (available or m.get('path')):
                add('as', '另存为', lambda: self.save(r,m,True))
            if available and not preview:
                add('expand', '放大预览', lambda: run('preview'))
            if m.get('failed') and m['out'] and source and not r.get('closed'):
                def retry():
                    if self.chat.send('file', r, path=source):
                        m['failed'] = False
                        self.chat.draw()
                add('refresh', '重新发送', retry)
        elif not r.get('closed'):
            if m.get('started'):
                if m.get('paused'):
                    add('play', '继续传输', lambda: run('resume'))
                else:
                    add('pause', '暂停传输', lambda: run('pause'))
            elif not m['out'] and not m.get('image'):
                if m.get('retry'):
                    add('refresh', '重试接收', lambda: self.save(r,m), self.folder)
                else:
                    add('download', '接收', lambda: self.save(r,m), self.folder)
                add('as', '另存为', lambda: self.save(r,m,True))
            stop = '取消传输' if m.get('started') or m.get('image') else '取消发送' if m['out'] else '拒绝接收'
            add('x', stop, lambda: self.cancel(r,m))
        if self.chat.filter.get_active() and not preview:
            add('locate', '定位到消息', lambda: self.chat.locate(m))
        return row

    @staticmethod
    def progress(m):
        fraction = min(1, m.get('bytes',0)/max(1,m['size']))
        text = '保存中…' if m.get('saving') else m['state']
        if m.get('bar'):
            m['bar'].set_fraction(fraction)
            text += f'  {int(fraction*100)}%'
        m['status_label'].set_text(size(m['size'])+'  ·  '+text)
        if m.get('rate_label'):
            speed = m.get('speed')
            m['rate_label'].set_text('测速中…' if speed is None else size(speed)+'/s')
            m['eta_label'].set_text('剩余 '+remaining(m.get('eta')))

    def card(self, r, m):
        picture = m.get('picture')
        card = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, name='photo-card' if picture else 'file-card',
                       halign=Gtk.Align.END if m['out'] else Gtk.Align.START)
        tools = self.tools(r,m)
        name = caption(m['name'])
        name.set_tooltip_text(m.get('path') or m.get('source') or m['name'])
        if picture:
            compact = self.window.get_size()[1] <= 740
            width = 265 if compact else 300
            header = Gtk.Box(spacing=4, margin_start=9, margin_end=5, margin_top=3, margin_bottom=3)
            meta = Gtk.Box(orientation=Gtk.Orientation.VERTICAL if compact else Gtk.Orientation.HORIZONTAL,
                           spacing=1 if compact else 8)
            state = '保存中…' if m.get('saving') else '已保存' if m.get('path') else '已发送' if m['out'] else '已结束' if r.get('closed') else ''
            if not compact:
                meta.add(icon('photo'))
            meta.pack_start(name, True, True, 0)
            meta.add(caption(size(m['size'])+('  ·  '+state if state else ''), True))
            if compact:
                header.pack_start(meta, True, True, 0)
            header.pack_end(tools, False, False, 0)
            card.add(header)
            w,h = picture.get_width(),picture.get_height()
            scale = min(1, width/w, (205 if compact else 300)/h)
            thumb = picture if scale==1 else picture.scale_simple(max(1,round(w*scale)),max(1,round(h*scale)),GdkPixbuf.InterpType.BILINEAR)
            photo = Gtk.Button(name='chat-picture',image=Gtk.Image.new_from_pixbuf(thumb),
                               always_show_image=True,width_request=width)
            photo.get_accessible().set_name('预览 '+m['name'])
            photo.connect('clicked',lambda _: self.chat.send('preview',r,id=m['id']))
            photo.set_sensitive(not r.get('closed'))
            card.add(photo)
            if not compact:
                meta.set_property('margin',9)
                card.add(meta)
        else:
            line = Gtk.Box(spacing=9,width_request=314)
            extension = Path(m['name']).suffix[1:].upper()
            ext = extension if extension.isascii() and extension.isalnum() and len(extension)<=4 else 'FILE'
            kind = Gtk.Label(label=ext,name='file-type',width_request=35,height_request=42)
            kind.get_style_context().add_class('ext-'+ext)
            line.add(kind)
            text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL,spacing=3,valign=Gtk.Align.CENTER)
            text.add(name)
            m['status_label'] = caption('',True)
            text.add(m['status_label'])
            line.pack_start(text, True, True, 0)
            line.pack_end(tools, False, False, 0)
            card.add(line)
            m.update(bar=None, rate_label=None, eta_label=None)
            if m.get('started') and not m.get('done') and not r.get('closed'):
                m['bar'] = Gtk.ProgressBar(margin_top=8)
                card.add(m['bar'])
                if not m.get('paused'):
                    row = Gtk.Box(spacing=8, margin_top=5)
                    m['rate_label'] = caption('', True)
                    m['eta_label'] = caption('', True)
                    row.pack_start(m['rate_label'], False, False, 0)
                    row.pack_end(m['eta_label'], False, False, 0)
                    card.add(row)
            self.progress(m)
        return card
