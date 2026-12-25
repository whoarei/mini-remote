package org.miniremote

import kotlin.math.hypot

internal data class Monitor(val id: Int, val width: Int, val height: Int, val primary: Boolean) {
    val title get() = (if (primary) "主屏 " else "屏幕 ") + id
    val label get() = "$title · $width × $height"
}

internal fun motionScale(dx: Float, dy: Float, elapsed: Long, density: Float): Float {
    val speed = hypot(dx,dy) / density.coerceAtLeast(1f) / elapsed.coerceIn(1,50)
    return (.32f + speed * 1.7f).coerceIn(.32f,1f)
}

/** Optional slower profile changes on top of the sender's existing rate controller. */
internal class QualityGovernor {
    private var good = 0
    private var bad = 0
    private var hold = 0
    fun reset(seconds: Int = 0) { good = 0; bad = 0; hold = seconds }
    fun sample(level: Int, ceiling: Int, rtt: Int, loss: Int?): Int? {
        if (hold > 0) { hold--; return null }
        if (rtt <= 0 && loss == null) { reset(); return null }
        val congested = rtt >= 260 || (loss ?: 0) >= 35
        val healthy = rtt in 1..100 && loss != null && loss < 5
        bad = if (congested) bad+1 else 0
        good = if (healthy) good+1 else 0
        val next = when {
            bad >= 4 && level > 0 -> level-1
            good >= 18 && level < ceiling -> level+1
            else -> return null
        }
        reset(12)
        return next
    }
}

/** Both timestamps use the phone's monotonic clock. Never subtract a remote clock. */
internal class DecodeTiming {
    private var decoded = 0
    private var presented = 0
    private var late = 0
    private var decodeUs = 0L
    private var presentUs = 0L
    @Synchronized fun output(elapsedUs: Long, discarded: Boolean) {
        if (discarded) late++
        if (elapsedUs !in 0..6_000_000) return
        decodeUs += elapsedUs
        decoded++
    }
    @Synchronized fun display(elapsedUs: Long) {
        if (elapsedUs !in 0..6_000_000) return
        presentUs += elapsedUs
        presented++
    }
    data class Sample(val decodeMs: Long?, val displayMs: Long?, val discarded: Int)
    @Synchronized fun take(): Sample {
        val s = Sample(if (decoded>0) decodeUs/decoded/1000 else null,
            if (presented>0) presentUs/presented/1000 else null, late)
        decoded = 0; presented = 0; late = 0; decodeUs = 0; presentUs = 0
        return s
    }
}
