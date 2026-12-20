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
    NO_AT_BRIDGE=1 GDK_BACKEND=x11 dbus-run-session -- /usr/bin/python3 - "$1" <<'PY'
# LAB_TRAY
PY
    exit 0
fi
python3 - "$1" <<'PY'
# LAB_HOST
PY
[ "$2" = drag ] && exit 0
[ "$2" = dock ] && exit 0
sleep 0.2
grep -q 'ButtonPress event' "$work/events"
grep -q 'ButtonRelease event' "$work/events"
grep -q '160,240' "$work/events"
grep -q 'keycode 38 ' "$work/events"
test "$(grep -c 'KeyRelease event' "$work/events")" -ge 2
echo 'Virtual X11 keyboard, button, coordinates and modifier release verified' >&2
