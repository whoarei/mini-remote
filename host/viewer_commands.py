"""Native Linux viewer commands. Pixels never pass through the WebView."""
import base64
import time

from gi.repository import GLib

import clipboard_text

QUANTIZE = bytes(c // 16 for c in range(256))


def error(code, message):
    return dict(error=code, message=message)


ACCEPTED = dict(accepted=True)
BUSY = error('busy', '当前会话状态不允许此操作')
INVALID = error('invalid_args', '命令或参数无效')


def viewer_command(v, q):
    if not v or v.closed or not v.connected:
        return error('not_ready', '远控会话未连接')
    cmd = q['cmd']
    gen = f'{v.generation:x}-{v.epoch}-{v.control["version"]}'
    age = round((time.monotonic()-v.last)*1000)
    ready = bool(v.enabled and v.received and not v.busy and v.frame and age < 1000)
    watch = getattr(v,'watch',False)
    if watch and cmd in ('client.select','client.input','client.text','client.control'):
        return error('read_only','仅观看，不能操作对方桌面')
    if cmd == 'client.displays':
        return dict(displays=v.displays, dual=v.dual, view=v.view, selected=v.target, input_ready=ready and v.owns_input())
    if cmd == 'client.stats':
        return dict(view=v.view, selected=v.target, generation=gen, input_ready=ready and v.owns_input(),
                    view_ready=ready, control=v.control, input_control=bool(v.control['version']), text_supported=v.text_supported,
                    width=getattr(v, 'w', 0), height=getattr(v, 'h', 0), frame_age_ms=age,
                    codec='h265' if v.hevc else 'h264', quality=getattr(v,'effective_quality',v.quality.get_active_id()),
                    automatic_quality=v.quality.get_active_id()=='auto',
                    target_fps=v.target_fps, target_mbps=v.target_mbps,
                    convert_ms=v.convert_ms, skipped_output=v.skipped_output,
                    fps=v.fps, kbps=v.kbps, rtt_ms=v.rtt)
    if not ready:
        return error('not_ready', '等待首帧和选屏确认')
    if cmd == 'client.control':
        if q.get('action') not in ('take', 'yield', 'claim'):
            return INVALID
        return dict(requested=True) if v.request_control(q['action']) else dict(BUSY, control=v.control)
    if cmd == 'client.select':
        display = q.get('display')
        if display != v.view and not v.screens.set_active_id(str(display)):
            return INVALID
        return dict(accepted=True, view=display)
    if q.get('generation') != gen:
        return error('stale_frame', '视图已变化，请重新截图')
    if cmd in ('client.input', 'client.text') and not v.owns_input():
        return dict(BUSY, control=v.control)
    if cmd == 'client.text':
        return clipboard_text.send(v, q)
    if cmd in ('client.snapshot', 'client.probe'):
        # Keep a reference to the immutable frame. Encode it off the GTK thread.
        return (v.frame, dict(view=v.view, width=v.w, height=v.h, generation=gen))
    if cmd != 'client.input':
        return INVALID
    events = q.get('events')
    if not isinstance(events, list) or not 1 <= len(events) <= 32:
        return INVALID
    batch = []
    sequence = v.sequence
    for ev in events:
        if not isinstance(ev, dict) or type(ev.get('down')) is not bool:
            return INVALID
        if 'scan' in ev:
            if type(ev['scan']) is not int or not 1 <= ev['scan'] <= 0x15d:
                return INVALID
            batch.append(dict(t='key', scan=ev['scan'], down=ev['down']))
        else:
            if any(type(ev.get(k)) is not int or not 0 <= ev[k] <= limit
                   for k, limit in [('x', 65535), ('y', 65535), ('button', 7)]):
                return INVALID
            sequence += 1
            batch.append(dict(t='mouse', x=ev['x'], y=ev['y'], seq=sequence,
                              button=ev['button'], down=ev['down']))
    if v.input.qsize()+len(batch) > v.input.maxsize:
        return BUSY
    v.sequence = sequence
    for event in batch:
        if v.control['version']:
            event['lease'] = v.control['version']
        v.input.put_nowait(dict(event, epoch=v.epoch, id=v.target))
    return ACCEPTED


def encode_frame(frame, result, probe):
    width, height = result['width'], result['height']
    try:
        buf, stride = frame.rgb()
        if probe:
            # Keep the exact grid used by Windows. Only copy 36 rows into
            # Python, and quantize the 6,912 selected bytes in one pass.
            offsets = [x * width // 64 * 3 for x in range(64)]
            sample = bytearray()
            for y in range(36):
                row = buf.extract_dup((y * height // 36) * stride, width * 3)
                sample.extend(b''.join(row[i:i+3] for i in offsets))
            return dict(sample=base64.b64encode(sample.translate(QUANTIZE)).decode('ascii'))
        data = buf.extract_dup(0, stride * height)
    except (GLib.Error, RuntimeError, ValueError, TypeError):
        return error('failed', '无法读取解码帧')
    if stride != width*3:
        data = b''.join(data[y*stride:y*stride+width*3] for y in range(height))
    result['pixels'] = base64.b64encode(data).decode('ascii')
    return result
