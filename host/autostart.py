"""XDG autostart defaults to the packaged system entry; no root rights in the GUI."""
import os
from pathlib import Path
from tempfile import NamedTemporaryFile
from gi.repository import GLib

ENTRY = 'Desktop Entry'
FILE = 'mini-remote.desktop'


def override():
    return Path(GLib.get_user_config_dir()) / 'autostart' / FILE


def load():
    entry = GLib.KeyFile()
    path = override()
    if path.is_file():
        entry.load_from_file(str(path), GLib.KeyFileFlags.KEEP_COMMENTS)
    return entry


def enabled():
    # Keep an opt-out from the pre-rename package until the user sets a
    # preference under the new name. Never execute an old desktop entry.
    previous = override().with_name('ans-remote.desktop')
    if not override().exists() and previous.is_file():
        legacy = GLib.KeyFile()
        legacy.load_from_file(str(previous), GLib.KeyFileFlags.NONE)
        return is_enabled(legacy)
    return is_enabled(load())


def is_enabled(entry):
    if not entry.has_group(ENTRY):
        return True
    keys = entry.get_keys(ENTRY)[0]
    return not ('Hidden' in keys and entry.get_boolean(ENTRY, 'Hidden')) and (
        'X-GNOME-Autostart-enabled' not in keys or
        entry.get_boolean(ENTRY, 'X-GNOME-Autostart-enabled'))


def save(value):
    path = override()
    if value and not path.exists() and enabled():
        return
    entry = load()
    if not path.exists():
        entry.set_string(ENTRY, 'Type', 'Application')
        entry.set_string(ENTRY, 'Name', 'mini-remote')
        entry.set_string(ENTRY, 'Exec', '/usr/lib/mini-remote/mini-remote.py --tray')
        entry.set_string(ENTRY, 'TryExec', '/usr/lib/mini-remote/mini-remote.py')
        entry.set_string(ENTRY, 'Icon', 'mini-remote')
    entry.set_boolean(ENTRY, 'Hidden', not value)
    entry.set_boolean(ENTRY, 'X-GNOME-Autostart-enabled', value)
    path.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(mode='w', encoding='utf-8', dir=path.parent,
                            prefix='.mini-remote-', delete=False) as tmp:
        tmp.write(entry.to_data()[0])
    try:
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)
