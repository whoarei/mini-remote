#!/bin/sh
set -eu
# Run from project staging root with RTC_PREFIX, RK_HEADERS, RK_LIBS and OUT set.
: "${RTC_PREFIX:?}" "${RK_HEADERS:?}" "${RK_LIBS:?}" "${OUT:?}" "${HOST_LIB:?}"
cxx=${CXX:-g++}
pkg="$OUT/stage"
bin="$pkg/usr/lib/mini-remote"
unit="$pkg/lib/systemd/system"
mkdir -p "$bin" "$unit" "$pkg/DEBIAN" "$pkg/usr/share/applications"
mkdir -p "$pkg/usr/bin"
"$cxx" -O2 -s native/cli_main.cpp "$(dirname "$HOST_LIB")/libmrctl.a" -ldl -lm -lpthread -o "$pkg/usr/bin/mrctl"
"$cxx" -std=c++20 -O2 -s -I"$RTC_PREFIX/include" native/transport.cpp native/linux_audio.cpp native/host_main.cpp "$HOST_LIB" \
  -L"$RTC_PREFIX/lib" -ldatachannel .cache/tauri-arm64/libsqlite3.so -Wl,-rpath,'$ORIGIN' -ldl -lm -lpthread -o "$bin/mini-host"
"$cxx" -std=c++20 -O2 -s -I"$RK_HEADERS/rga" -I"$RK_HEADERS/rockchip" -I/usr/include/libdrm native/rk_capture.cpp \
  -L"$RK_LIBS" -l:librockchip_mpp.so.1 -l:librga.so.2 -ldrm -ldl -o "$bin/mini-capture"
install -m 755 "$RTC_PREFIX/lib/libdatachannel.so.0.25" "$bin/"
install -m 755 .cache/tauri-arm64/mini-remote "$bin/mini-remote"
install -m 755 host/mini-remote.py host/install-update host/login_service.py "$bin/"
install -m 644 host/desktop_bridge.py host/service_router.py host/resident.py host/login_status.py host/user_store.py host/window_state.py "$bin/"
install -m 644 host/clipboard_text.py host/autostart.py host/remote_view.py host/picture_menu.py host/display_menu.py host/video_output.py host/viewer_commands.py host/session_bar.py host/updates.py "$bin/"
install -m 644 host/mini-remote.svg "$bin/"
install -Dm644 host/mini-remote.svg "$pkg/usr/share/icons/hicolor/scalable/apps/mini-remote.svg"
sed 's/#225de9/#06865f/' host/mini-remote.svg > "$pkg/usr/share/icons/hicolor/scalable/apps/mini-remote-live.svg"
install -Dm644 build/deb/mini-autostart.desktop "$pkg/etc/xdg/autostart/mini-remote.desktop"
install -Dm644 build/deb/mini-remote-desktop.user "$pkg/usr/lib/systemd/user/mini-remote-desktop.service"
install -Dm644 build/deb/mini-remote-desktop.desktop "$pkg/etc/xdg/autostart/mini-remote-desktop.desktop"
install -m 644 build/deb/mini-remote.desktop "$pkg/usr/share/applications/"
install -m 644 build/deb/*.service build/deb/*.socket "$unit/"
install -m 644 build/deb/control "$pkg/DEBIAN/"
install -m 755 build/deb/postinst build/deb/prerm build/deb/postrm "$pkg/DEBIAN/"
doc="$pkg/usr/share/doc/mini-remote"
mkdir -p "$doc"
install -m 644 dist/mini-remote-help.html "$doc/help.html"
install -m 644 .cache/libdatachannel-v0.25.0-windows-x64/LICENSE "$doc/copyright"
install -m 644 .cache/libdatachannel-v0.25.0-windows-x64/share/licenses/*.txt "$doc/"
version=$(awk '/^Version:/ {print $2}' build/deb/control)
printf '%s\n' "$version" > "$bin/VERSION"
dpkg-deb --root-owner-group -Zgzip -z3 --build "$pkg" "$OUT/mini-remote_${version}_arm64.deb"
