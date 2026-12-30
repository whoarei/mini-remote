#!/bin/bash
# Run inside a disposable Debian/Ubuntu container. Install only the release
# first, so test-only dependencies cannot hide packaging errors.
set -euo pipefail
[[ -f /.dockerenv && $EUID == 0 && -d /src/build/linux ]]
export DEBIAN_FRONTEND=noninteractive
arch=$(dpkg --print-architecture)
deb=/src/dist/mini-remote_$(awk '/^Version:/ {print $2}' /src/build/deb/control)_$arch.deb
[[ $(dpkg-deb -f "$deb" Architecture) == "$arch" ]]
if [[ ${1:-} != --installed ]]; then
    apt-get -o Acquire::Retries=3 update -qq
    apt-get -o Acquire::Retries=3 install --no-install-recommends -y -qq "$deb"
fi
app=/usr/lib/mini-remote
test -f "$app/x11_capture.py"
test -f "$app/linux_system.py"
if [[ $arch = amd64 ]]; then
    test ! -e "$app/mini-capture"
    test ! -e /lib/systemd/system/mini-remote.socket
else
    test -x "$app/mini-capture"
fi
for f in "$app"/{mini-host,mini-remote,libdatachannel.so.0.25} /usr/bin/mrctl; do
    ldd "$f" > /tmp/mini-libs
    if grep -E 'not found|rockchip|librga' /tmp/mini-libs; then exit 1; fi
done
cd "$app"
python3 -IB - <<'PY'
import gi, json, subprocess, sys
sys.path.insert(0, '/usr/lib/mini-remote')
from x11_capture import Gst
import desktop_bridge, linux_system, updates
linux_system.DesktopSeat()
assert ('lo', '127.0.0.1') in linux_system.ipv4_interfaces()
assert updates.ARCH == subprocess.check_output(['dpkg','--print-architecture'],text=True).strip()
Gst.init(None)
for name in ['ximagesrc', 'x264enc', 'avdec_h264', 'appsink', 'videoconvert', 'videoscale']:
    assert Gst.ElementFactory.find(name), name
print('Native DEB dependencies, GStreamer and Python workers OK', updates.ARCH)
PY
./mini-host --local-desktop > /tmp/mini-desktop
mrctl --help > /dev/null
if [[ ${1:-} != --installed ]]; then
    apt-get -o Acquire::Retries=3 install --no-install-recommends -y -qq xvfb xauth dbus-daemon
fi
export HOME=/tmp GDK_BACKEND=x11 NO_AT_BRIDGE=1 GSETTINGS_BACKEND=memory
runuser -u nobody --preserve-environment -- dbus-run-session -- xvfb-run -a \
    -s '-screen 0 1024x768x24 -nolisten tcp' python3 -IB /src/build/linux/test-x11.py --installed
echo "DEB checks passed on $arch"
