#!/bin/sh
# Test fixture for the installed DEB. Invoke using xvfb-run; refuse seat0.
set -eu
case "$DISPLAY" in :[1-9][0-9]*) ;; *) echo "Refusing non-lab display" >&2; exit 2;; esac
size=640x480
if [ "$2" = dock ]; then size=1920x1080; fi
xrandr --listmonitors | grep -q "${size%x*}/.*x${size#*x}/.*screen" || exit 3
work=$(mktemp -d)
export MINI_CAPTURE_SOCKET="$work/inert.sock"
cleanup() {
    kill "${events:-}" "${mock:-}" 2>/dev/null || true
    rm -f "$work/inert.sock" "$work/test.h264" "$work/events"
    # The tray initializes access settings inside this test's XDG_CONFIG_HOME.
    if [ -d "$work/config" ]; then
        rm -f "$work/config/mini-remote/access.json"
        if [ -d "$work/config/mini-remote" ]; then rmdir "$work/config/mini-remote"; fi
        rmdir "$work/config"
    fi
    rmdir "$work"
}
trap cleanup EXIT
/usr/local/ans/bin/ffmpeg -loglevel error -f lavfi -i "color=c=0x345a8a:s=$size:r=30" -frames:v 1 -c:v libx264 -preset ultrafast -threads 1 -f h264 "$work/test.h264"
stdbuf -oL xev -root -event mouse -event keyboard >"$work/events" 2>/dev/null &
events=$!
python3 - "$work/test.h264" "$2" <<'PY' &
import os,sys,socket,time,struct
data=open(sys.argv[1],'rb').read()
s=socket.socket(socket.AF_UNIX)
s.bind(os.environ['MINI_CAPTURE_SOCKET'])
s.listen()
c,_=s.accept()
w,h=(1920,1080) if sys.argv[2]=='dock' else (640,480)
assert c.recv(36,socket.MSG_WAITALL)==struct.pack('<9I',0,0,w,h,w,h,30,16,0)
try:
    for _ in range(600):
        c.sendall(struct.pack('<I',len(data))+data)
        time.sleep({'drag':0.1,'dock':0.2}.get(sys.argv[2],1/15))
except OSError: pass
PY
mock=$!
sleep 0.3
if [ "$2" = tray ]; then
    NO_AT_BRIDGE=1 XDG_CONFIG_HOME="$work/config" dbus-run-session -- python3 - "$1" <<'PY'
import sys, time, runpy
sys.path.insert(0,'/usr/lib/mini-remote')
m=runpy.run_path('/usr/lib/mini-remote/mini-remote.py',run_name='mini_tray_test')
app=m['Pairing']()
app.unlocked=lambda: not app.locked  # isolated Xvfb has no logind seat
assert app.register()
app.activate()
ctx=m['GLib'].MainContext.default()
def wait(predicate, seconds=4):
    end=time.monotonic()+seconds
    while not predicate():
        if time.monotonic()>end:
            raise RuntimeError('tray test timed out')
        ctx.iteration(False)
        time.sleep(.01)
try:
    assert app.addr.set_active_id(sys.argv[1])
    app.action.clicked()
    wait(lambda: app.until is not None)
    token=app.code.get_text()
    until=app.until
    worker=app.child
    app.minimize_button.clicked()
    assert not app.window.is_visible()
    event=m['Gdk'].Event.new(m['Gdk'].EventType.BUTTON_PRESS)
    event.button=1
    app.tray.emit('button-press-event',event)
    assert not app.window.is_visible()
    app.tray.emit('button-press-event',event)
    assert app.window.is_visible() and app.child is worker
    assert app.code.get_text()==token and app.until==until
    app.minimize_button.clicked()
    assert not app.window.is_visible()
    print('PAIR',token.replace('-',''),1,flush=True)
    wait(lambda: app.prompt is not None,15)
    app.prompt.response(m['Gtk'].ResponseType.OK)
    wait(lambda: app.connected_at is not None,15)
    assert not app.window.is_visible() and app.bar.is_visible()
    assert app.peer_ip and len(app.bar.rows)==1
    assert app.peer_ip in app.client_address.get_label() and len(app.member_rows)==1
    assert app.peer_ip in next(iter(app.member_rows.values()))[0].get_children()[0].get_text()
    assert app.end_item in app.clients_item.get_submenu().get_children()
    assert app.end_item.get_visible() and app.end_item.get_sensitive()
    assert app.bar.get_sensitive()
    wait(lambda: app.child is None,15)
    assert worker.returncode==0 and not app.bar.is_visible() and app.peer_ip is None
    print('Tray hide, double-click, unchanged code/deadline and hidden pairing passed',file=sys.stderr)
finally:
    app.exit_app()
PY
    exit 0
fi
/usr/lib/mini-remote/mini-host "$1"
[ "$2" = drag ] && exit 0
[ "$2" = dock ] && exit 0
sleep 0.2
grep -q 'ButtonPress event' "$work/events"
grep -q 'ButtonRelease event' "$work/events"
grep -q '160,240' "$work/events"
grep -q 'keycode 38 ' "$work/events"
test "$(grep -c 'KeyRelease event' "$work/events")" -ge 2
echo 'Virtual X11 keyboard, button, coordinates and modifier release verified' >&2
