package org.miniremote

import kotlin.math.min
import kotlin.math.roundToInt

/** Coordinates in physical pixels, relative to the video viewport including its bars. */
internal class Geometry {
    var width = 1f
    var height = 1f
    var imageWidth = 16
    var imageHeight = 9
    var zoom = 1f
        private set
    private var offsetX = 0f
    private var offsetY = 0f
    private val scale get() = min(width / imageWidth, height / imageHeight) * zoom
    val w get() = imageWidth * scale
    val h get() = imageHeight * scale
    val left get() = (width - w) / 2 + offsetX
    val top get() = (height - h) / 2 + offsetY
    var x = .5f
    var y = .5f
    val cursorX get() = left + w * x
    val cursorY get() = top + h * y
    val remoteX get() = (65535 * x).roundToInt().coerceIn(0, 65535)
    val remoteY get() = (65535 * y).roundToInt().coerceIn(0, 65535)

    fun direct(px: Float, py: Float): Boolean {
        if (w <= 0 || h <= 0 || px !in left..(left + w) || py !in top..(top + h)) return false
        x = (px - left) / w
        y = (py - top) / h
        return true
    }
    fun move(dx: Float, dy: Float) {
        x = (x + dx / w).coerceIn(0f, 1f)
        y = (y + dy / h).coerceIn(0f, 1f)
        pan(cursorX.coerceIn(0f, width) - cursorX, cursorY.coerceIn(0f, height) - cursorY)
    }
    fun pan(dx: Float, dy: Float) {
        val extraX = ((w - width) / 2).coerceAtLeast(0f)
        val extraY = ((h - height) / 2).coerceAtLeast(0f)
        offsetX = (offsetX + dx).coerceIn(-extraX, extraX)
        offsetY = (offsetY + dy).coerceIn(-extraY, extraY)
    }
    fun resize(ratio: Float, px: Float, py: Float) {
        val relX = (px - left) / w
        val relY = (py - top) / h
        zoom = (zoom * ratio).coerceIn(1f, 5f)
        pan(px - left - relX * w, py - top - relY * h)
    }
    fun reset() {
        zoom = 1f
        offsetX = 0f
        offsetY = 0f
    }
}
