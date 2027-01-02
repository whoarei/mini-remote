#!/bin/sh
# The legacy GTK compatibility tests use fixtures. Real listeners run only inside
# test-access.sh's new network namespace with a dummy interface.
set -eu
cd "$(dirname "$0")/.."
export GDK_BACKEND=x11 NO_AT_BRIDGE=1 GSETTINGS_BACKEND=memory PYTHONDONTWRITEBYTECODE=1
/usr/bin/python3 -B build/test-login.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-session.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-linux-display.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-virtual-display.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-cursor.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-audio-ui.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-clipboard.py
dbus-run-session -- xvfb-run -a /usr/bin/python3 -B build/test-viewer-keyboard.py
if [ "${1:-}" != --ui-only ]; then
    export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/mini-remote/acceptance}"
    timeout 300 sh build/test-access.sh
fi
