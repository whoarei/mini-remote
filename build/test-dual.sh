#!/bin/sh
# Run under unshare -Urn. Inputs: LAB_BIN (native mini-host), LAB_FRAME (one generated Annex B IDR).
set -eu
test "$(ip -o link | wc -l)" = 1
test "$(id -u)" = 0
dir=$(mktemp -d)
export HOME=$dir XDG_RUNTIME_DIR=$dir XDG_CONFIG_HOME=$dir NO_AT_BRIDGE=1
export MINI_CAPTURE_SOCKET=$dir/frames.sock LAB_IP=192.168.88.1 LAB_INPUT=xvfb
ip link set lo up
unshare -n sleep 50 &
ns=$!
trap 'kill "$ns" 2>/dev/null || true' EXIT
sleep .15
ip link add mr1 type veth peer name mr2
ip link set mr2 netns "$ns"
ip addr add 192.168.88.1/24 dev mr1
ip link set mr1 up
nsenter -t "$ns" -n ip link set lo up
nsenter -t "$ns" -n ip addr add 192.168.88.2/24 dev mr2
nsenter -t "$ns" -n ip link set mr2 up
mkfifo "$dir/pair"
export EVENTS=$dir/events
timeout 40 xvfb-run -a -s '-screen 0 640x480x24' sh -c '
    stdbuf -oL xev -root -event keyboard -event mouse >"$EVENTS" 2>/dev/null &
    exec /usr/bin/python3 build/test-linux-peer.py
' >"$dir/pair" &
lab=$!
export PAIR_FIFO=$dir/pair
nsenter -t "$ns" -n dbus-run-session -- xvfb-run -a sh -c 'exec /usr/bin/python3 build/test-linux-view.py <"$PAIR_FIFO"'
wait "$lab" || true
grep -q KeyPress "$EVENTS"
grep -q KeyRelease "$EVENTS"
grep -q ButtonPress "$EVENTS"
grep -q ButtonRelease "$EVENTS"
echo 'Isolated keyboard and pointer press/release passed'
