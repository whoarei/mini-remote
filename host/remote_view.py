"""Linux controller. Worker owns authentication and WebRTC, GTK owns playback and input."""
import base64
import hashlib
import json
import queue
import struct
import subprocess
import threading
import time
import gi
from gi.repository import Gtk, Gdk, GLib, GdkPixbuf, Pango
from pathlib import Path

HOST = Path(__file__).resolve().with_name("mini-host")
import clipboard_text
from window_state import WindowState

CURSORS = dict(arrow='default', text='text', hand='pointer', wait='wait', busy='progress',
               cross='crosshair', up='center_ptr', help='help', horizontal='ew-resize',
               vertical='ns-resize', nwse='nwse-resize', nesw='nesw-resize',
               move='move', forbidden='not-allowed')

EXTENDED = dict(zip((96,97,98,99,100,102,103,104,105,106,107,108,109,110,111,125,126,127),
                    (0x11c,0x11d,0x135,0x137,0x138,0x147,0x148,0x149,0x14b,0x14d,
                     0x14f,0x150,0x151,0x152,0x153,0x15b,0x15c,0x15d)))


def scan_code(hardware):
    code = hardware - 8
    return code if 1 <= code <= 83 or 86 <= code <= 88 else EXTENDED.get(code)


def decoder():
    gi.require_version('Gst', '1.0')
    from gi.repository import Gst
    Gst.init(None)
    for element in ('avdec_h264', 'openh264dec'):
        if Gst.ElementFactory.find(element):
            return Gst, element
    raise RuntimeError('缺少 GStreamer H.264 解码器')


class AudioMenu:
    """Only forward choices to the local player. Devices come from the remote allowlist."""
    def __init__(self, viewer):
        self.viewer = viewer
        self.mode = 'follow'
        self.devices = []
        self.updating = False
        self.pending = None
        self.button = Gtk.MenuButton(label='声音', can_focus=False,
                                     tooltip_text='对方未提供远程声音')
        self.popover = Gtk.Popover()
        self.button.set_popover(self.popover)
        self.button.set_sensitive(False)
        self.popover.connect('show', viewer.release)
        self.popover.connect('closed', lambda *_: viewer.area.grab_focus() if not viewer.closed else None)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12, border_width=16,
                      width_request=306)
        self.popover.add(box)
        box.add(Gtk.Label(label='远程音源', xalign=0))
        self.source = Gtk.ComboBoxText()
        self.source.get_accessible().set_name('远程音源')
        cell = self.source.get_cells()[0]
        cell.set_property('ellipsize', Pango.EllipsizeMode.END)
        cell.set_property('max-width-chars', 30)
        self.source.connect('changed', self.select)
        box.add(self.source)
        self.current = Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END, max_width_chars=30)
        box.add(self.current)
        row = Gtk.Box(spacing=8)
        self.mute = Gtk.CheckButton(label='静音')
        self.mute.connect('toggled', self.select)
        row.add(self.mute)
        self.volume = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, 0, 100, 1)
        self.volume.set_value(70)
        self.volume.set_value_pos(Gtk.PositionType.RIGHT)
        self.volume.get_accessible().set_name('本机远程声音音量')
        self.volume.connect('format-value', lambda _, v: f'{v:.0f}%')
        self.volume.connect('value-changed', self.select)
        row.pack_start(self.volume, True, True, 0)
        box.add(row)
        box.show_all()

    def update(self, message):
        current = message['current'].replace('\x00', '')
        self.current.set_text(current)
        self.current.set_tooltip_text(current)
        self.button.set_tooltip_text(current)
        devices = [(d['id'], d['name'].replace('\x00', '')) for d in message['devices']
                   if d['id'] and '\x00' not in d['id'] and d['id'] not in ('follow', 'default')]
        if devices == self.devices and self.button.get_sensitive():
            return
        self.button.set_sensitive(True)
        self.devices = devices
        self.updating = True
        self.source.remove_all()
        self.source.append('follow', '跟随当前操作的屏幕')
        self.source.append('default', '被控端系统默认')
        for key, name in devices:
            self.source.append(key, '指定 · ' + name)
        if not self.source.set_active_id(self.mode):
            self.source.append(self.mode, '原音源不可用')
            self.source.set_active_id(self.mode)
        self.updating = False

    def select(self, sender):
        if self.updating:
            return
        self.mode = self.source.get_active_id()
        if sender is self.volume and self.volume.get_value() > 0 and self.mute.get_active():
            self.mute.set_active(False)
        silent = self.mute.get_active() or not self.volume.get_value()
        self.button.set_label('已静音' if silent else '声音')
        if self.pending is None:
            self.pending = GLib.timeout_add(45, self.flush)

    def flush(self):
        self.pending = None
        volume = 0 if self.mute.get_active() else int(self.volume.get_value())
        self.viewer.send('audio_select', mode=self.mode, volume=volume)
        return False


class Viewer:
    def __init__(self, app, request):
        self.app = app
        self.ip = request['ip']
        self.watch = request['mode']=='watch'
        self.binding = request.get('id')
        self.expected = request.get('expected')
        self.checks_binding = request['mode']=='trusted' or request['mode'].startswith('enroll')
        self.gst, self.decoder = decoder()
        self.hevc = False
        self.hevc_decoder = next((name for name in ('avdec_h265', 'libde265dec')
                                  if self.gst.ElementFactory.find(name)), None)
        request['hevc'] = bool(self.hevc_decoder and self.gst.ElementFactory.find('h265parse'))
        self.closed = self.enabled = self.full = self.busy = False
        self.pipeline = self.frame = self.layout = self.pointer = None
        self.cursor_after = 0
        self.shape_id = 0
        self.shape = self.shape_image = None
        self.shape_hidden = False
        self.hotspot = (0,0)
        self.epoch = self.sequence = self.target = self.view = 0
        self.last = time.monotonic()
        self.sample_start = self.last
        self.frames = 0
        self.rtt = None
        self.received = False
        self.connected = False
        self.switching = False
        self.text_supported = False
        self.text_pending = None
        self.generation = time.monotonic_ns()
        self.displays = []
        self.dual = False
        self.fps = self.kbps = self.video_bytes = 0
        self.input = queue.Queue(128)
        self.output = queue.Queue(8)
        self.window = Gtk.ApplicationWindow(application=app, title='mini-remote · 正在连接')
        self.window_state = WindowState(self.window, 'viewer', (960, 620))
        self.window.connect('delete-event', lambda *_: self.close())
        self.window.connect('focus-out-event', self.release)
        self.window.connect('key-press-event', self.key, True)
        self.window.connect('key-release-event', self.key, False)
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL)
        self.window.add(box)
        bar = Gtk.Box(name='viewer-tools', spacing=10, border_width=0)
        self.screens = Gtk.ComboBoxText()
        self.screens.set_no_show_all(True)
        self.screens.get_accessible().set_name('选择显示器')
        self.profile_key = hashlib.sha256((self.expected or self.binding or self.ip).encode()).hexdigest()
        saved = self.window_state.video_for(self.profile_key)
        self.quality = Gtk.ComboBoxText()
        self.quality.get_accessible().set_name('画质')
        self.levels = dict(auto='自动',smooth='流畅',standard='标准',high='高清',ultra='极清')
        for name, label in self.levels.items():
            self.quality.append(name, label)
        selected = saved.get('quality')
        self.quality.set_active_id(selected if isinstance(selected,str) and selected in self.levels else 'auto')
        self.effective_quality = 'high'
        self.video_modes = self.picture_controls = self.extended = False
        self.native_video = Gtk.CheckButton(label='原画', tooltip_text='按远端分辨率传输，最高 4K')
        self.prefer_native = saved.get('native') is not False
        self.prefer_rate = saved.get('fps') if type(saved.get('fps')) is int and saved.get('fps') in (15, 30, 60) else 60
        self.frame_rate = Gtk.ComboBoxText()
        self.frame_rate.get_accessible().set_name('帧率')
        self.rates = ()
        self.syncing_controls = False
        self.reset_video = Gtk.Button(label='恢复推荐',can_focus=False)
        self.reset_video.connect('clicked',self.recommend)
        self.control_timer = None
        self.screens.set_can_focus(False)
        self.screens.connect('changed',self.switch)
        bar.pack_start(self.screens,False,False,0)
        self.picture_button = Gtk.MenuButton(label='画面设置',can_focus=False)
        panel = Gtk.Popover.new(self.picture_button)
        grid = Gtk.Grid(column_spacing=16,row_spacing=10,margin=14)
        panel.add(grid)
        self.picture_button.set_popover(panel)
        for row,(label,widget) in enumerate([('分辨率',self.native_video),('帧率',self.frame_rate),('画质',self.quality)]):
            widget.set_can_focus(False)
            widget.connect('toggled' if widget==self.native_video else 'changed',self.queue_settings)
            grid.attach(Gtk.Label(label=label,xalign=0),0,row,1,1)
            grid.attach(widget,1,row,1,1)
        self.video_hint=Gtk.Label(label='',xalign=0)
        grid.attach(self.video_hint,0,3,2,1)
        grid.attach(self.reset_video,0,4,2,1)
        grid.show_all()
        bar.pack_start(self.picture_button,False,False,0)
        self.audio = AudioMenu(self)
        bar.pack_start(self.audio.button, False, False, 0)
        progress = ('等待对方允许本次控制…' if request['mode'] == 'request' else
                    '等待对方确认可信设备申请…' if request['mode'].startswith('enroll') else '正在连接…')
        self.label = Gtk.Label(label=progress, ellipsize=Pango.EllipsizeMode.END)
        self.set_options_enabled(False)
        bar.pack_start(self.label, True, True, 0)
        self.expand = Gtk.Button(label='全屏', tooltip_text='F11', can_focus=False)
        end = Gtk.Button(name='danger', label='断开', tooltip_text='Alt + F4', can_focus=False)
        for button, action in [(self.expand, self.fullscreen), (end, self.close)]:
            button.connect('clicked', action)
            bar.pack_start(button, False, False, 0)
        box.pack_start(bar, False, False, 0)
        self.area = Gtk.EventBox(can_focus=True)
        overlay = Gtk.Overlay()
        overlay.add(Gtk.DrawingArea())
        self.image = Gtk.Image(halign=Gtk.Align.CENTER, valign=Gtk.Align.CENTER)
        self.cursor = Gtk.Image.new_from_icon_name('input-mouse-symbolic', Gtk.IconSize.MENU)
        self.cursor.set_halign(Gtk.Align.START)
        self.cursor.set_valign(Gtk.Align.START)
        for item in (self.image,self.cursor):
            overlay.add_overlay(item)
            overlay.set_overlay_pass_through(item, True)
        self.area.add(overlay)
        self.area.add_events(Gdk.EventMask.POINTER_MOTION_MASK | Gdk.EventMask.BUTTON_PRESS_MASK |
                             Gdk.EventMask.BUTTON_RELEASE_MASK | Gdk.EventMask.SCROLL_MASK)
        for name in ('motion-notify-event','button-press-event','button-release-event','scroll-event'):
            self.area.connect(name, self.mouse)
        self.area.connect('size-allocate', lambda *_: self.paint())
        box.pack_start(self.area, True, True, 0)
        self.worker = subprocess.Popen([HOST,'--view'],stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE)
        self.input.put(request)
        threading.Thread(target=self.write, daemon=True).start()
        threading.Thread(target=self.read, daemon=True).start()
        if self.ip:
            self.show_window()
        GLib.timeout_add(12, self.tick)

    def show_window(self):
        self.window.show_all()
        if self.watch:
            self.audio.button.hide()
        self.cursor.hide()
        self.area.grab_focus()

    def write(self):
        try:
            with self.worker.stdin as pipe:
                while True:
                    obj = self.input.get()
                    pipe.write(json.dumps(obj).encode()+b'\n')
                    pipe.flush()
                    if obj.get('t') == 'stop':
                        return
        except OSError:
            pass

    def read(self):
        try:
            with self.worker.stdout as pipe:
                while not self.closed:
                    header = pipe.read(5)
                    if len(header) != 5:
                        break
                    tag, n = struct.unpack('<cI', header)
                    if n > 8 * 1024 * 1024:
                        break
                    data = pipe.read(n)
                    if len(data) != n:
                        break
                    self.output.put((tag, data), timeout=2)
        except (OSError, queue.Full):
            pass
        GLib.idle_add(self.finished)

    def finished(self):
        if not self.closed:
            self.tick()
            if not self.closed:
                self.close(message='远程会话已结束')
        return False

    def send(self, kind, **data):
        if self.watch and kind in ('key','mouse','release','select','text','audio_select'):
            return
        if not self.closed:
            try:
                self.input.put_nowait(dict(t=kind, **data))
            except queue.Full:
                self.close(message='输入队列拥堵，会话已停止')

    def release(self, *_):
        self.send('release')
        return False

    def close(self, *_, message='远程会话已结束'):
        if self.closed:
            return True
        self.closed = True
        if self.text_pending:
            clipboard_text.finish(self, self.text_pending[0], 'failed')
        self.enabled = False
        while not self.input.empty():
            try:
                self.input.get_nowait()
            except queue.Empty:
                break
        self.input.put_nowait(dict(t='stop'))
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
        self.window.destroy()
        def wait():
            try:
                self.worker.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.worker.kill()
                self.worker.wait()
            GLib.idle_add(self.app.viewer_done, self, message)
        threading.Thread(target=wait, daemon=True).start()
        return True

    def fullscreen(self, *_):
        self.full = not self.full
        self.expand.set_label('退出全屏' if self.full else '全屏')
        (self.window.fullscreen if self.full else self.window.unfullscreen)()

    def key(self, widget, event, down):
        if self.audio.popover.get_visible():
            return False
        if event.keyval == Gdk.KEY_F11:
            if down:
                self.fullscreen()
            return True
        if event.keyval == Gdk.KEY_F4 and event.state & Gdk.ModifierType.MOD1_MASK:
            self.close()
            return True
        scan = scan_code(event.hardware_keycode)
        if self.enabled and scan:
            self.send('key', epoch=self.epoch, id=self.target, scan=scan, down=down)
        return True

    def mouse(self, widget, event):
        if not self.enabled or not self.layout:
            return False
        left, top, w, h = self.layout
        x, y = int(event.x)-left, int(event.y)-top
        self.apply_shape(x,y)
        down = event.type == Gdk.EventType.BUTTON_PRESS
        if not (0 <= x < w and 0 <= y < h):
            if event.type == Gdk.EventType.BUTTON_RELEASE:
                self.release()
            return True
        if not self.view:
            w //= 2
            screen = 1 + int(x >= w)
            if screen != self.target:
                if down and event.button == 1:
                    self.enabled = False
                    self.send('select', epoch=self.epoch, id=screen)
                elif event.type == Gdk.EventType.BUTTON_RELEASE:
                    self.release()
                return True
            x -= (screen-1)*w
        if event.type == Gdk.EventType.SCROLL:
            button = {Gdk.ScrollDirection.UP:4,Gdk.ScrollDirection.DOWN:5,
                      Gdk.ScrollDirection.LEFT:6,Gdk.ScrollDirection.RIGHT:7}.get(event.direction)
            if not button:
                return True
            down = True
        elif event.type == Gdk.EventType.MOTION_NOTIFY:
            button = 0
        elif event.type in (Gdk.EventType.BUTTON_PRESS,Gdk.EventType.BUTTON_RELEASE) and event.button <= 3:
            button = event.button
        else:
            return True
        self.sequence += 1
        self.hide_cursor()
        self.cursor_after = time.monotonic() + 0.3
        self.send('mouse', epoch=self.epoch, id=self.target, button=button, down=down,
                  x=min(65535,x*65535//max(1,w-1)), y=y*65535//max(1,h-1), seq=self.sequence)
        return True

    def recommend(self, *_):
        if self.busy:
            return
        self.prefer_rate = 60
        self.prefer_native = True
        self.quality.set_active_id('auto')
        self.set_options_enabled(True)
        self.queue_settings()

    def queue_settings(self, widget=None):
        if self.syncing_controls or self.busy or self.closed or not self.enabled:
            return
        if widget == self.frame_rate:
            self.prefer_rate = int(self.frame_rate.get_active_id())
        if widget == self.native_video:
            self.prefer_native = self.native_video.get_active()
        if widget == self.quality:
            self.set_options_enabled(True)
        if self.control_timer:
            GLib.source_remove(self.control_timer)
        self.control_timer = GLib.timeout_add(250, self.apply_settings)

    def apply_settings(self):
        self.control_timer = None
        if not self.closed and not self.busy and self.enabled:
            self.switch()
        return False

    def set_options_enabled(self, enabled):
        smooth = self.quality.get_active_id() == 'smooth'
        if not self.video_modes:
            rates = (15,) if smooth else (30,)
            hint = '旧版设备仅支持默认分辨率和帧率'
        elif not self.picture_controls:
            rates = (15,) if smooth else ((30, 60) if self.view else (30,))
            hint = '旧版设备的流畅档固定为 15 fps'
        elif not self.view:
            rates = (15, 30)
            hint = '双屏并排最高 30 fps'
        else:
            rates = (15, 30, 60)
            hint = '原画最高 4K，按实际尺寸推荐画质'
        self.syncing_controls = True
        try:
            if self.rates != rates:
                self.frame_rate.remove_all()
                for rate in rates:
                    self.frame_rate.append(str(rate), str(rate)+' fps')
                self.rates = rates
            self.frame_rate.set_active_id(str(max(rates[0], min(rates[-1], self.prefer_rate))))
            self.native_video.set_active(bool(self.view and self.video_modes and self.prefer_native))
        finally:
            self.syncing_controls = False
        self.quality.set_sensitive(enabled)
        self.native_video.set_sensitive(enabled and self.video_modes and self.view != 0)
        self.frame_rate.set_sensitive(enabled and len(rates) > 1)
        self.reset_video.set_sensitive(enabled)
        self.video_hint.set_text(hint)

    def switch(self, *_):
        value = self.screens.get_active_id()
        if value is None or self.busy:
            return
        if self.control_timer:
            GLib.source_remove(self.control_timer)
            self.control_timer=None
        self.release()
        self.enabled = self.received = False
        self.busy = True
        self.screens.set_sensitive(False)
        self.quality.set_sensitive(False)
        self.label.set_text('等待画面…')
        self.view = int(value)
        self.last = time.monotonic()
        self.frame = self.layout = None
        self.set_shape()
        self.image.clear()
        self.hide_cursor()
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
            self.pipeline = None
        self.set_options_enabled(False)
        quality = self.quality.get_active_id()
        fps = int(self.frame_rate.get_active_id())
        native = self.native_video.get_active()
        self.window_state.remember_video(self.profile_key,
            dict(quality=quality, fps=self.prefer_rate, native=self.prefer_native))
        self.send('view', id=self.view, quality='high' if quality=='auto' else quality,
                  video=dict(native=native, fps60=fps==60, picture=dict(fps=fps,auto=quality=='auto')))

    def event(self, m):
        kind = m['t']
        if kind == 'access_once':
            self.app.remote_hint.set_text('对方仅允许本次控制，未绑定')
        elif kind == 'text_capability':
            self.text_supported = m['supported']
            self.video_modes = m.get('video_modes',False)
            self.picture_controls = m.get('picture_controls',False)
            self.set_options_enabled(False)
        elif kind == 'text_result':
            clipboard_text.finish(self, m['request'], m['status'], m['value'])
        elif kind == 'audio_state':
            self.audio.update(m)
        elif kind == 'desktop_pending':
            if self.switching or m['epoch'] <= self.epoch:
                raise ValueError()
            self.epoch = m['epoch']
            self.enabled = self.received = self.hevc = False
            self.busy = self.switching = True
            self.last = time.monotonic()
            self.generation = time.monotonic_ns()
            self.screens.set_sensitive(False)
            self.set_options_enabled(False)
            self.screens.remove_all()
            self.hide_cursor()
            self.frame = self.layout = None
            self.set_shape()
            self.image.clear()
            if self.pipeline:
                self.pipeline.set_state(self.gst.State.NULL)
                self.pipeline = None
            if self.text_pending:
                clipboard_text.finish(self, self.text_pending[0], 'failed')
            self.label.set_text('正在切换到用户桌面…')
        elif kind == 'displays':
            self.displays, self.dual = m['list'], m['dual']
            if self.screens.get_active_id() is not None:
                raise ValueError()
            self.screens.set_visible(len(m['list']) > 1)
            for d in m['list']:
                self.screens.append(str(d['id']), '屏幕 '+str(d['id'])+(' · 主屏' if d['primary'] else ''))
            if m['dual'] and len(m['list']) == 2:
                self.screens.append('0', '双屏并排')
            primary = next((d for d in m['list'] if d['primary']),m['list'][0])
            self.busy = self.switching = False
            self.screens.set_active_id(str(primary['id']))
        elif kind == 'ready':
            if self.view != m['id'] or m['epoch'] <= self.epoch:
                return
            self.hide_cursor()
            self.cursor_after = 0
            self.set_shape()
            self.release()
            self.enabled = self.received = False
            self.busy = True
            self.screens.set_sensitive(False)
            self.quality.set_sensitive(False)
            self.effective_quality=m['quality']
            self.set_options_enabled(False)
            if self.pipeline:
                self.pipeline.set_state(self.gst.State.NULL)
                self.pipeline = None
            self.w, self.h, self.epoch = m['w'], m['h'], m['epoch']
            self.last = time.monotonic()
            self.hevc = m.get('hevc',False)
            limits = m.get('video') or {}
            self.extended = self.view != 0 and (self.w > 1920 or self.h > 1080 or limits.get('fps') == 60)
            self.target_info = ' · '+self.levels[self.effective_quality]
            if limits:
                self.target_info+=f" · {limits['fps']} fps / {limits['mbps']} Mbps"
            codec = 'h265' if self.hevc else 'h264'
            decoder_name = self.hevc_decoder if self.hevc else self.decoder
            self.pipeline = self.gst.parse_launch(
                'appsrc name=source is-live=true format=time do-timestamp=true block=false '
                f'caps=video/x-{codec},stream-format=byte-stream,alignment=au ! {codec}parse ! ' +
                decoder_name + ' ! videoconvert ! video/x-raw,format=RGB ! '
                'appsink name=sink sync=false max-buffers=1 drop=true')
            self.source = self.pipeline.get_by_name('source')
            self.sink = self.pipeline.get_by_name('sink')
            self.pipeline.set_state(self.gst.State.PLAYING)
        elif kind == 'selected' and self.received and m['epoch'] >= self.epoch:
            if self.epoch != m['epoch']:
                self.hide_cursor()
                self.set_shape()
            self.target, self.epoch = m['id'], m['epoch']
            self.busy = False
            self.enabled = True
            codec = 'H.265' if self.hevc else 'H.264'
            target = f'  ·  控制屏幕 {self.target}' if self.view == 0 else ''
            self.label.set_text(f'{self.w} × {self.h}  ·  {codec}{self.target_info}{target}')
            GLib.timeout_add(160, self.unlock_controls)
        elif kind == 'cursor_shape' and self.enabled and m['epoch'] == self.epoch:
            self.set_shape(m)
        elif kind == 'cursor' and m['epoch'] == self.epoch:
            if time.monotonic() < self.cursor_after or self.view not in (0,m['id']):
                self.hide_cursor()
                return
            self.pointer = (m['id'],m['x'],m['y'])
            self.move_cursor()

    def set_shape(self, message=None):
        self.shape_id = message['id'] if message else 0
        self.shape = self.shape_image = None
        self.shape_hidden = False
        self.hotspot = (0,0)
        display = self.area.get_display()
        if message:
            bitmap = message['bitmap']
            if bitmap:
                w,h = bitmap['w'],bitmap['h']
                self.hotspot = (bitmap['x'],bitmap['y'])
                pixels = GLib.Bytes.new(base64.b64decode(bitmap['rgba']))
                self.shape_image = GdkPixbuf.Pixbuf.new_from_bytes(
                    pixels,GdkPixbuf.Colorspace.RGB,True,8,w,h,w*4)
                self.shape = Gdk.Cursor.new_from_pixbuf(display,self.shape_image,*self.hotspot)
            elif message['shape'] == 'hidden':
                self.shape_hidden = True
                self.shape = Gdk.Cursor.new_for_display(display,Gdk.CursorType.BLANK_CURSOR)
            else:
                self.shape = Gdk.Cursor.new_from_name(display,CURSORS[message['shape']])
                if self.shape:
                    self.shape_image = self.shape.get_image()
                    if self.shape_image:
                        self.hotspot = tuple(int(self.shape_image.get_option(k) or 0)
                                             for k in ('x_hot','y_hot'))
        self.apply_shape()
        self.move_cursor()

    def apply_shape(self,x=None,y=None):
        window = self.area.get_window()
        if not window:
            return
        cursor = None
        if self.shape and self.enabled and self.layout and self.shape_id == self.target:
            left,top,w,h = self.layout
            if x is None:
                device = self.area.get_display().get_default_seat().get_pointer()
                _,mx,my,_ = window.get_device_position(device)
                x,y = mx-left,my-top
            if 0 <= x < w and 0 <= y < h and (self.view or 1+int(x >= w//2) == self.target):
                cursor = self.shape
        if window.get_cursor() != cursor:
            window.set_cursor(cursor)

    def hide_cursor(self):
        self.pointer = None
        self.cursor.hide()

    def unlock_controls(self):
        if not self.closed and not self.busy:
            self.screens.set_sensitive(True)
            self.set_options_enabled(True)
        return False

    def move_cursor(self):
        if not self.pointer or not self.layout:
            return
        screen, x, y = self.pointer
        if self.shape_hidden and self.shape_id == screen:
            self.cursor.hide()
            return
        left, top, w, h = self.layout
        if not self.view:
            x = ((screen-1)*65536 + x)//2
        x,y = min(65535,x)*(w-1)//65535,y*(h-1)//65535
        image = self.shape_image if self.shape_id == screen else None
        if image:
            x,y = x-self.hotspot[0],y-self.hotspot[1]
            sx,sy = max(0,-x),max(0,-y)
            image = image.new_subpixbuf(sx,sy,min(image.get_width(),w-x)-sx,
                                       min(image.get_height(),h-y)-sy)
            self.cursor.set_from_pixbuf(image)
        else:
            self.cursor.set_from_icon_name('input-mouse-symbolic', Gtk.IconSize.MENU)
            x,y = min(x,w-16),min(y,h-16)
        self.cursor.set_margin_start(left+max(0,x))
        self.cursor.set_margin_top(top+max(0,y))
        self.cursor.show()

    def paint(self):
        if not self.frame or self.closed:
            return
        aw, ah = self.area.get_allocated_width(), self.area.get_allocated_height()
        fw, fh = self.frame.get_width(), self.frame.get_height()
        scale = min(aw/fw, ah/fh)
        w, h = max(2,int(fw*scale)), max(2,int(fh*scale))
        layout = ((aw-w)//2,(ah-h)//2,w,h)
        if self.layout != layout:
            self.layout = layout
            self.apply_shape()
        self.image.set_from_pixbuf(self.frame if (w,h)==(fw,fh) else
                                   self.frame.scale_simple(w,h,GdkPixbuf.InterpType.BILINEAR))
        self.move_cursor()

    def tick(self):
        if self.closed:
            return False
        try:
            for _ in range(12):
                try:
                    tag,data = self.output.get_nowait()
                except queue.Empty:
                    break
                if tag == b'U' and data == b'restart':
                    print('HOST_RESTARTING', flush=True)
                    self.close()
                    return False
                if tag == b'E':
                    self.close(message=data.decode()[:120])
                    return False
                if tag == b'I':
                    self.ip = data.decode()
                    self.app.refresh_viewers()
                    if self.checks_binding:
                        self.app.refresh_binding_state()
                    self.connected = True
                    sid = next((key for key, viewer in self.app.viewers.items() if viewer is self), None)
                    self.window.set_title('mini-remote · '+('仅观看 · ' if self.watch else '')+(sid+' · ' if sid else '')+self.ip)
                elif tag == b'R':
                    self.rtt = int.from_bytes(data, 'little')
                elif tag == b'J':
                    self.event(json.loads(data))
                elif tag == b'V' and self.pipeline:
                    self.video_bytes += len(data)
                    if self.source.get_property('current-level-bytes') > 8388608:
                        raise RuntimeError()
                    buffer = self.gst.Buffer.new_allocate(None,len(data),None)
                    buffer.fill(0,data)
                    if self.source.emit('push-buffer',buffer) != self.gst.FlowReturn.OK:
                        raise RuntimeError()
            if self.pipeline:
                if self.pipeline.get_bus().pop_filtered(self.gst.MessageType.ERROR):
                    raise RuntimeError()
                sample = self.sink.emit('try-pull-sample',0)
                if sample:
                    fmt = sample.get_caps().get_structure(0)
                    if (fmt.get_value('width'),fmt.get_value('height')) != (self.w,self.h):
                        raise ValueError()
                    buf = sample.get_buffer()
                    size = buf.get_size()
                    if size < self.w*self.h*3 or size % self.h:
                        raise ValueError()
                    pixels = GLib.Bytes.new(buf.extract_dup(0,size))
                    self.frame = GdkPixbuf.Pixbuf.new_from_bytes(pixels,GdkPixbuf.Colorspace.RGB,
                                                                False,8,self.w,self.h,size//self.h)
                    self.paint()
                    self.frames += 1
                    self.last = time.monotonic()
                    if not self.received:
                        self.received = True
                        self.send('ack',epoch=self.epoch)
                if time.monotonic()-self.last > (2 if self.hevc or self.extended else 5):
                    raise RuntimeError()
            elif time.monotonic()-self.last > (45 if self.switching else 8 if self.busy else 90):
                raise TimeoutError()
            now = time.monotonic()
            elapsed = now - self.sample_start
            if elapsed >= 1:
                self.fps = round(self.frames / elapsed)
                self.kbps = round(self.video_bytes * .008 / elapsed)
                self.video_bytes = 0
                if self.app.viewer is self and self.rtt is not None:
                    self.app.session_info.set_text(f'{self.frames / elapsed:.0f} FPS · {self.rtt} ms')
                self.frames = 0
                self.sample_start = now
        except (GLib.Error,RuntimeError,ValueError,KeyError,TypeError,TimeoutError):
            if self.hevc or self.extended:
                was_hevc = self.hevc
                self.hevc = self.extended = self.enabled = self.received = False
                self.busy = True
                if self.pipeline:
                    self.pipeline.set_state(self.gst.State.NULL)
                    self.pipeline = None
                self.last = time.monotonic()
                self.release()
                self.send('fallback', epoch=self.epoch)
                self.label.set_text('正在切换到 H.264…' if was_hevc else '正在降低视频规格…')
                return True
            self.close(message='连接超时或无法播放画面，请检查网络和 GStreamer 解码器')
            return False
        return True
