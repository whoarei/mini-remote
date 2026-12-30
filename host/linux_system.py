"""Small read-only Linux adapters for the unprivileged access router.

DynamicUser services cannot rely on the system bus or on a persistent
passwd entry. sd-login reads the same seat state without connecting to a
user bus, acquiring X authority or requiring access to a home directory.
"""
from ctypes import (CDLL, POINTER, Structure, byref, c_char_p, c_int, c_uint,
                    c_ubyte, c_ushort, c_void_p, get_errno)
import os
import socket


class _Address(Structure):
    _fields_ = [('family', c_ushort), ('port', c_ushort), ('ipv4', c_ubyte * 4)]


class _Interface(Structure):
    pass


# Only read the common prefix and the AF_INET address. Keep all aliases.
_Interface._fields_ = [('next', POINTER(_Interface)), ('name', c_char_p),
                       ('flags', c_uint), ('address', POINTER(_Address))]

_libc = CDLL(None, use_errno=True)
_libc.getifaddrs.argtypes = [POINTER(POINTER(_Interface))]
_libc.getifaddrs.restype = c_int
_libc.freeifaddrs.argtypes = [POINTER(_Interface)]
_libc.freeifaddrs.restype = None


def ipv4_interfaces():
    """One local snapshot. No process launch or parsing of command output."""
    first = POINTER(_Interface)()
    if _libc.getifaddrs(byref(first)) != 0:
        code = get_errno()
        raise OSError(code, os.strerror(code))
    addresses = []
    try:
        node = first
        while node:
            item = node.contents
            if (item.flags & 1 and item.address  # IFF_UP
                    and item.address.contents.family == socket.AF_INET):
                addresses.append((os.fsdecode(item.name), socket.inet_ntoa(bytes(item.address.contents.ipv4))))
            node = item.next
    finally:
        _libc.freeifaddrs(first)
    return addresses


class DesktopSeat:
    def __init__(self):
        lib = CDLL('libsystemd.so.0')
        self.free = CDLL(None).free
        self.free.argtypes = [c_void_p]
        self.free.restype = None

        def bind(function, *args):
            function.argtypes = [c_char_p, *args]
            function.restype = c_int
            return function

        self.seat = bind(lib.sd_seat_get_active, POINTER(c_char_p), POINTER(c_uint))
        self.remote = bind(lib.sd_session_is_remote)
        self.state = bind(lib.sd_session_get_state, POINTER(c_char_p))
        self.kind = bind(lib.sd_session_get_type, POINTER(c_char_p))
        self.role = bind(lib.sd_session_get_class, POINTER(c_char_p))

    def _string(self, function, name, *args):
        value = c_char_p()
        try:
            if function(name, byref(value), *args) >= 0:
                return value.value
        finally:
            self.free(value)

    def active(self, owner):
        uid = c_uint()
        sid = self._string(self.seat, b'seat0', byref(uid))
        if (sid and owner and uid.value == owner and self.remote(sid) == 0
                and self._string(self.role, sid) == b'user'
                and self._string(self.kind, sid) == b'x11'
                and self._string(self.state, sid) == b'active'):
            return sid.decode('ascii')
        return None
