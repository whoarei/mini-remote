"""Drive the normal GTK session callbacks without touching the real seat."""
from unittest.mock import Mock
from gi.repository import GLib


class Desktop:
    def __init__(self, app):
        self.app = app
        self.session = dict(Active=True, LockedHint=False)
        self.desktop = dict(Locked=False)
        app.proxy = Mock()
        app.dde_session = Mock()
        app.proxy.get_cached_property.side_effect = lambda name: (
            GLib.Variant('s', 'lab-seat') if name == 'Id' else GLib.Variant('b', self.session[name]))
        app.dde_session.get_cached_property.side_effect = lambda name: GLib.Variant('b', self.desktop[name])

    def change(self, **fields):
        proxy = self.app.dde_session if 'Locked' in fields else self.app.proxy
        (self.desktop if proxy is self.app.dde_session else self.session).update(fields)
        values = {key: GLib.Variant('b', val) for key, val in fields.items()}
        self.app.session_changed(proxy, GLib.Variant('a{sv}', values), [])
