package org.miniremote

import androidx.compose.runtime.*
import kotlin.math.abs
import kotlin.math.hypot

internal fun validClipboardText(value: String) = value.toByteArray().size in 1..1536 &&
    value.all { !it.isISOControl() || it in "\n\r\t" }

internal enum class PasteSource(val label: String) {
    LOCAL("手机"), REMOTE("电脑"), WAIT("等待复制"), CHOOSE("待选")
}

/** Tracks metadata only. A failed or cancelled copy keeps an unresolved
 * intent until a new local copy, an explicit choice, or a target change. */
internal class ClipboardRoute {
    private var stamp: Long? = null
    var source by mutableStateOf(PasteSource.LOCAL)
        private set

    fun clear() {
        stamp = null
        source = PasteSource.LOCAL
    }
    fun localChanged(current: Long) {
        if (stamp != null && stamp != current) clear()
    }
    fun copy(current: Long) {
        stamp = current
        source = PasteSource.WAIT
    }
    fun remote(current: Long) {
        stamp = current
        source = PasteSource.REMOTE
    }
    fun cancel() {
        if (source == PasteSource.WAIT) source = PasteSource.CHOOSE
    }
}

/** Keep Ctrl local until the next key distinguishes a shortcut from ordinary input. */
internal class ControllerKeys(
    private val send: (Int, Boolean) -> Unit,
    private val clipboard: (String) -> Unit
) {
    private var ctrl = 0
    private var sent = false
    private var consumed = false
    private val shortcuts = mutableSetOf<Int>()

    fun clear() {
        ctrl = 0
        sent = false
        consumed = false
        shortcuts.clear()
    }
    fun flush() {
        if (ctrl != 0 && !sent) {
            send(ctrl, true)
            sent = true
        }
    }
    fun key(scan: Int, down: Boolean, shared: Boolean, plainCtrl: Boolean) {
        if (scan in shortcuts) {
            if (!down) shortcuts.remove(scan)
            return
        }
        if (scan == 29 || scan == 0x11d) {
            if (down && ctrl == 0) ctrl = scan
            if (!down && scan == ctrl) {
                if (!consumed) flush()
                if (sent) send(ctrl, false)
                ctrl = 0
                sent = false
                consumed = false
            }
            return
        }
        if (down && shared && plainCtrl && ctrl != 0 && scan == 45) {
            clipboard("cut") // Still forward the original press and release.
        }
        if (down && shared && plainCtrl && ctrl != 0 && scan in 46..47) {
            if (sent) send(ctrl, false)
            sent = false
            consumed = true
            shortcuts.add(scan)
            clipboard(if (scan == 46) "copy" else "paste")
            return
        }
        if (down) flush()
        send(scan, down)
    }
}

/** Android touch is deliberate. Only external mouse hover needs an entry delay. */
internal class MouseGate {
    var active = false
    var claiming = false
    private var start = 0L
    private var last = -1L
    private var startX = 0
    private var startY = 0
    private var lastX = 0
    private var lastY = 0

    fun leave() {
        active = false
        claiming = false
        last = -1L
    }

    fun move(x: Int, y: Int, now: Long, delay: Int): Boolean {
        if (delay == 0) active = true
        if (active || delay < 0 || (last >= 0 && x == lastX && y == lastY)) return active
        if (last < 0 || now - last > 120) {
            start = now
            startX = x
            startY = y
        }
        lastX = x
        lastY = y
        last = now
        val dx = x - startX
        val dy = y - startY
        active = now - start >= delay && dx * dx + dy * dy >= 144
        return active
    }
}

/** Only an acknowledgement for this exact edit may clear its session's draft. */
internal class Draft {
    private var revision = 0L
    private var submittedRevision = 0L
    private var pending by mutableLongStateOf(0L)
    private var value by mutableStateOf("")
    var text: String
        get() = value
        set(next) {
            if (value == next) return
            value = next
            revision++
        }
    val sending get() = pending != 0L
    fun submit(id: Long): Boolean {
        if (sending || id <= 0 || value.isEmpty()) return false
        pending = id
        submittedRevision = revision
        return true
    }
    fun resolve(id: Long, ok: Boolean): Boolean {
        if (!sending || pending != id) return false
        pending = 0
        if (ok && revision == submittedRevision) text = ""
        return true
    }
    fun cancel(clear: Boolean) {
        pending = 0
        if (clear) text = ""
    }
}

internal fun addressError(ip: String, local: Set<String>): String? {
    val segments = ip.split('.')
    if (segments.size != 4 || segments.any { part ->
        part.length !in 1..3 || part.any { it !in '0'..'9' } ||
            (part.length > 1 && part[0] == '0') || part.toInt() > 255
    }) return "请填写四段 0–255 的数字，不含端口或前导零"
    if (ip in local || segments[0] == "127") return "这是手机本机地址，请填写电脑的地址"
    if (ip == "0.0.0.0" || ip == "255.255.255.255" || segments[0].toInt() in 224..239)
        return "请填写单台电脑的 IPv4 地址"
    return null
}

internal fun passwordValid(value: String): Boolean = value.isNotBlank() &&
    value.codePointCount(0, value.length) in 6..128 && value.none { it.isISOControl() }

/** Lock the gesture to either scroll or pinch. A wheel gesture is anchored to
 * the initial midpoint in direct mode and to the pointer in trackpad mode. */
internal class TwoFingers(private val density: Float) {
    private enum class Kind { IDLE, UNDECIDED, SCROLL, PINCH }
    private var kind = Kind.IDLE
    private var startY = 0f
    private var span = 0f
    private var firstY = 0f
    private var secondY = 0f
    private var wheelAnchor: Pair<Float,Float>? = null

    fun cancel() { kind = Kind.IDLE; wheelAnchor = null }
    fun begin(map: Geometry, direct: Boolean, x1: Float, y1: Float, x2: Float, y2: Float) {
        firstY = y1
        secondY = y2
        startY = (y1 + y2) / 2
        span = hypot(x2-x1,y2-y1)
        kind = Kind.UNDECIDED
        wheelAnchor = when {
            !direct -> map.x to map.y
            !map.contains(x1,y1) || !map.contains(x2,y2) -> null
            else -> ((x1+x2)/2 - map.left)/map.w to (startY - map.top)/map.h
        }
    }

    fun move(map: Geometry, x1: Float, y1: Float, x2: Float, y2: Float): Int {
        if (kind == Kind.IDLE) return 0
        val distance = hypot(x2-x1,y2-y1)
        val y = (y1+y2)/2
        val step = density * 18f
        if (kind == Kind.UNDECIDED) {
            kind = when {
                abs(distance - span) >= density * 10f -> Kind.PINCH
                abs(y - startY) >= step && (y1-firstY)*(y2-secondY)>0 -> Kind.SCROLL
                else -> return 0
            }
        }
        if (kind == Kind.PINCH) {
            if (span > 0) map.resize(distance/span,(x1+x2)/2,y)
            span = distance
            return 0
        }
        val anchor = wheelAnchor ?: return 0
        val steps = ((y-startY)/step).toInt().coerceIn(-6,6)
        if (steps != 0) {
            startY += steps*step
            map.x = anchor.first
            map.y = anchor.second
        }
        return steps
    }
}
