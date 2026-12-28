#!/bin/sh
# Run under unshare -Urn. Inputs: LAB_BIN (native mini-host), LAB_FRAME (one generated Annex B IDR).
set -eu
test "$(ip -o link | wc -l)" = 1
test "$(id -u)" = 0
dir=$(mktemp -d)
export HOME=$dir XDG_DATA_HOME=$dir/profile XDG_RUNTIME_DIR=$dir XDG_CONFIG_HOME=$dir NO_AT_BRIDGE=1
export MINI_CAPTURE_SOCKET=$dir/frames.sock LAB_IP=192.168.88.1 LAB_INPUT=xvfb
ip link set lo up
unshare -n sleep 50 &
ns=$!
trap 'kill "$ns" 2>/dev/null || true' EXIT
sleep .15
ip link add mr1 type veth peer name mr2
ip link set mr2 netns "$ns"
ip link set mr1 up
nsenter -t "$ns" -n ip link set lo up
nsenter -t "$ns" -n ip link set mr2 up
if [ "${LAB_ROUTED:-}" = 1 ]; then
    # Test real TCP signaling and UDP media over two routed /32 interfaces.
    test "${LAB_TAURI:-}" = 1
    export LAB_IP=100.64.10.20
    ip addr add "$LAB_IP/32" dev mr1
    nsenter -t "$ns" -n ip addr add 203.0.113.7/32 dev mr2
    ip route add 203.0.113.7/32 dev mr1
    nsenter -t "$ns" -n ip route add "$LAB_IP/32" dev mr2
else
    ip addr add "$LAB_IP/24" dev mr1
    nsenter -t "$ns" -n ip addr add 192.168.88.2/24 dev mr2
fi
mkfifo "$dir/access"
if [ "${LAB_TAURI:-}" = 1 ]; then
    echo '{"op":"initialize"}' | "$LAB_BIN" --storage >/dev/null
    export GDK_BACKEND=x11 ACCESS_FIFO=$dir/access BRIDGE=$dir/desktop_bridge.py
    cp host/*.py "$dir/"
    ln -s "$LAB_BIN" "$dir/mini-host"
    export MINI_REMOTE_LIBEXEC=$dir
    awk '/^Version:/ {print $2}' build/deb/control >"$dir/VERSION"
    size=640x480
    if [ "${LAB_LAYOUT:-}" = 1 ]; then size=6016x2160; fi
    timeout 35 dbus-run-session -- xvfb-run -a -s "-noreset -screen 0 ${size}x24" sh -c 'exec /usr/bin/python3 build/test-linux-peer.py >"$ACCESS_FIFO"' &
    lab=$!
    nsenter -t "$ns" -n dbus-run-session -- xvfb-run -a sh -c 'exec /usr/bin/python3 build/test-tauri-viewer.py <"$ACCESS_FIFO"'
    wait "$lab"
    test -s "$dir/encoders"
    exit
fi
if [ "${LAB_DEVICES:-}" = 1 ]; then
    export OTHER_NS="$ns"
    timeout 45 xvfb-run -a -s '-screen 0 640x480x24' /usr/bin/python3 build/test-linux-peer.py
    test -s "$dir/encoders"
    exit
fi
if [ "${LAB_TEXT:-}" = 1 ]; then
    test -x "$LAB_CLI"
    export ACCESS_FIFO=$dir/access
    timeout 40 dbus-run-session -- xvfb-run -a -s '-screen 0 640x480x24' /usr/bin/python3 build/test-linux-peer.py >"$ACCESS_FIFO" &
    lab=$!
    nsenter -t "$ns" -n dbus-run-session -- xvfb-run -a sh -c 'exec /usr/bin/python3 build/test-text.py <"$ACCESS_FIFO"'
    wait "$lab"
    exit
fi
export EVENTS=$dir/events
echo '{"op":"initialize"}' | "$LAB_BIN" --storage >/dev/null
timeout 40 xvfb-run -a -s '-screen 0 640x480x24' sh -c '
    stdbuf -oL xev -root -event keyboard -event mouse >"$EVENTS" 2>/dev/null &
    exec /usr/bin/python3 build/test-linux-peer.py
' >"$dir/access" &
lab=$!
export ACCESS_FIFO=$dir/access
nsenter -t "$ns" -n dbus-run-session -- xvfb-run -a sh -c 'exec /usr/bin/python3 build/test-linux-view.py <"$ACCESS_FIFO"'
wait "$lab"
# One initial encoder plus the three deliberate rate changes. A missing
# HEVC fixture adds a single unsuccessful 60 fps probe before AVC.
codec=0
if [ -n "${LAB_HEVC:-}" ]; then codec=1; fi
test "$(awk -v codec="$codec" '$1 == codec && $2 == 16 { print $3 }' "$dir/encoders" | xargs)" = '60 30 15 60'
test "$(grep -c ' 8 ' "$dir/encoders")" -eq 1
if [ "$codec" = 1 ]; then
    test "$(grep -c '^0 16 ' "$dir/encoders")" -eq 0
else
    test "$(grep -c '^1 16 ' "$dir/encoders")" -le 1
fi
for code in 38 56; do
    test "$(grep -c "keycode $code " "$EVENTS")" -ge 2
done
for button in 1 3; do
    test "$(grep -c "button $button," "$EVENTS")" -ge 2
done
echo 'Keyboard and pointer press/release from both controllers passed'
if [ -n "${LAB_CLI:-}" ]; then
    test "$(grep -c 'keycode 54 ' "$EVENTS")" -ge 2
    test "$(grep -c 'button 4,' "$EVENTS")" -ge 2
    grep -q 'root:(40,20)' "$EVENTS"
    echo 'CLI screenshot coordinates, shortcut and wheel verified on Xvfb'
fi
