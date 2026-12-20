#!/bin/bash
# Test a real WebKitGTK launcher with private state, X11, D-Bus and network.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ $# == 0 ]]; then
    export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}
    cargo build --locked -p mrctl --lib
    cargo build --locked -p mini-remote
    g++ -O2 native/cli_main.cpp "$CARGO_TARGET_DIR/debug/libmrctl.a" -ldl -lpthread -lm -o "$CARGO_TARGET_DIR/debug/mrctl"
    if [[ ${GITHUB_ACTIONS:-} == true ]] && ! unshare -Urn true 2>/dev/null; then
        # Hosted Ubuntu runners can restrict unprivileged user namespaces.
        # Build as the runner, then drop privileges inside a private network.
        exec sudo unshare -n bash "$0" network "$USER" "$CARGO_TARGET_DIR"
    fi
    exec unshare -Urn bash "$0" isolated
fi
if [[ ${1:-} != desktop ]]; then
    [[ $(ip -o link | wc -l) == 1 && $(id -u) == 0 ]]
    ip link set lo up
    ip link add test0 type dummy
    ip addr add 192.168.88.1/24 dev test0
    ip link set test0 up
    if [[ $1 == network ]]; then
        exec runuser -u "$2" -- env CARGO_TARGET_DIR="$3" bash "$0" desktop
    fi
fi
[[ $(ip -o link | wc -l) == 2 && $(ip -o -4 addr show dev test0) == *192.168.88.1/24* ]]
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
export HOME=$work XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache XDG_RUNTIME_DIR=$work/run XDG_DATA_HOME=$work/data
export GDK_BACKEND=x11 NO_AT_BRIDGE=1 GSETTINGS_BACKEND=memory
export MINI_REMOTE_LIBEXEC=$work/lib
mkdir -m700 "$XDG_RUNTIME_DIR" "$MINI_REMOTE_LIBEXEC"
cp host/*.py "$MINI_REMOTE_LIBEXEC"
mkdir -m700 -p "$XDG_CONFIG_HOME/mini-remote"
echo '{"interface":"test0","paused":false,"devices":{},"blocked":[]}' >"$XDG_CONFIG_HOME/mini-remote/access.json"
echo '{"page":"host","zoom":100}' >"$XDG_CONFIG_HOME/mini-remote/main-window.json"
echo 'light #225de9' >"$XDG_CONFIG_HOME/mini-remote/appearance"
awk '/^Version:/ {print $2}' build/deb/control >"$MINI_REMOTE_LIBEXEC/VERSION"
if [[ -n ${LAB_BIN:-} ]]; then ln -s "$LAB_BIN" "$MINI_REMOTE_LIBEXEC/mini-host"; fi
export PATH="$CARGO_TARGET_DIR/debug:$PATH"
dbus-run-session -- xvfb-run -a -s '-screen 0 1280x900x24 -nolisten tcp' bash -es <<'UI'
mini-remote &
launcher=$!
trap 'kill "$launcher" 2>/dev/null || true' EXIT
for i in {1..100}; do
  kill -0 "$launcher"
  if [[ -S "$XDG_RUNTIME_DIR/mini-remote.sock" ]]; then break; fi
  sleep .15
done
shot(){
  if [[ -n ${MINI_UI_PREVIEW:-} ]]; then
    import -window root "$MINI_UI_PREVIEW/tauri-$1.png"
  fi
}
shot start
mrctl status --json | tee "$HOME/status"
grep -q '"platform":"linux"' "$HOME/status"
mrctl host access settings --json
sleep 1
shot host
if command -v xdotool >/dev/null; then
  title='^mini-remote$'
  window=$(xdotool search --onlyvisible --name "$title" | head -1)
  xdotool mousemove --window "$window" 926 24 click 1
  sleep .4
  if xdotool search --onlyvisible --name "$title" >/dev/null; then
    echo 'Launcher did not hide to tray' >&2
    exit 1
  fi
  mrctl host access settings --json
  timeout 6 xdotool search --sync --onlyvisible --name "$title" >/dev/null
fi
mrctl host interfaces --json | grep 192.168.88.1
mrctl host pause --json
mrctl host access status --json | grep '"paused":true'
mrctl host resume --json
mrctl host access status --json | grep '"paused":false'
grep -q '"interface":"test0"' "$XDG_CONFIG_HOME/mini-remote/access.json"
test "$(stat -c %a "$XDG_CONFIG_HOME/mini-remote/access.json")" = 600
mrctl devices --json
mrctl doctor --json
echo 'Tauri Linux WebKitGTK and mrctl passed'
UI
