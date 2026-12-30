"""Linux video output. Keep the decoded source for CLI reads, scale only for display."""
import threading
import time
from typing import NamedTuple

from gi.repository import GdkPixbuf, GLib


class Viewport(NamedTuple):
    layout: tuple   # origin and size of the entire desktop in GTK coordinates
    size: tuple     # intermediate scaled tile, in device pixels
    crop: tuple     # source pixels omitted on the left, right, top and bottom
    clip: tuple     # visible part of the scaled tile
    scale: int
    sharpness: int


def layout_for(source, window, zoom, scale, pan=(0, 0), dual=False):
    """zoom is in thousandths of a device pixel per source pixel, zero fits."""
    w, h = source
    aw, ah = window
    factor = zoom / (1000 * scale) if zoom else min(aw / w, ah / h)
    width, height = max(2, round(w * factor)), max(2, round(h * factor))
    if dual:
        width &= ~1
    def origin(page, extent, offset):
        if extent <= page:
            return (page - extent) // 2
        return -max(0, min(round(offset), extent - page))
    return origin(aw, width, pan[0]), origin(ah, height, pan[1]), width, height


def tile(source, window, layout, scale, sharpness):
    # Crop before scaling. Even offsets preserve subsampled chroma, and a
    # small border supplies filter taps while keeping memory viewport-sized.
    def axis(src, page, start, size):
        visible = min(size, max(1, page)) * scale
        full = size * scale
        offset = max(0, -start) * scale
        count = min(src, ((visible * src + full - 1) // full + 11) & ~1)
        first = min(src - count, max(0, (offset * src // full - 4) & ~1))
        pixels = max(visible, round(count * full / src))
        skip = min(pixels - visible, max(0, offset - round(first * full / src)))
        return first, src - first - count, pixels, skip, visible

    x, y, w, h = layout
    left, right, width, sx, vw = axis(source[0], window[0], x, w)
    top, bottom, height, sy, vh = axis(source[1], window[1], y, h)
    native = (w * scale, h * scale) == source
    return Viewport(layout, (width, height), (left, right, top, bottom),
                    (sx, sy, vw, vh), scale, 0 if native else sharpness)


def checked_rgb(sample, width, height):
    if sample is None:
        raise ValueError('missing RGB output')
    fmt = sample.get_caps().get_structure(0)
    if (fmt.get_value('width'), fmt.get_value('height'), fmt.get_value('format')) != (width, height, 'RGB'):
        raise ValueError('unexpected RGB format')
    buf = sample.get_buffer()
    size = buf.get_size()
    if size < width * height * 3 or size % height:
        raise ValueError('unexpected RGB stride')
    return buf, size // height


class SourceFrame:
    """One immutable decoder sample. Local zoom and sharpening never affect it."""

    def __init__(self, sample, width, height, reader):
        self.reader = reader
        self.sample = sample
        self.caps = sample.get_caps()
        fmt = self.caps.get_structure(0)
        if (fmt.get_value('width'), fmt.get_value('height')) != (width, height):
            raise ValueError('unexpected decoder dimensions')
        self.width, self.height = width, height

    def get_width(self):
        return self.width

    def get_height(self):
        return self.height

    def rgb(self):
        return self.reader.read(self)


class Readback:
    """Lazily convert the displayed source on a CLI worker, never on GTK."""

    def __init__(self, gst):
        self.gst = gst
        self.pipeline = None
        self.closed = False
        self.lock = threading.Lock()

    def close(self):
        with self.lock:
            self.closed = True
            self.reset()

    def reset(self):
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
            self.pipeline = self.sink = self.source = None

    def read(self, frame):
        with self.lock:
            if self.closed:
                raise RuntimeError('view has changed')
            if not self.pipeline or not self.caps.is_equal(frame.caps):
                self.reset()
                self.caps = frame.caps
                self.pipeline = self.gst.parse_launch(
                    'appsrc name=input is-live=true format=time ! videoconvert n-threads=4 ! '
                    'video/x-raw,format=RGB ! appsink name=output sync=false async=false '
                    'enable-last-sample=false max-buffers=1 drop=true')
                self.source = self.pipeline.get_by_name('input')
                self.source.props.caps = self.caps
                self.sink = self.pipeline.get_by_name('output')
                self.pipeline.set_state(self.gst.State.PLAYING)
            # At most one in flight. A timed-out result must not be returned
            # as the next command's screenshot.
            if self.source.emit('push-buffer', frame.sample.get_buffer()) != self.gst.FlowReturn.OK:
                self.reset()
                raise RuntimeError('readback refused input')
            sample = self.sink.emit('try-pull-sample', self.gst.SECOND)
            if sample is None:
                self.reset()
                raise RuntimeError('readback timed out')
            return checked_rgb(sample, frame.width, frame.height)


class Converter:
    """Reuse one conversion graph per format and viewport, off the GTK thread."""

    def __init__(self, gst):
        self.gst = gst
        self.pipeline = None
        self.pixbuf_sink = gst.ElementFactory.find('gdkpixbufsink') is not None

    def close(self):
        if self.pipeline:
            self.pipeline.set_state(self.gst.State.NULL)
            self.pipeline = None

    def configure(self, frame, view):
        self.close()
        self.caps = frame.caps
        self.view = view
        width, height = view.size
        sink = ('gdkpixbufsink name=output post-messages=true show-preroll-frame=false'
                if self.pixbuf_sink else 'appsink name=output max-buffers=1 drop=true')
        # GStreamer's sharpen coefficient only affects its Lanczos filter.
        strength = (0, .12, .24, .36)[view.sharpness]
        method = f'lanczos envelope=2 sharpen={strength}' if strength else 'bilinear2'
        self.pipeline = self.gst.parse_launch(
            'appsrc name=input is-live=true format=time ! videocrop name=tile ! '
            f'videoscale add-borders=false method={method} n-threads=3 ! '
            f'video/x-raw,width={width},height={height} ! '
            'videoconvert n-threads=3 ! video/x-raw,format=RGB ! ' +
            sink + ' sync=false async=false enable-last-sample=false')
        self.source = self.pipeline.get_by_name('input')
        self.source.props.caps = self.caps
        self.cropper = self.pipeline.get_by_name('tile')
        self.sink = self.pipeline.get_by_name('output')
        self.bus = self.pipeline.get_bus()
        self.set_crop(view)
        self.pipeline.set_state(self.gst.State.PLAYING)

    def set_crop(self, view):
        # One frame at a time: all four properties change between buffers.
        left, right, top, bottom = view.crop
        self.cropper.set_properties(left=left, right=right, top=top, bottom=bottom)

    def convert(self, frame, view):
        if (not self.pipeline or self.view.size != view.size or
                self.view.sharpness != view.sharpness or not self.caps.is_equal(frame.caps)):
            self.configure(frame, view)
        elif view.crop != self.view.crop:
            self.set_crop(view)
            self.view = view
        pix = self.render(frame)
        if view.clip != (0, 0, *view.size):
            pix = pix.new_subpixbuf(*view.clip)
        return pix

    def render(self, frame):
        view = self.view
        gst = self.gst
        if self.source.emit('push-buffer', frame.sample.get_buffer()) != gst.FlowReturn.OK:
            raise RuntimeError('converter refused input')
        width, height = view.size
        if self.pixbuf_sink:
            # The sink can also post preroll-pixbuf for the first buffer.
            # Consuming that as a second frame would shift every later image
            # one sample behind the source used for input and screenshots.
            deadline = time.monotonic_ns() + gst.SECOND
            while True:
                remaining = deadline - time.monotonic_ns()
                if remaining <= 0:
                    raise RuntimeError('pixbuf conversion timed out')
                msg = self.bus.timed_pop_filtered(remaining, gst.MessageType.ELEMENT | gst.MessageType.ERROR)
                if not msg or msg.type == gst.MessageType.ERROR:
                    raise RuntimeError('pixbuf conversion failed')
                if msg.src == self.sink and msg.get_structure().has_name('pixbuf'):
                    break
            pix = msg.get_structure().get_value('pixbuf')
            if not pix or (pix.get_width(), pix.get_height()) != view.size:
                raise ValueError('unexpected pixbuf size')
            return pix
        sample = self.sink.emit('try-pull-sample', gst.SECOND)
        buf, stride = checked_rgb(sample, width, height)
        pixels = GLib.Bytes.new(buf.extract_dup(0, buf.get_size()))
        return GdkPixbuf.Pixbuf.new_from_bytes(pixels, GdkPixbuf.Colorspace.RGB, False, 8,
                                             width, height, stride)


class FrameDispatch(GLib.Source):
    """Coalesce decoder and pipe notifications on one GTK main-loop source."""

    def __init__(self, tick, context=None):
        super().__init__()
        self.set_priority(GLib.PRIORITY_DEFAULT_IDLE)
        self.set_callback(tick)
        self.attach(context)

    # GLib checks the ready time itself. No poll, timer or new per-frame
    # idle callback is needed. Older PyGObject builds retain native memory
    # for every callback registered via idle_add().
    def prepare(self):
        return False, -1

    def check(self):
        return False

    def wake(self):
        self.set_ready_time(0)

    def dispatch(self, callback, args):
        # Disarm before draining. A notification during tick must survive
        # and cause another pass, including from a worker on another thread.
        self.set_ready_time(-1)
        return callback()


class Renderer:
    """Bound both mailboxes to one picture. Never discard encoded references."""

    def __init__(self, gst, size, view, wake):
        self.gst = gst
        self.size = size
        self.wake = wake
        self.view = view
        self.lock = threading.Condition()
        self.closed = self.failed = self.changed = False
        self.latest = self.result = None
        self.reader = Readback(gst)
        self.sequence = 0
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def submit(self, sink):
        sample = sink.emit('pull-sample')
        if sample is None:
            return self.gst.FlowReturn.EOS
        with self.lock:
            if self.closed:
                return self.gst.FlowReturn.FLUSHING
            self.sequence += 1
            self.latest = (self.sequence, sample)
            self.changed = True
            self.lock.notify()
        return self.gst.FlowReturn.OK

    def resize(self, view):
        with self.lock:
            if view != self.view:
                self.view = view
                self.changed = True
                self.lock.notify()

    def take(self):
        with self.lock:
            if self.failed:
                raise RuntimeError('video conversion failed')
            result, self.result = self.result, None
            return result

    def close(self):
        with self.lock:
            self.closed = True
            self.latest = self.result = None
            self.lock.notify()

    def run(self):
        converter = Converter(self.gst)
        try:
            while True:
                with self.lock:
                    self.lock.wait_for(lambda: self.closed or (self.changed and self.latest is not None))
                    if self.closed:
                        break
                    view, (sequence, sample) = self.view, self.latest
                    self.changed = False
                frame = SourceFrame(sample, *self.size, self.reader)
                start = time.monotonic()
                pix = converter.convert(frame, view)
                with self.lock:
                    if self.closed:
                        break
                    self.result = (sequence, frame, pix, view, time.monotonic() - start)
                self.wake()
        except (GLib.Error, RuntimeError, ValueError, TypeError, AttributeError):
            with self.lock:
                self.failed = True
            self.wake()
        finally:
            converter.close()
            self.reader.close()
