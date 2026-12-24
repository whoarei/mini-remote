package org.miniremote

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.SurfaceTexture
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.widget.FrameLayout
import kotlin.math.abs

internal class RemoteDisplay(context: Context, private val remote: Remote) :
    FrameLayout(context), TextureView.SurfaceTextureListener {
    private val map = Geometry()
    private val texture = TextureView(context)
    private var surface: Surface? = null
    private var epoch = 0L
    private var touchEpoch = -1L
    private var multi = false
    private var drag = false
    private var lastWheel = 0f
    private var pinched = false
    private var acc = 0f
    private val cursor = object : View(context) {
        private val arrow = Path().apply {
            moveTo(0f, 0f); lineTo(2f, 21f); lineTo(7f, 16f)
            lineTo(11f, 24f); lineTo(15f, 22f); lineTo(11f, 14f)
            lineTo(18f, 14f); close()
        }
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        override fun onDraw(canvas: Canvas) {
            if (!remote.enabled) return
            canvas.save()
            canvas.translate(map.cursorX, map.cursorY)
            canvas.scale(resources.displayMetrics.density, resources.displayMetrics.density)
            paint.color = Color.BLACK
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = 2f
            canvas.drawPath(arrow, paint)
            paint.color = Color.WHITE
            paint.style = Paint.Style.FILL
            canvas.drawPath(arrow, paint)
            canvas.restore()
        }
    }
    init {
        setBackgroundColor(Color.BLACK)
        texture.isOpaque = false
        texture.surfaceTextureListener = this
        addView(texture)
        addView(cursor)
        keepScreenOn = true
    }
    override fun onSurfaceTextureAvailable(t: SurfaceTexture, w: Int, h: Int) {
        surface = Surface(t).also { remote.start(it) }
    }
    override fun onSurfaceTextureSizeChanged(t: SurfaceTexture, w: Int, h: Int) = Unit
    override fun onSurfaceTextureUpdated(t: SurfaceTexture) = remote.video.presented(t.timestamp)
    override fun onSurfaceTextureDestroyed(t: SurfaceTexture): Boolean {
        remote.finish()
        surface?.release()
        surface = null
        return true
    }
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w,h,oldw,oldh)
        map.width = w.toFloat()
        map.height = h.toFloat()
        reset()
    }
    fun update(epoch: Long, w: Int, h: Int, enabled: Boolean) {
        if (this.epoch != epoch) {
            this.epoch = epoch
            drag = false
            map.imageWidth = w
            map.imageHeight = h
            map.x = .5f
            map.y = .5f
            reset()
        }
        cursor.visibility = if (enabled) VISIBLE else INVISIBLE
        cursor.invalidate()
    }
    fun reset() {
        map.reset()
        paintImage()
    }
    private fun paintImage() {
        if (width == 0 || height == 0) return
        texture.setTransform(Matrix().apply {
            setScale(map.w / width, map.h / height)
            postTranslate(map.left, map.top)
        })
        cursor.invalidate()
    }
    fun echo(x: Int, y: Int) {
        map.x = x / 65535f
        map.y = y / 65535f
        cursor.invalidate()
    }
    private fun mouse(button: Int, down: Boolean) {
        if (touchEpoch != epoch || !remote.enabled) return
        remote.video.post(command("mouse", "epoch" to epoch, "button" to button,
            "x" to map.remoteX, "y" to map.remoteY, "down" to down))
        cursor.invalidate()
    }
    private fun target(e: MotionEvent) = !remote.direct || map.direct(e.x, e.y)
    private fun press(e: MotionEvent, button: Int) {
        if (!multi && target(e)) {
            mouse(button, true)
            mouse(button, false)
        }
    }
    private val gestures = GestureDetector(context, object: GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onSingleTapUp(e: MotionEvent): Boolean { press(e, 1); return true }
        override fun onLongPress(e: MotionEvent) { if (!drag) press(e, 3) }
        override fun onDoubleTapEvent(e: MotionEvent): Boolean {
            if (multi) return true
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> if (target(e)) {
                    drag = true
                    mouse(1, true)
                }
                MotionEvent.ACTION_MOVE -> if (drag) move(e)
            }
            return true
        }
        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
            if (!multi) {
                if (remote.direct && map.zoom > 1f) {
                    map.pan(-dx, -dy)
                    paintImage()
                } else move(e2)
            }
            return true
        }
    })
    private var lastX = 0f
    private var lastY = 0f
    private fun move(e: MotionEvent) {
        if (remote.direct) {
            if (!map.direct(e.x, e.y)) return
        } else map.move((e.x - lastX) * 1.35f, (e.y - lastY) * 1.35f)
        mouse(0, false)
        paintImage()
    }
    private val pinch = ScaleGestureDetector(context, object: ScaleGestureDetector.SimpleOnScaleGestureListener() {
        override fun onScale(detector: ScaleGestureDetector): Boolean {
            pinched = true
            map.resize(detector.scaleFactor, detector.focusX, detector.focusY)
            paintImage()
            return true
        }
    }).apply { isQuickScaleEnabled = false }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        if (!remote.enabled) return true
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                touchEpoch = epoch
                multi = false
                pinched = false
                acc = 0f
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                multi = true
                if (drag) { mouse(1,false); drag = false }
                if (e.pointerCount == 3) remote.typing = true
                lastWheel = (e.y + e.getY(1)) / 2
            }
        }
        pinch.onTouchEvent(e)
        gestures.onTouchEvent(e)
        if (e.pointerCount == 2 && e.actionMasked == MotionEvent.ACTION_MOVE && !pinched) {
            val y = (e.y + e.getY(1)) / 2
            acc += y - lastWheel
            lastWheel = y
            if (abs(acc) > resources.displayMetrics.density * 18f) {
                mouse(if (acc < 0f) 5 else 4, true)
                acc = 0f
            }
        }
        if (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL) {
            if (drag) mouse(1, false)
            drag = false
        }
        lastX = e.x
        lastY = e.y
        return true
    }
}
