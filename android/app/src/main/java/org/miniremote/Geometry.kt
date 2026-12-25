package org.miniremote

import kotlin.math.min
import kotlin.math.roundToInt

internal enum class PictureMode(val title: String) { FIT("适应屏幕"), PIXEL("原始比例"), FOLLOW("跟随鼠标") }

/** One transform for the texture, gesture hit testing and remote cursor. All units are physical pixels. */
internal class Geometry {
    var width = 1f
    var height = 1f
    var imageWidth = 16
    var imageHeight = 9
    var mode = PictureMode.FIT
        private set
    var zoom = 1f
        private set
    private var offsetX = 0f
    private var offsetY = 0f
    private val fit get() = min(width / imageWidth, height / imageHeight)
    private data class SavedView(val centerX: Float, val centerY: Float, val zoom: Float)
    private var saved: SavedView? = null
    private val base get() = if (saved != null) 1f else when (mode) {
        PictureMode.FIT -> fit
        PictureMode.PIXEL -> 1f
        PictureMode.FOLLOW -> maxOf(1f, fit)
    }
    val w get() = imageWidth * base * zoom
    val h get() = imageHeight * base * zoom
    val cropped get() = w > width + .5f || h > height + .5f
    val left get() = (width - w) / 2 + offsetX
    val top get() = (height - h) / 2 + offsetY
    var x = .5f
    var y = .5f
    val cursorX get() = left + w * x
    val cursorY get() = top + h * y
    val remoteX get() = (65535 * x).roundToInt().coerceIn(0, 65535)
    val remoteY get() = (65535 * y).roundToInt().coerceIn(0, 65535)

    fun viewport(newWidth: Int, newHeight: Int) {
        val centerX = (width / 2 - left) / w
        val centerY = (height / 2 - top) / h
        width = newWidth.coerceAtLeast(1).toFloat()
        height = newHeight.coerceAtLeast(1).toFloat()
        if (saved != null) center(x,y) else {
            center(centerX,centerY)
            if (mode == PictureMode.FOLLOW) reveal()
        }
    }
    private fun center(cx: Float, cy: Float) {
        pan(width/2 - left - cx*w, height/2 - top - cy*h)
    }
    fun typingFocus(active: Boolean) {
        if (active == (saved != null)) return
        if (active) {
            val oldScale = base * zoom
            saved = SavedView((width/2-left)/w, (height/2-top)/h, zoom)
            zoom = maxOf(1f,oldScale)
            center(x,y)
        } else {
            val before = checkNotNull(saved)
            saved = null
            zoom = before.zoom
            center(before.centerX,before.centerY)
        }
    }
    fun contains(px: Float, py: Float) = px in left..(left+w) && py in top..(top+h)
    fun direct(px: Float, py: Float): Boolean {
        if (!contains(px,py)) return false
        dragTo(px,py)
        return true
    }
    // Only clamp after a press in the picture. A tap in a black bar is never a click.
    fun dragTo(px: Float, py: Float) {
        x = ((px - left) / w).coerceIn(0f, 1f)
        y = ((py - top) / h).coerceIn(0f, 1f)
    }
    fun move(dx: Float, dy: Float) {
        x = (x + dx / w).coerceIn(0f, 1f)
        y = (y + dy / h).coerceIn(0f, 1f)
        reveal()
    }
    fun reveal() {
        val margin = if (mode == PictureMode.FOLLOW) .16f else 0f
        pan(cursorX.coerceIn(width * margin, width * (1 - margin)) - cursorX,
            cursorY.coerceIn(height * margin, height * (1 - margin)) - cursorY)
    }
    fun pan(dx: Float, dy: Float) {
        val extraX = ((w - width) / 2).coerceAtLeast(0f)
        val extraY = ((h - height) / 2).coerceAtLeast(0f)
        offsetX = (offsetX + dx).coerceIn(-extraX, extraX)
        offsetY = (offsetY + dy).coerceIn(-extraY, extraY)
    }
    fun resize(ratio: Float, px: Float, py: Float) {
        if (!ratio.isFinite() || ratio <= 0f) return
        val relX = (px - left) / w
        val relY = (py - top) / h
        zoom = (zoom * ratio).coerceIn(min(1f, fit / base), 5f)
        pan(px - left - relX * w, py - top - relY * h)
    }
    fun reset(picture: PictureMode = PictureMode.FIT) {
        saved = null
        mode = picture
        zoom = 1f
        offsetX = 0f
        offsetY = 0f
        if (mode == PictureMode.FOLLOW) reveal()
    }
}

/** Linux input codes used by Android external keyboards → PC Set 1 scan codes. */
internal fun pcScan(code: Int): Int = when (code) {
    in 1..83, in 86..88 -> code
    96 -> 0x11c
    97 -> 0x11d
    98 -> 0x135
    99 -> 0x137
    100 -> 0x138
    102 -> 0x147
    103 -> 0x148
    104 -> 0x149
    105 -> 0x14b
    106 -> 0x14d
    107 -> 0x14f
    108 -> 0x150
    109 -> 0x151
    110 -> 0x152
    111 -> 0x153
    125 -> 0x15b
    126 -> 0x15c
    127 -> 0x15d
    else -> 0
}
