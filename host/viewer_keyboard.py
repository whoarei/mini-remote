"""Physical keys in the GTK viewer. Keep the same per-press rules as viewer_keyboard.inc."""
from gi.repository import Gdk, Gtk
import clipboard_text

EXTENDED = dict(zip((96, 97, 98, 99, 100, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111, 125, 126, 127),
                    (0x11c, 0x11d, 0x135, 0x137, 0x138, 0x147, 0x148, 0x149, 0x14b, 0x14d,
                     0x14f, 0x150, 0x151, 0x152, 0x153, 0x15b, 0x15c, 0x15d)))
HARDWARE = {scan: code + 8 for code, scan in EXTENDED.items()}
CTRL = Gdk.ModifierType.CONTROL_MASK
ALT = Gdk.ModifierType.MOD1_MASK
SHIFT = Gdk.ModifierType.SHIFT_MASK
SUPER = Gdk.ModifierType.MOD4_MASK
MODIFIERS = {29: CTRL, 0x11d: CTRL, 56: ALT, 0x138: ALT,
             42: SHIFT, 54: SHIFT, 0x15b: SUPER, 0x15c: SUPER}
MASK = CTRL | ALT | SHIFT | SUPER
ZOOM = {Gdk.KEY_0: 0, Gdk.KEY_KP_0: 0, Gdk.KEY_1: 1000, Gdk.KEY_KP_1: 1000}


def scan_code(hardware):
    code = hardware - 8
    return code if 1 <= code <= 83 or 86 <= code <= 88 else EXTENDED.get(code)


class Keyboard:
    def __init__(self, viewer):
        self.viewer = viewer
        # In press order. Pending modifiers still count as a tap on release.
        # Used modifiers can join the next chord, but no longer count as taps.
        self.held = {}

    def reset(self, keep_ctrl=False):
        for scan, route in self.held.items():
            keep = keep_ctrl and MODIFIERS.get(scan) == CTRL and route != 'local'
            self.held[scan] = 'used' if keep else 'local'

    def local_key(self, widget, event):
        # Native combo menus and modal dialogs own the first press of Esc.
        if event and event.type in (Gdk.EventType.KEY_PRESS, Gdk.EventType.KEY_RELEASE):
            scan = scan_code(event.hardware_keycode)
            if scan and event.type == Gdk.EventType.KEY_PRESS:
                self.held[scan] = 'local'
            elif scan:
                self.held.pop(scan, None)
        return False

    def watch_dialog(self, dialog):
        dialog.connect('key-press-event', self.local_key)
        dialog.connect('key-release-event', self.local_key)

    def focus_in(self, *_):
        # A key released in another app produces no GTK release here. On
        # regaining focus, reconcile only keys this window had already seen.
        self.viewer.refresh_control()
        if not self.held:
            return False
        import ctypes as c
        from gi.repository import GdkX11
        if not isinstance(self.viewer.window.get_display(), GdkX11.X11Display):
            self.held.clear()
            return False
        gdk = c.CDLL('libgdk-3.so.0')
        gdk.gdk_x11_get_default_xdisplay.restype = c.c_void_p
        query = c.CDLL('libX11.so.6').XQueryKeymap
        query.argtypes = [c.c_void_p, c.POINTER(c.c_ubyte)]
        bits = (c.c_ubyte * 32)()
        query(gdk.gdk_x11_get_default_xdisplay(), bits)
        for scan in list(self.held):
            code = HARDWARE.get(scan, scan + 8)
            if not bits[code // 8] & (1 << (code % 8)):
                del self.held[scan]
        return False

    def held_modifiers(self):
        mask = 0
        for scan, route in self.held.items():
            if route != 'local':
                mask |= MODIFIERS.get(scan, 0)
        return mask

    def modifiers(self, event):
        # GDK can report both a physical and a virtual modifier for one key.
        state = getattr(event, 'state', 0)
        mask = state & MASK
        if state & (Gdk.ModifierType.SUPER_MASK | Gdk.ModifierType.HYPER_MASK):
            mask |= SUPER
        if state & Gdk.ModifierType.MOD5_MASK:
            mask |= ALT  # AltGr on layouts with a third level.
        return mask | self.held_modifiers()

    def flush(self):
        v = self.viewer
        if not v.keyboard_ready() or v.editing_local():
            return
        for code, route in self.held.items():
            if route in ('pending', 'used'):
                v.send_key(code, True)
                self.held[code] = 'remote'

    def skip_wheel(self):
        for code, route in self.held.items():
            if route == 'pending':
                self.held[code] = 'used'

    def local_zoom(self):
        v = self.viewer
        if v.keys_down or v.mouse_gate.buttons:
            v.send('release')
        v.reset_input(keep_ctrl=True)

    def zoom_wheel(self, event):
        v = self.viewer
        if (not v.display.shortcuts.get_active() or self.modifiers(event) != CTRL or
                not v.window.is_active() or
                event.direction not in (Gdk.ScrollDirection.UP, Gdk.ScrollDirection.DOWN)):
            return False
        self.local_zoom()
        v.display.step(1 if event.direction == Gdk.ScrollDirection.UP else -1, (event.x, event.y))
        return True

    def handle(self, event, down):
        v = self.viewer
        local = v.editing_local()
        scan = scan_code(event.hardware_keycode)
        if not scan:
            return not local
        if not down:
            if self.held.get(scan) == 'pending':
                self.flush()
            if self.held.pop(scan, None) == 'remote':
                v.send_key(scan, False)
            return not local
        if scan in self.held:
            if (self.held[scan] == 'remote' and scan not in MODIFIERS
                    and not local and v.keyboard_ready()):
                v.send_key(scan, True)
            return not local

        mods = self.modifiers(event)
        key = event.keyval
        # Ctrl held in another window must not turn Ctrl+V into a plain V.
        missing = mods & ~(self.held_modifiers() | MODIFIERS.get(scan, 0))
        blocked = missing or any(code in MODIFIERS and route == 'local' for code, route in self.held.items())
        self.held[scan] = 'local'
        if key == Gdk.KEY_F4 and mods == ALT and not getattr(event, 'state', 0) & Gdk.ModifierType.MOD5_MASK:
            v.close()
            return True
        ctrl_only = mods == CTRL and v.keys_down <= {29, 0x11d}
        if (v.display.shortcuts.get_active() and ctrl_only and key in ZOOM and
                (not local or v.picture_menu.get_visible()) and
                not isinstance(v.window.get_focus(), Gtk.Entry)):
            self.local_zoom()
            v.display.change(ZOOM[key], v.display.sharpness)
            return True
        if local:
            return False
        if key == Gdk.KEY_F11 and not mods and not blocked:
            v.fullscreen()
            return True
        if not v.keyboard_ready() or blocked:
            return True
        if key == Gdk.KEY_Escape and not mods:
            v.mouse_gate.drag_origin = None
            if v.mouse_gate.drag_moved:
                v.send_key(scan, True)
                v.send_key(scan, False)
                v.release()
                return True
        # Keep the physical chord intact when A is still down after Ctrl+A.
        # The application can still cut/copy even if we cannot intercept it.
        if mods == CTRL and (scan == 45 or (scan == 46 and not ctrl_only)) and v.clipboard_shortcuts():
            clipboard_text.cut(v)
        if scan in (46, 47) and ctrl_only and v.clipboard_shortcuts():
            for code in (29, 0x11d):
                if code in self.held:
                    if self.held[code] == 'remote':
                        v.send_key(code, False)
                    self.held[code] = 'used'
            v.transfer_clipboard('copy' if scan == 46 else 'paste')
            return True
        if MODIFIERS.get(scan) in (CTRL, ALT) and not v.mouse_gate.buttons and not v.keys_down:
            self.held[scan] = 'pending'
        else:
            clipboard_text.cancel_interactive(v)
            self.flush()
            self.held[scan] = 'remote'
            v.send_key(scan, True)
        return True
