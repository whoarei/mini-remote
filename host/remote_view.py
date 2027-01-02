"""Linux controller. Worker owns authentication and WebRTC, GTK owns playback and input."""
import base64
import hashlib
import json
import queue
import struct
import subprocess
import threading
import time
from concurrent.futures import Future
import gi
from gi.repository import Gtk, Gdk, GLib, GdkPixbuf, Pango
from pathlib import Path

HOST = Path(__file__).resolve().with_name("mini-host")
import clipboard_text
import desktop_files
from window_state import WindowState
import video_output
from display_menu import DisplayMenu
from picture_menu import Choices, PictureMenu, column
from viewer_keyboard import Keyboard

CURSORS = dict(arrow='default', text='text', hand='pointer', wait='wait', busy='progress',
               cross='crosshair', up='center_ptr', help='help', horizontal='ew-resize',
               vertical='ns-resize', nwse='nwse-resize', nesw='nesw-resize',
               move='move', forbidden='not-allowed')

def decoder():
    gi.require_version('Gst', '1.0')
    from gi.repository import Gst
    Gst.init(None)
    for element in ('avdec_h264', 'openh264dec'):
        if Gst.ElementFactory.find(element):
            return Gst, element
    raise RuntimeError('缺少 GStreamer H.264 解码器')


class MouseGate:
    """One continuous gesture in logical pixels. No delayed input queue."""
    def __init__(self):
        self.active = self.claiming = False
        self.buttons = set()
        self.drag_origin = None
        self.drag_moved = False
        self.last = None
        self.parked = None

    def move(self, x, y, now, delay):
        if self.parked == (x, y):
            return False
        self.parked = None
        if self.active or self.buttons or delay == 0:
            self.active = True
        elif delay > 0 and (self.last is None or self.point != (x, y)):
            if self.last is None or now - self.last > 120:
                self.start, self.origin = now, (x, y)
            self.last, self.point = now, (x, y)
            dx, dy = x - self.origin[0], y - self.origin[1]
            self.active = now - self.start >= delay and dx*dx + dy*dy >= 144
        return self.active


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
        viewer.local_menu(self.popover)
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
        self.relayed = bool(request.get('relay'))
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
        self.input_stalled = False
        self.pipeline = self.frame = self.layout = self.pointer = None
        self.renderer = self.picture = None
        self.render_sequence = 0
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
        self.virtual_focus = None
        self.driver_page = ''
        self.text_supported = False
        self.text_pending = None
        self.local_clipboard = True
        self.local_files = self.remote_files = True
        self.auto_download = False
        self.remote_clipboard = None
        self.paste_after_copy = False
        self.remote_selection = clipboard_text.RemoteSelection()
        self.generation = time.monotonic_ns()
        self.displays = []
        self.dual = False
        self.fps = self.kbps = self.video_bytes = 0
        self.target_fps = self.target_mbps = None
        self.convert_total = self.convert_ms = 0.
        self.skipped_output = 0
        self.keys_down = set()
        self.keyboard = Keyboard(self)
        self.needs_target_click = False
        self.control = dict(mode='paused', version=0, owner=0)
        self.mouse_gate = MouseGate()
        self.menus = []
        self.input = queue.Queue(128)
        self.output = queue.Queue(8)
        self.window = Gtk.ApplicationWindow(application=app, title='mini-remote · 正在连接')
        self.window_state = WindowState(self.window, 'viewer', (960, 620))
        self.window.connect('delete-event', lambda *_: self.close())
        self.window.connect('focus-out-event', self.release)
        self.window.connect('focus-in-event', self.keyboard.focus_in)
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
        delay = saved.get('mouse_delay', 300)
        self.mouse_delay = delay if type(delay) is int and delay in (0, 300, 500, -1) else 300
        self.levels = dict(auto='自动',smooth='流畅',standard='标准',high='高清',ultra='极清')
        self.quality = Choices('画质', self.levels)
        selected = saved.get('quality')
        self.quality.set_active_id(selected if isinstance(selected,str) and selected in self.levels else 'auto')
        self.effective_quality = 'high'
        self.video_modes = self.picture_controls = self.extended = False
        self.native_video = Choices('分辨率', {'1080p': '1080p', 'native': '原画 · 最高 4K'})
        self.prefer_native = saved.get('native') is not False
        self.prefer_rate = saved.get('fps') if type(saved.get('fps')) is int and saved.get('fps') in (15, 30, 60) else 60
        self.frame_rate = Choices('帧率', {str(rate): f'{rate} fps' for rate in (15, 30, 60)})
        self.syncing_controls = False
        self.reset_video = Gtk.Button(label='恢复推荐')
        self.reset_video.connect('clicked',self.recommend)
        self.control_timer = None
        self.screens.set_can_focus(False)
        self.screens.connect('notify::popup-shown', self.screen_popup)
        self.screens.connect('changed',self.switch)
        bar.pack_start(self.screens,False,False,0)
        self.picture_button = Gtk.MenuButton(label='画面设置', can_focus=False, width_request=154)
        self.picture_button.set_image(Gtk.Image.new_from_icon_name('pan-down-symbolic', Gtk.IconSize.MENU))
        self.picture_button.set_image_position(Gtk.PositionType.RIGHT)
        self.picture_button.set_always_show_image(True)
        for widget in (self.native_video, self.frame_rate, self.quality):
            widget.connect('changed', self.queue_settings)
        self.video_hint = Gtk.Label(xalign=0)
        self.video_target = Gtk.Label(xalign=0, label='正在连接…')
        self.video_stats = Gtk.Label(xalign=0)
        video = column([('分辨率', self.native_video), ('帧率', self.frame_rate), ('画质', self.quality)],
                       self.video_target, self.video_stats, self.video_hint)
        self.display = DisplayMenu(self, saved)
        self.picture_menu = PictureMenu(self, video, self.display.panel)
        bar.pack_start(self.picture_button, False, False, 0)
        self.control_button = Gtk.MenuButton(label='输入', can_focus=False, width_request=106)
        self.control_menu = Gtk.Popover()
        self.control_button.set_popover(self.control_menu)
        self.control_menu.connect('show', lambda *_: self.refresh_paste_hint())
        self.local_menu(self.control_menu)
        panel = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6, border_width=10)
        self.control_menu.add(panel)
        self.paste_hint = Gtk.Label(xalign=0)
        panel.add(self.paste_hint)
        self.control_action = Gtk.Button()
        self.control_action.connect('clicked', self.toggle_control)
        panel.add(self.control_action)
        self.clipboard_buttons = []
        paste_row = Gtk.Box(spacing=6)
        for op, title in [('pull', '取回远端剪贴板'), ('push', '粘贴本机文字')]:
            button = Gtk.Button(label=title)
            button.connect('clicked', lambda _, action=op: self.transfer_clipboard(action))
            self.clipboard_buttons.append(button)
            if op == 'pull':
                panel.add(button)
            else:
                paste_row.pack_start(button, True, True, 0)
        self.remote_paste = Gtk.Button(label='粘贴远端剪贴板')
        self.remote_paste.set_tooltip_text('只向远端发送 Ctrl+V，不读取本机剪贴板')
        self.remote_paste.connect('clicked', lambda *_: self.transfer_clipboard('remote'))
        paste_row.pack_start(self.remote_paste, True, True, 0)
        panel.add(paste_row)
        self.retrieve_files = Gtk.Button(label='取回远端文件')
        self.retrieve_files.set_tooltip_text('将刚复制的远端文件保存到本机接收目录')
        self.retrieve_files.set_sensitive(False)
        self.retrieve_files.connect('clicked', lambda *_: self.files.save())
        panel.add(self.retrieve_files)
        self.remote_alt_f4 = Gtk.Button(label='发送 Alt+F4 到远端')
        self.remote_alt_f4.connect('clicked', self.send_alt_f4)
        panel.add(self.remote_alt_f4)
        panel.add(Gtk.Label(label='鼠标移入画面', xalign=0))
        delays = Gtk.ComboBoxText()
        for code, title in [(0,'立即转发'), (300,'持续移动 300 ms（推荐）'),
                            (500,'持续移动 500 ms'), (-1,'点击后激活')]:
            delays.append(str(code), title)
        delays.set_active_id(str(self.mouse_delay))
        delays.connect('changed', self.set_delay)
        panel.add(delays)
        panel.show_all()
        bar.pack_start(self.control_button, False, False, 0)
        self.refresh_control()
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
                             Gdk.EventMask.BUTTON_RELEASE_MASK | Gdk.EventMask.SCROLL_MASK |
                             Gdk.EventMask.LEAVE_NOTIFY_MASK)
        self.area.connect('leave-notify-event', self.leave_image)
        for name in ('motion-notify-event','button-press-event','button-release-event','scroll-event'):
            self.area.connect(name, self.mouse)
        self.area.connect('size-allocate', self.resize)
        frame = Gtk.Overlay()
        frame.add(self.display.mount(self.area))
        self.clipboard_note = Gtk.Label(halign=Gtk.Align.CENTER, valign=Gtk.Align.START,
                                        margin_top=8, no_show_all=True)
        self.clipboard_note.get_style_context().add_class('app-notification')
        self.clipboard_timer = None
        frame.add_overlay(self.clipboard_note)
        frame.set_overlay_pass_through(self.clipboard_note, True)
        self.files = desktop_files.FileCard(self, frame)
        box.pack_start(frame, True, True, 0)
        self.worker = subprocess.Popen([HOST,'--view'],stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE)
        self.dispatcher = video_output.FrameDispatch(self.tick)
        self.input.put(request)
        threading.Thread(target=self.write, daemon=True).start()
        threading.Thread(target=self.read, daemon=True).start()
        if self.ip:
            self.show_window()
        # Events deliver frames and input immediately. Keep a slower watchdog
        # for timeouts, decoder errors and one-second statistics.
        GLib.timeout_add(100, self.tick)

    def show_window(self):
        self.window.show_all()
        if self.watch:
            self.audio.button.hide()
            self.control_button.hide()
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
                    self.dispatcher.wake()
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
        if kind in ('virtual_set', 'virtual_decide', 'virtual_manage') and (self.watch or not self.owns_input()):
            return
        if self.watch and kind in ('key','mouse','release','select','text','audio_select','input_request'):
            return
        if kind in ('key', 'mouse', 'text'):
            if not self.owns_input():
                return
            if self.control['version']:
                data['lease'] = self.control['version']
        if not self.closed:
            try:
                self.input.put_nowait(dict(t=kind, **data))
            except queue.Full:
                self.close(message='输入队列拥堵，会话已停止')

    def set_delay(self, widget):
        self.mouse_delay = int(widget.get_active_id())
        self.leave_image()
        self.remember_settings()

    def owns_input(self):
        return not self.watch and self.control['mode'] == 'owner'

    def keyboard_ready(self):
        return (self.enabled and not self.closed and not self.input_stalled and
                not self.needs_target_click and self.owns_input() and self.window.is_active())

    def send_alt_f4(self, *_):
        if self.keyboard_ready():
            self.control_menu.popdown()
            for scan, down in ((56, True), (62, True), (62, False), (56, False)):
                self.send_key(scan, down)

    def request_control(self, action):
        modes = {'claim': ('free','idle'), 'take': ('free','idle','busy'), 'yield': ('owner',)}
        if (not self.enabled or self.input_stalled or self.watch or not self.control['version'] or
                self.control['mode'] not in modes.get(action, ())):
            return False
        self.send('input_request', epoch=self.epoch, version=self.control['version'], action=action)
        return True

    def toggle_control(self, *_):
        self.request_control('yield' if self.owns_input() else 'take')
        self.control_menu.popdown()

    def refresh_control(self):
        mode = self.control['mode']
        owner = self.control['owner']
        labels = dict(owner='已控制' if self.mouse_gate.active else '待激活',
                      busy=f'#{owner} 操作中', held='操作中', free='可接管', idle='可接管',
                      local='本机优先', paused='已暂停')
        actions = dict(owner='释放控制', busy=f'接管控制 · 当前 #{owner}',
                       held='请等待对方松开键鼠', local='对方正在本机操作', paused='对方已暂停远程输入')
        title = labels.get(mode, '输入')
        action = actions.get(mode, '接管控制 · 也可单击画面')
        if not self.control['version']:
            title, action = ('旧版共享', '旧版被控端 · 共享输入') if mode == 'owner' else ('输入', '正在连接')
        click_first = self.needs_target_click and self.owns_input()
        if click_first:
            title = '点击画面输入'
        self.control_title = title
        self.control_action_hint = '请在目标屏幕点击要输入的位置' if click_first else action
        self.control_action.set_label(action)
        self.control_action.set_sensitive(bool(self.control['version']) and
                                          mode in ('owner', 'free', 'busy', 'idle'))
        self.remote_alt_f4.set_sensitive(self.keyboard_ready())
        self.remote_paste.set_sensitive(self.keyboard_ready())
        sharing = (self.enabled and not self.input_stalled and self.text_supported and self.owns_input()
                   and self.local_clipboard and self.remote_clipboard is not False)
        self.clipboard_buttons[0].set_sensitive(sharing)
        self.clipboard_buttons[1].set_sensitive(sharing and self.keyboard_ready())
        self.retrieve_files.set_sensitive(bool(sharing and self.local_files and self.remote_files and
                                               self.files.copy_scope and not self.files.running))

        self.refresh_paste_hint()

    def refresh_paste_hint(self):
        if not self.owns_input() or not self.enabled or self.input_stalled:
            source = '暂不可用'
        elif not self.clipboard_shortcuts():
            source = '远端（仅按键）'
        elif self.text_pending:
            source = '等待复制' if self.text_pending.op == 'copy' else '处理中'
        elif self.remote_selection.current(self):
            source = '请选择来源' if self.remote_selection.uncertain else '远端'
        else:
            source = '本机'
        title = 'Ctrl+V · ' + source
        if self.paste_hint.get_text() != title:
            self.paste_hint.set_text(title)
        label = self.control_title
        if self.owns_input() and not self.needs_target_click and self.enabled and not self.input_stalled:
            label += '\n粘贴 · ' + {'远端（仅按键）': '远端', '请选择来源': '待选', '等待复制': '等待'}.get(source, source)
        if self.control_button.get_label() != label:
            self.control_button.set_label(label)
        hint = self.control_action_hint + '\n' + title
        if self.control_button.get_tooltip_text() != hint:
            self.control_button.set_tooltip_text(hint)

    def clipboard_shortcuts(self):
        return self.local_clipboard and self.remote_clipboard and self.text_supported and self.owns_input()

    def set_clipboard(self, enabled, *, local=False, files=True, auto=False):
        if local:
            self.local_clipboard = enabled
            self.local_files, self.auto_download = files, auto and files
        else:
            self.remote_clipboard = enabled
            self.remote_files = files
        if not enabled and self.text_pending and self.text_pending.op != 'input':
            clipboard_text.finish(self, self.text_pending.nonce, 'disabled')
        if not enabled:
            self.remote_selection.clear()
        if not enabled or not self.local_files or not self.remote_files:
            self.files.cancel()
        self.refresh_control()

    def clipboard_notice(self, message):
        def hide():
            self.clipboard_timer = None
            self.clipboard_note.hide()
            return False

        if self.clipboard_timer:
            GLib.source_remove(self.clipboard_timer)
        self.clipboard_note.set_text(message)
        self.clipboard_note.show()
        self.clipboard_timer = GLib.timeout_add(2600, hide)

    def transfer_clipboard(self, op):
        self.control_menu.popdown()
        if self.closed or not self.enabled or self.input_stalled or not self.owns_input():
            return
        if op in ('push', 'paste', 'remote') and not self.keyboard_ready():
            return
        # A remote-only paste is a key chord, not a clipboard transfer.
        # Decide before asking GTK for file URIs or text on this machine.
        copying = self.text_pending and self.text_pending.op == 'copy'
        if op == 'remote' or (op == 'paste' and (copying or self.remote_selection.current(self))):
            if not copying and self.remote_selection.uncertain:
                if op != 'remote':
                    self.clipboard_notice('未确认远端复制，请在输入菜单选择粘贴来源')
                    return
                self.remote_selection.uncertain = False
            clipboard_text.paste_remote(self)
            return
        if not self.local_clipboard or self.remote_clipboard is False:
            return
        if op == 'copy':
            # Mark the intent before dispatch. A rejection or a timeout cannot
            # turn the next paste into an upload of an older local selection.
            self.remote_selection.remember(self, uncertain=True)
        if self.files.running:
            self.clipboard_notice('请等待当前文件传输完成或取消')
            return
        if op == 'copy':
            self.files.clear_copy()

        def notify(reply):
            if (self.closed or op == 'copy' or
                    (op == 'paste' and (reply.get('accepted') or reply.get('error') == 'stale_frame'))):
                return
            success = '已取回远端剪贴板文字' if op == 'pull' else '已向远端发送粘贴快捷键'
            message = {'invalid_text': '剪贴板没有可传输的短文本',
                       'stale_frame': '焦点或画面已变化，操作已取消'}.get(reply.get('error'))
            self.clipboard_notice(message or reply.get('message', success))

        reply = clipboard_text.send(self, {'op': op}, interactive=True)
        if isinstance(reply, Future):
            reply.add_done_callback(lambda result: notify(result.result()))
        else:
            notify(reply)

    def leave_image(self, *_):
        if not self.mouse_gate.buttons:
            active = self.mouse_gate.active
            self.mouse_gate = MouseGate()
            if active:
                self.refresh_control()
        return False

    def local_menu(self, panel):
        self.menus.append(panel)
        panel.connect('show', self.release)
        # Popovers handle Esc before it reaches GtkWindow. Keep its repeats
        # local even when the first press has already dismissed the popover.
        panel.connect('key-press-event', self.key, True)
        panel.connect('key-release-event', self.key, False)
        panel.connect('closed', lambda *_: self.area.grab_focus() if not self.closed else None)

    def screen_popup(self, *_):
        if self.screens.props.popup_shown:
            self.release()
        else:
            self.keyboard.local_key(self.screens, Gtk.get_current_event())

    def editing_local(self):
        return (self.screens.props.popup_shown or self.picture_menu.virtual.dialog is not None or
                any(p.get_visible() for p in self.menus))

    def reset_input(self, keep_ctrl=False):
        self.mouse_gate = MouseGate()
        self.keys_down.clear()
        self.keyboard.reset(keep_ctrl)
        clipboard_text.cancel_interactive(self)
        self.refresh_control()

    def release(self, *_):
        self.reset_input()
        self.send('release')
        return False

    def close(self, *_, message='远程会话已结束'):
        if self.closed:
            return True
        self.closed = True
        self.remote_selection.clear()
        self.files.close()
        self.dispatcher.destroy()
        if self.clipboard_timer:
            GLib.source_remove(self.clipboard_timer)
        if self.text_pending:
            clipboard_text.finish(self, self.text_pending.nonce, 'failed')
        self.enabled = False
        while not self.input.empty():
            try:
                self.input.get_nowait()
            except queue.Empty:
                break
        self.input.put_nowait(dict(t='stop'))
        self.stop_video()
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

    def send_key(self, scan, down):
        if down:
            self.keys_down.add(scan)
        else:
            self.keys_down.discard(scan)
        self.send('key', epoch=self.epoch, id=self.target, scan=scan, down=down)

    def key(self, widget, event, down):
        return self.keyboard.handle(event, down)

    def mouse(self, widget, event):
        if self.editing_local() or not self.enabled or self.input_stalled or not self.layout:
            return False
        if event.type == Gdk.EventType.SCROLL and self.keyboard.zoom_wheel(event):
            return True
        if event.type == Gdk.EventType.MOTION_NOTIFY:
            if not self.window.is_active() and not self.mouse_gate.buttons:
                self.leave_image()
                return True
            self.display.motion()
            gate = self.mouse_gate
            if gate.drag_origin and (abs(event.x - gate.drag_origin[0]) >= 5 or
                                     abs(event.y - gate.drag_origin[1]) >= 5):
                gate.drag_moved = True
        left, top, w, h = self.layout
        x, y = int(event.x)-left, int(event.y)-top
        self.apply_shape(x,y)
        down = event.type == Gdk.EventType.BUTTON_PRESS
        if down:
            clipboard_text.cancel_interactive(self)
        if not (0 <= x < w and 0 <= y < h and
                0 <= event.x < self.area.get_allocated_width() and
                0 <= event.y < self.area.get_allocated_height()):
            if event.type == Gdk.EventType.BUTTON_RELEASE and self.mouse_gate.buttons:
                if not self.files.drag_out(event):
                    self.release()
            self.leave_image()
            return True
        if not self.view:
            w //= 2
            screen = 1 + int(x >= w)
            if screen != self.target:
                self.leave_image()
                if down and event.button == 1:
                    self.reset_input()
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
        gate = self.mouse_gate
        if not self.owns_input():
            if button == 1 and down and self.request_control('claim'):
                gate.claiming = True
            if gate.claiming:
                gate.parked = (int(event.x), int(event.y))
            return True
        active = gate.active
        if not button:
            if not gate.move(int(event.x), int(event.y), time.monotonic_ns() // 1_000_000, self.mouse_delay):
                return True
        elif button <= 3:
            if down:
                if self.needs_target_click:
                    self.needs_target_click = False
                    self.refresh_control()
                self.area.grab_focus()
                gate.buttons.add(button)
                gate.drag_moved = False
                gate.drag_origin = (event.x, event.y) if gate.buttons == {1} else None
                gate.active = True
                gate.parked = None
            elif button in gate.buttons:
                gate.buttons.remove(button)
                gate.drag_moved = False
                gate.drag_origin = None
            else:
                return True
        elif not gate.active or not self.window.is_active():
            # Ignore the entire wheel gesture, including an unused Ctrl.
            self.keyboard.skip_wheel()
            return True
        if gate.active != active:
            self.refresh_control()
        if button and down:
            self.keyboard.flush()
        self.sequence += 1
        self.hide_cursor()
        self.cursor_after = time.monotonic() + 0.3
        self.send('mouse', epoch=self.epoch, id=self.target, button=button, down=down,
                  x=min(65535,x*65535//max(1,w-1)), y=y*65535//max(1,h-1), seq=self.sequence)
        return True

    def remember_settings(self):
        settings = dict(quality=self.quality.get_active_id(), fps=self.prefer_rate,
                        native=self.prefer_native)
        if self.mouse_delay != 300:
            settings['mouse_delay'] = self.mouse_delay
        if not self.display.shortcuts.get_active():
            settings['zoom_shortcuts'] = False
        if self.display.zoom:
            settings['zoom_permille'] = self.display.zoom
        if self.display.sharpness != 2:
            settings['sharpness'] = self.display.sharpness
        self.window_state.remember_video(self.profile_key, settings)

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
            self.prefer_native = self.native_video.get_active_id() == 'native'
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
            hint = ''
        self.syncing_controls = True
        try:
            for rate, button in self.frame_rate.buttons.items():
                button.set_sensitive(int(rate) in rates)
            self.frame_rate.set_active_id(str(max(rates[0], min(rates[-1], self.prefer_rate))))
            native = self.view and self.video_modes and self.prefer_native
            self.native_video.set_active_id('native' if native else '1080p')
        finally:
            self.syncing_controls = False
        self.quality.set_sensitive(enabled)
        self.native_video.set_sensitive(enabled and self.video_modes and self.view != 0)
        self.frame_rate.set_sensitive(enabled and len(rates) > 1)
        self.reset_video.set_sensitive(enabled)
        self.video_hint.set_text(hint)
        self.video_hint.set_visible(bool(hint))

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
        self.stop_video()
        self.set_shape()
        self.hide_cursor()
        self.set_options_enabled(False)
        quality = self.quality.get_active_id()
        fps = int(self.frame_rate.get_active_id())
        native = self.native_video.get_active_id() == 'native'
        self.remember_settings()
        self.send('view', id=self.view, quality='high' if quality=='auto' else quality,
                  video=dict(native=native, fps60=fps==60, picture=dict(fps=fps,auto=quality=='auto')))

    def event(self, m):
        kind = m['t']
        if kind == 'access_once':
            self.app.remote_hint.set_text('对方仅允许本次控制，未绑定')
        elif kind == 'file_unavailable':
            self.files.supported = self.files.positioned = False
            self.files.clear_copy()
        elif kind == 'text_capability':
            self.driver_page = m.get('driver_page', '')
            self.text_supported = m['supported']
            self.files.supported = m.get('files', False)
            self.files.positioned = m.get('file_drops', False)
            self.video_modes = m.get('video_modes',False)
            self.picture_controls = m.get('picture_controls',False)
            if not m.get('input_control') and not self.watch:
                self.control['mode'] = 'owner'
            self.refresh_control()
            self.set_options_enabled(False)
        elif kind == 'input_state' and not self.watch:
            updated = m['status']
            claimed = self.mouse_gate.claiming and updated['mode'] == 'owner'
            parked = self.mouse_gate.parked
            if updated != self.control:
                self.remote_selection.clear()
                clipboard_text.invalidate_pending(self)
                self.control = updated
                if not self.owns_input():
                    self.picture_menu.virtual_state(None)
                self.reset_input()
                self.mouse_gate.active = claimed
                if claimed:
                    self.mouse_gate.parked = parked
                self.refresh_control()
                self.apply_shape()
        elif kind == 'virtual_state' and not self.watch and self.enabled and m['epoch'] == self.epoch:
            self.picture_menu.virtual_state(m if self.owns_input() else None)
        elif (kind == 'virtual_driver_result' and not self.watch and self.enabled
              and m['epoch'] == self.epoch and self.owns_input()):
            self.picture_menu.virtual.driver_result(m['result'])
        elif kind == 'clipboard_state' and not self.watch:
            self.set_clipboard(m['enabled'], files=m.get('files', True))
        elif kind == 'file_panel' and not self.watch:
            panel = m['panel']
            if panel.get('offered'):
                scope = panel['scope']
                if (not self.text_pending or self.text_pending.op != 'copy'
                        or self.text_pending.nonce != scope['token'] or not self.text_pending.current(self)
                        or not self.files.valid()):
                    self.send('file_release', scope=scope)
                    return
                clipboard_text.finish(self, scope['token'], 'ok', files=panel)
                if self.files.copy_token != scope['token']:
                    return
            elif panel['mode'] == 'copy' and self.text_pending and not panel['running']:
                clipboard_text.finish(self, panel['scope']['token'], 'failed')
            self.files.show(panel)
            if panel.get('offered') and self.auto_download:
                self.files.save()
        elif kind == 'text_result':
            if (self.text_pending and not self.text_pending.interactive and
                    self.text_pending.op == 'pull' and m['status'] == 'ok'):
                # Handle queued X11 owner changes before committing a CLI pull.
                GLib.idle_add(clipboard_text.finish, self, m['request'], m['status'], m['value'])
            else:
                clipboard_text.finish(self, m['request'], m['status'], m['value'])
        elif kind == 'audio_state':
            self.audio.update(m)
        elif kind == 'desktop_pending':
            self.set_clipboard(False)
            self.picture_menu.virtual_state(None)
            if self.switching or m['epoch'] <= self.epoch:
                raise ValueError()
            self.reset_input()
            self.epoch = m['epoch']
            self.enabled = self.received = self.hevc = False
            self.busy = self.switching = True
            self.virtual_focus = None
            self.last = time.monotonic()
            self.generation = time.monotonic_ns()
            self.screens.set_sensitive(False)
            self.set_options_enabled(False)
            self.screens.remove_all()
            self.hide_cursor()
            self.stop_video()
            self.set_shape()
            if self.text_pending:
                clipboard_text.finish(self, self.text_pending.nonce, 'failed')
            self.label.set_text('正在更新远端桌面…')
        elif kind == 'virtual_focus' and not self.watch and self.switching and m['epoch'] == self.epoch:
            self.virtual_focus = m['display']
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
            target = next((d for d in m['list'] if d['id'] == self.virtual_focus), primary)
            self.virtual_focus = None
            self.screens.set_active_id(str(target['id']))
        elif kind == 'ready':
            if self.view != m['id'] or m['epoch'] <= self.epoch:
                return
            clipboard_text.invalidate_pending(self)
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
            self.stop_video()
            self.w, self.h, self.epoch = m['w'], m['h'], m['epoch']
            self.last = time.monotonic()
            self.hevc = m.get('hevc',False)
            limits = m.get('video') or {}
            self.target_fps = limits.get('fps')
            self.target_mbps = limits.get('mbps')
            self.sample_start = time.monotonic()
            self.frames = self.fps = self.kbps = self.video_bytes = self.skipped_output = 0
            self.convert_total = self.convert_ms = 0.
            self.extended = self.view != 0 and (self.w > 1920 or self.h > 1080 or limits.get('fps') == 60)
            self.target_info = ' · '+self.levels[self.effective_quality]
            if limits:
                self.target_info+=f" · {limits['fps']} fps / {limits['mbps']} Mbps"
            codec = 'h265' if self.hevc else 'h264'
            decoder_name = self.hevc_decoder if self.hevc else self.decoder
            self.pipeline = self.gst.parse_launch(
                'appsrc name=source is-live=true format=time do-timestamp=true block=false '
                f'caps=video/x-{codec},stream-format=byte-stream,alignment=au ! {codec}parse ! ' +
                decoder_name + ' ! appsink name=sink sync=false emit-signals=true '
                'enable-last-sample=false max-buffers=1 drop=true')
            self.source = self.pipeline.get_by_name('source')
            self.sink = self.pipeline.get_by_name('sink')
            self.renderer = video_output.Renderer(self.gst, (self.w, self.h), self.display.viewport(),
                                                  self.dispatcher.wake)
            self.sink.connect('new-sample', self.renderer.submit)
            self.pipeline.set_state(self.gst.State.PLAYING)
        elif kind == 'selected' and self.received and m['epoch'] >= self.epoch:
            if self.epoch != m['epoch'] or self.target != m['id']:
                # The host released the old target. Never send its remaining
                # key-ups or repeats tagged with the newly confirmed epoch.
                clipboard_text.invalidate_pending(self)
                self.reset_input()
                self.hide_cursor()
                self.set_shape()
            if self.target and self.target != m['id']:
                self.remote_selection.clear()
                self.needs_target_click = True
            self.target, self.epoch = m['id'], m['epoch']
            self.busy = False
            self.enabled = True
            self.refresh_control()
            codec = 'H.265' if self.hevc else 'H.264'
            target = f'  ·  控制屏幕 {self.target}' if self.view == 0 else ''
            self.label.set_text(f'{self.w} × {self.h}  ·  {codec}{self.target_info}{target}')
            self.refresh_stats()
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
        if self.shape and self.enabled and self.owns_input() and self.layout and self.shape_id == self.target:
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
        # Intersect both the source image and the visible viewport. A
        # panned desktop can have a negative origin on either axis.
        xmin, ymin = max(0, left), max(0, top)
        xmax = min(left + w, self.area.get_allocated_width())
        ymax = min(top + h, self.area.get_allocated_height())
        x, y = x + left, y + top
        image = self.shape_image if self.shape_id == screen else None
        if image:
            x, y = x - self.hotspot[0], y - self.hotspot[1]
            sx, sy = max(0, xmin - x), max(0, ymin - y)
            cw, ch = min(image.get_width(), xmax - x) - sx, min(image.get_height(), ymax - y) - sy
            if cw <= 0 or ch <= 0:
                self.cursor.hide()
                return
            self.cursor.set_from_pixbuf(image.new_subpixbuf(sx, sy, cw, ch))
        else:
            if not (xmin <= x < xmax and ymin <= y < ymax):
                self.cursor.hide()
                return
            self.cursor.set_from_icon_name('input-mouse-symbolic', Gtk.IconSize.MENU)
            x, y = min(x, xmax - 16), min(y, ymax - 16)
        self.cursor.set_margin_start(max(xmin, x))
        self.cursor.set_margin_top(max(ymin, y))
        self.cursor.show()

    def refresh_stats(self):
        if not self.pipeline:
            self.video_target.set_text('等待画面…')
            self.video_stats.set_text('')
            return
        target = (f'{self.target_fps} fps · {self.target_mbps} Mbps'
                  if self.target_fps else '对端未提供帧率和码率')
        actual = (f'{self.fps} fps · {self.kbps/1000:.1f} Mbps'
                  if self.fps or self.kbps else '等待统计…')
        rtt = '' if self.rtt is None else f' · {self.rtt} ms'
        level = self.levels[self.effective_quality]
        self.video_target.set_text(f'协商目标  {level} · {target}')
        self.video_stats.set_text(f'实测  {self.w} × {self.h} · {actual}{rtt}')

    def stop_video(self):
        if self.renderer:
            self.renderer.close()
            self.renderer = None
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
            self.pipeline = self.source = self.sink = None
        self.picture = self.frame = self.layout = None
        self.target_fps = self.target_mbps = None
        self.refresh_stats()
        self.render_sequence = 0
        self.display.current = None
        self.image.clear()

    def resize(self, *_):
        if self.renderer and not self.closed:
            self.renderer.resize(self.display.viewport())

    def paint(self):
        if self.picture_scale > 1:
            surface = Gdk.cairo_surface_create_from_pixbuf(self.picture, self.picture_scale,
                                                          self.area.get_window())
            self.image.set_from_surface(surface)
        else:
            self.image.set_from_pixbuf(self.picture)
        self.move_cursor()

    def display_frame(self):
        result = self.renderer.take()
        if result is None:
            return
        sequence, self.frame, self.picture, view, elapsed = result
        self.picture_scale = view.scale
        if self.layout != view.layout:
            self.layout = view.layout
            self.apply_shape()
        self.paint()
        if sequence != self.render_sequence:
            self.skipped_output += max(0, sequence - self.render_sequence - 1)
            self.render_sequence = sequence
            self.convert_total += elapsed
            self.frames += 1
            self.last = time.monotonic()
            if self.input_stalled:
                self.input_stalled = False
                self.refresh_control()
            if not self.received:
                self.received = True
                self.send('ack',epoch=self.epoch)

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
                    via = '中继 · ' if self.relayed else ''
                    self.window.set_title('mini-remote · '+('仅观看 · ' if self.watch else '')+(sid+' · ' if sid else '')+via+self.ip)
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
                self.display_frame()
                if self.enabled and not self.input_stalled and time.monotonic() - self.last >= 1:
                    self.input_stalled = True
                    self.release()
                if time.monotonic()-self.last > (2 if self.hevc or self.extended else 5):
                    raise RuntimeError()
            elif time.monotonic()-self.last > (45 if self.switching else 8 if self.busy else 90):
                raise TimeoutError()
            now = time.monotonic()
            if now >= getattr(self, 'next_paste_hint', 0):
                self.next_paste_hint = now + .2
                self.refresh_paste_hint()
            elapsed = now - self.sample_start
            if elapsed >= 1:
                self.fps = round(self.frames / elapsed)
                self.kbps = round(self.video_bytes * .008 / elapsed)
                self.convert_ms = round(self.convert_total * 1000 / self.frames, 3) if self.frames else None
                self.convert_total = 0.
                self.video_bytes = 0
                self.refresh_stats()
                if self.app.viewer is self and self.rtt is not None:
                    self.app.session_info.set_text(f'{self.frames / elapsed:.0f} FPS · {self.rtt} ms')
                self.frames = 0
                self.sample_start = now
        except (GLib.Error,RuntimeError,ValueError,KeyError,TypeError,TimeoutError):
            if self.hevc or self.extended:
                was_hevc = self.hevc
                self.hevc = self.extended = self.enabled = self.received = False
                self.busy = True
                self.stop_video()
                self.last = time.monotonic()
                self.release()
                self.send('fallback', epoch=self.epoch)
                self.label.set_text('正在切换到 H.264…' if was_hevc else '正在降低视频规格…')
                return True
            self.close(message='连接超时或无法播放画面，请检查网络和 GStreamer 解码器')
            return False
        return True
