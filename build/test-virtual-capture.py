"""Launched only by the opt-in Xvfb test. Check H.264 crop and decode."""
import ctypes
import json
import os
from pathlib import Path
import sys

assert os.getenv('MINI_XVFB_CAPTURE_TEST') == os.getenv('MINI_XVFB_DISPLAY_TEST') == '1'
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'host'))
from x11_capture import Gst, pipeline

assert ctypes.CDLL('libX11.so.6').XInitThreads()
Gst.init(None)
for expected, bounds in enumerate(json.loads(sys.argv[1])):
    capture = pipeline(*bounds, 640, 360, 30, 4)
    decode = Gst.parse_launch(
        'appsrc name=input format=time ! h264parse ! '
        'openh264dec ! videoconvert ! video/x-raw,format=RGB ! appsink name=output sync=false')
    try:
        capture.set_state(Gst.State.PLAYING)
        decode.set_state(Gst.State.PLAYING)
        for _ in range(3):
            packet = capture.get_by_name('frames').emit('try-pull-sample', 2*Gst.SECOND)
            assert packet and packet.get_buffer().get_size()
            decode.get_by_name('input').emit('push-sample', packet)
        decode.get_by_name('input').emit('end-of-stream')
        frame = decode.get_by_name('output').emit('try-pull-sample', 2*Gst.SECOND)
        assert frame, bounds
        rgb = frame.get_buffer().extract_dup((180*640+320)*3, 3)
        assert rgb[expected] > 220 and sum(rgb)-rgb[expected] < 35, (bounds, rgb)
        print(f'Virtual {expected+1} at {bounds} decoded RGB {list(rgb)}')
    finally:
        decode.set_state(Gst.State.NULL)
        capture.set_state(Gst.State.NULL)
