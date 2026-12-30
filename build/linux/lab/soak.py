"""Observe an existing, isolated, real desktop connection without reconnecting."""
from datetime import datetime, timezone
import json
import statistics
import subprocess
import sys
import time


def run(guest, command):
    cmd = ['bash', '/tools/vm', guest, command]
    for attempt in range(3):
        try:
            process = subprocess.run(cmd, stdout=subprocess.PIPE, timeout=15)
        except subprocess.TimeoutExpired:
            print('SSH timeout', guest, attempt, file=sys.stderr)
            continue
        if process.returncode == 255:
            print('SSH unavailable', guest, attempt, file=sys.stderr)
            continue
        process.check_returncode()
        return process.stdout
    raise RuntimeError('Guest administration unavailable')


def cli(guest, role, action):
    return json.loads(run(guest, f'mrctl --json {role} {action}'))


def rss_kib(guest, worker):
    # Match just the application process in the isolated guest. The desktop
    # and service monitor use the same Python executable as the viewer.
    rows = run(guest, 'ps -C python3 -o rss=,args=').decode().splitlines()
    matches = [int(row.split()[0]) for row in rows if row.endswith('/mini-remote/' + worker)]
    return sum(matches) if matches else None


def observe(seconds, client):
    assert client in ('1', '2') and seconds > 0
    host = '2' if client == '1' else '1'
    viewer = cli(client, 'client', 'stats')['session']
    peer, = cli(host, 'host', 'sessions')
    assert peer['ip'] == f'192.168.88.{client}'
    started = time.monotonic()
    samples = []
    last_duration = peer['duration_s']
    while True:
        elapsed = time.monotonic() - started
        stats = cli(client, 'client', 'stats')
        current, = cli(host, 'host', 'sessions')
        assert current['id'] == peer['id'] and current['state'] == 'connected'
        assert viewer == stats['session'] and stats['view_ready'] and stats['input_ready']
        assert stats['codec'] == 'h264' and stats['frame_age_ms'] < 4000
        assert current['duration_s'] >= last_duration
        last_duration = current['duration_s']
        samples.append(stats['fps'])
        print(json.dumps(dict(utc=datetime.now(timezone.utc).isoformat(timespec='seconds'),
            elapsed=round(elapsed, 1), duration=current['duration_s'], session=viewer,
            fps=stats['fps'], age=stats['frame_age_ms'], rtt=stats['rtt_ms'],
            width=stats['width'], height=stats['height'],
            viewer_kib=rss_kib(client, 'desktop_bridge.py --worker'),
            capture_kib=rss_kib(host, 'x11_capture.py'))), flush=True)
        remaining = seconds - min(elapsed, last_duration - peer['duration_s'])
        if remaining <= 0:
            break
        time.sleep(min(60, remaining))
    print(f'PASS {len(samples)} samples, median {statistics.median(samples)} fps')


if __name__ == '__main__':
    observe(int(sys.argv[1]), sys.argv[2])
