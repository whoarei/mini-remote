"""Reproduce viewer notification costs in fresh processes, without an X display."""
import gc
from pathlib import Path
import subprocess
import sys

import gi
gi.require_version('GdkPixbuf', '2.0')
from gi.repository import GLib

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'host'))
from video_output import FrameDispatch


def rss():
    gc.collect()
    return int(next(row.split()[1] for row in Path('/proc/self/status').read_text().splitlines()
                    if row.startswith('VmRSS:')))


def measure(reuse):
    context = GLib.MainContext.default()
    delivered = 0

    def tick():
        nonlocal delivered
        delivered += 1
        return reuse

    source = FrameDispatch(tick, context) if reuse else None
    notify = source.wake if reuse else lambda: GLib.idle_add(tick)

    def deliver(count):
        before = delivered
        for _ in range(count):
            notify()
            assert context.iteration(False)
        assert delivered == before + count
        assert not context.pending()

    try:
        deliver(10000)
        for count in ([240000, 1000000] if reuse else [240000]):
            start = rss()
            deliver(count)
            print('reused' if reuse else 'idle_add', count, 'delivered, RSS delta', rss()-start, 'KiB')
    finally:
        if source:
            source.destroy()


if __name__ == '__main__':
    if len(sys.argv) == 1:
        for mode in ('idle', 'reuse'):
            subprocess.run([sys.executable, '-IB', __file__, mode], check=True)
    else:
        assert sys.argv[1:] in (['idle'], ['reuse'])
        measure(sys.argv[1] == 'reuse')
