package org.miniremote

import android.content.Context
import androidx.core.graphics.withTranslation
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.SurfaceTexture
import android.view.GestureDetector
import android.view.MotionEvent
import android.view.InputDevice
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.widget.FrameLayout
import kotlin.math.abs

// Constructed by the Compose AndroidView factory, never inflated from XML.
@android.annotation.SuppressLint("ViewConstructor")
internal class RemoteDisplay(context: Context, private val remote: Remote) :
    FrameLayout(context), TextureView.SurfaceTextureListener {
    private val map = Geometry()
    private val texture = TextureView(context)
    private var surface: Surface? = null
    private var epoch = 0L
    private var touchEpoch = -1L
    private val mouseGate = MouseGate()
    private var claimButtonDown = false
    private var multi = false
    private var drag = false
    private var touching = false
    private var lastTime = 0L
    private var zoomWindow: android.widget.Magnifier? = null
    val idle get() = !touching && !drag && !remote.holding && buttons == 0
    fun refreshPointer() = cursor.invalidate()
    private fun dismissLens() { zoomWindow?.dismiss(); zoomWindow = null }
    private fun showLens() {
        if (!remote.lens || multi || !isAttachedToWindow || !remote.enabled) return
        val density = resources.displayMetrics.density
        val x = map.cursorX.coerceIn(0f,width.toFloat())
        val y = map.cursorY.coerceIn(0f,height.toFloat())
        val offset = 76f * density
        val top = if (y < 116f * density) y + offset else y - offset
        val lens = zoomWindow ?: android.widget.Magnifier.Builder(this)
            .setSize((132*density).toInt(), (76*density).toInt())
            .setCornerRadius(16*density).setInitialZoom(2.5f).build().also { zoomWindow = it }
        lens.show(x,y,x,top)
    }
    fun virtualButton(code: Int) {
        if (!remote.enabled || touching || drag || buttons != 0 || code !in 1..3 || epoch != remote.epoch) return
        if (!remote.ownsInput) {
            if (remote.canClaim && code == 1) remote.requestControl("claim")
            return
        }
        if (remote.holding) return
        touchEpoch = epoch
        mouse(code,true)
        mouse(code,false)
    }
    fun toggleHold() {
        if (!remote.enabled || !remote.ownsInput || buttons != 0 || touching || drag || epoch != remote.epoch) return
        touchEpoch = epoch
        remote.holding = !remote.holding
        mouse(1,remote.holding)
    }
    private var click = false
    private val fingers = TwoFingers(resources.displayMetrics.density)
    private val cursor = object : View(context) {
        private val arrow = Path().apply {
            moveTo(0f, 0f); lineTo(2f, 21f); lineTo(7f, 16f)
            lineTo(11f, 24f); lineTo(15f, 22f); lineTo(11f, 14f)
            lineTo(18f, 14f); close()
        }
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        override fun onDraw(canvas: Canvas) {
            if (!remote.enabled) return
            canvas.withTranslation(map.cursorX, map.cursorY) {
                val scale = resources.displayMetrics.density * remote.pointerSize
                scale(scale,scale)
                paint.color = Color.BLACK
                paint.style = Paint.Style.STROKE
                paint.strokeWidth = 2f
                drawPath(arrow, paint)
                paint.color = Color.WHITE
                paint.style = Paint.Style.FILL
                drawPath(arrow, paint)
            }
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
        dismissLens()
        remote.finish()
        surface?.release()
        surface = null
        return true
    }
    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        super.onSizeChanged(w,h,oldw,oldh)
        if (!idle) remote.release()
        map.viewport(w,h)
        paintImage()
    }
    fun update(epoch: Long, w: Int, h: Int, enabled: Boolean, focusInput: Boolean) {
        if (this.epoch != epoch || map.mode != remote.picture) {
            this.epoch = epoch
            cancelInput()
            map.imageWidth = w
            map.imageHeight = h
            map.x = .5f
            map.y = .5f
            reset()
        }
        map.typingFocus(focusInput && enabled)
        paintImage()
        cursor.visibility = if (enabled) VISIBLE else INVISIBLE
        cursor.invalidate()
    }
    fun reset() {
        map.reset(remote.picture)
        if (remote.savedZoom != 1f) map.resize(remote.savedZoom,width/2f,height/2f)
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
        // Remote positions can lag several touch samples behind a held button.
        if (drag || buttons != 0 || remote.holding || touching) return
        map.x = x / 65535f
        map.y = y / 65535f
        if (remote.picture == PictureMode.FOLLOW) {
            map.reveal()
            paintImage()
        } else cursor.invalidate()
    }
    private fun mouse(button: Int, down: Boolean) {
        if (touchEpoch != epoch || !remote.enabled || !remote.ownsInput) return
        if (button != 0 && down) remote.mousePressed()
        remote.video.post(command("mouse", "epoch" to epoch, "button" to button,
            "x" to map.remoteX, "y" to map.remoteY, "down" to down))
        cursor.invalidate()
    }
    private fun target(e: MotionEvent) = !remote.direct ||
        if (remote.ownsInput) map.direct(e.x, e.y) else map.contains(e.x, e.y)
    private fun press(e: MotionEvent, button: Int) {
        if (!multi && target(e)) {
            mouse(button, true)
            mouse(button, false)
        }
    }
    private val gestures = GestureDetector(context, object: GestureDetector.SimpleOnGestureListener() {
        override fun onDown(e: MotionEvent) = true
        override fun onSingleTapUp(e: MotionEvent): Boolean {
            click = !multi && touchEpoch == epoch && target(e)
            return true
        }
        override fun onLongPress(e: MotionEvent) { if (!drag) press(e, 3) }
        override fun onDoubleTapEvent(e: MotionEvent): Boolean {
            if (multi) return true
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> if (target(e)) {
                    drag = true
                    mouse(1, true)
                }
            }
            return true
        }
        override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
            if (!multi && !drag) {
                if (remote.direct && map.cropped) {
                    map.pan(-dx, -dy)
                    paintImage()
                } else move(e2)
            }
            return true
        }
    })
    private var lastX = 0f
    private var lastY = 0f
    private fun move(e: MotionEvent, release: Boolean = false) {
        if (!remote.ownsInput) return
        if (remote.direct) {
            if (drag) map.dragTo(e.x, e.y)
            else if (!map.direct(e.x, e.y)) return
        } else {
            val dx = e.x - lastX
            val dy = e.y - lastY
            val gain = remote.sensitivity * if (remote.fine)
                motionScale(dx,dy,e.eventTime-lastTime,resources.displayMetrics.density) else 1f
            map.move(dx*gain,dy*gain)
        }
        // The reliable button-up must carry the final point, even if MOVE was coalesced.
        mouse(if (release) 1 else 0, false)
        paintImage()
        if (!release) showLens()
    }
    override fun performClick(): Boolean {
        super.performClick()
        if (!remote.enabled) return false
        if (!remote.ownsInput) {
            if (remote.canClaim) remote.requestControl("claim")
            return true
        }
        touchEpoch = epoch
        mouse(1, true)
        mouse(1, false)
        return true
    }

    private var buttons = 0
    private var wheel = 0f
    fun ownershipChanged(owner: Boolean) {
        val activate = owner && mouseGate.claiming
        cancelInput()
        mouseGate.active = activate
    }
    fun cancelInput() {
        mouseGate.leave()
        touching = false
        remote.holding = false
        dismissLens()
        touchEpoch = -1
        buttons = 0
        wheel = 0f
        click = false
        fingers.cancel()
        drag = false
        multi = true
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)) return externalMouse(event)
        return super.onGenericMotionEvent(event)
    }

    private fun externalMouse(e: MotionEvent): Boolean {
        if (!remote.enabled || remote.holding || touching) return false
        if (!hasWindowFocus() || e.actionMasked == MotionEvent.ACTION_CANCEL) {
            claimButtonDown = false
            if (buttons != 0) remote.release() else mouseGate.leave()
            return true
        }
        if (e.actionMasked == MotionEvent.ACTION_HOVER_EXIT) {
            if (buttons == 0) mouseGate.leave()
            return true
        }
        val inside = map.contains(e.x, e.y)
        touchEpoch = epoch
        // Release even after dragging into the letterbox. Never press there.
        val current = e.buttonState
        // Some mice emit both ACTION_DOWN and ACTION_BUTTON_PRESS. The
        // acknowledgement may arrive between those two events.
        if (claimButtonDown) {
            if (current and MotionEvent.BUTTON_PRIMARY == 0) claimButtonDown = false
            if (!inside) mouseGate.leave()
            if (e.actionMasked != MotionEvent.ACTION_MOVE && e.actionMasked != MotionEvent.ACTION_HOVER_MOVE)
                return true
        }
        if (!remote.ownsInput) {
            if (!inside) mouseGate.leave()
            else if (remote.canClaim && !mouseGate.claiming &&
                current and MotionEvent.BUTTON_PRIMARY != 0 &&
                (e.actionMasked == MotionEvent.ACTION_DOWN || e.actionMasked == MotionEvent.ACTION_BUTTON_PRESS)) {
                mouseGate.claiming = true
                claimButtonDown = true
                remote.requestControl("claim")
            }
            return true
        }
        for (button in 1..3) {
            val flag = when (button) {
                1 -> MotionEvent.BUTTON_PRIMARY
                2 -> MotionEvent.BUTTON_TERTIARY
                else -> MotionEvent.BUTTON_SECONDARY
            }
            if (buttons and flag != 0 && current and flag == 0) {
                if (inside) map.direct(e.x, e.y)
                mouse(button,false)
                buttons = buttons and flag.inv()
            } else if (inside && buttons and flag == 0 && current and flag != 0 &&
                e.actionMasked in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_BUTTON_PRESS)) {
                buttons = buttons or flag
                mouseGate.active = true
                map.direct(e.x, e.y)
                mouse(button,true)
            }
        }
        if (!inside) {
            if (buttons == 0) mouseGate.leave()
            return false
        }
        if (e.actionMasked == MotionEvent.ACTION_SCROLL) {
            if (!mouseGate.active) return true
            map.direct(e.x,e.y)
            wheel += e.getAxisValue(MotionEvent.AXIS_VSCROLL).coerceIn(-8f,8f)
            val steps = wheel.toInt()
            repeat(abs(steps)) { mouse(if (steps > 0) 4 else 5,true) }
            wheel -= steps
        } else if (e.actionMasked == MotionEvent.ACTION_HOVER_MOVE || e.actionMasked == MotionEvent.ACTION_MOVE) {
            val scale = resources.displayMetrics.density
            if (buttons != 0 || mouseGate.move((e.x/scale).toInt(), (e.y/scale).toInt(),
                                                e.eventTime, remote.mouseDelay)) {
                map.direct(e.x,e.y)
                mouse(0,false)
            }
        }
        return true
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        if (!remote.enabled) return true
        if (e.isFromSource(InputDevice.SOURCE_MOUSE)) return externalMouse(e)
        if (buttons != 0) return true
        if (e.actionMasked == MotionEvent.ACTION_DOWN) mouseGate.leave()
        if (e.actionMasked == MotionEvent.ACTION_DOWN) touching = true
        if (remote.holding) {
            // A latched press consumes exactly one stroke. It cannot also generate a tap.
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    multi = false
                    if (remote.direct) {
                        if (map.direct(e.x,e.y)) mouse(0,false) else remote.release()
                    }
                }
                MotionEvent.ACTION_MOVE, MotionEvent.ACTION_UP -> {
                    val up = e.actionMasked == MotionEvent.ACTION_UP
                    if (remote.direct) {
                        map.dragTo(e.x,e.y)
                        mouse(if (up) 1 else 0,false)
                        if (!up) showLens()
                    } else move(e,up)
                    if (up) cancelInput()
                }
                MotionEvent.ACTION_POINTER_DOWN, MotionEvent.ACTION_CANCEL -> remote.release()
            }
            lastX = e.x; lastY = e.y; lastTime = e.eventTime
            return true
        }
        if (!touching) return true
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                touchEpoch = epoch
                multi = false
                fingers.cancel()
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                multi = true
                dismissLens()
                if (drag) { mouse(1,false); drag = false }
                if (e.pointerCount == 2 && touchEpoch == epoch) {
                    fingers.begin(map,remote.direct,e.x,e.y,e.getX(1),e.getY(1))
                } else {
                    fingers.cancel()
                    if (e.pointerCount == 3) remote.openKeyboard()
                }
            }
        }
        gestures.onTouchEvent(e)
        if (click) {
            click = false
            performClick()
        }
        if (e.actionMasked == MotionEvent.ACTION_POINTER_UP) {
            remote.rememberZoom(map.zoom)
            fingers.cancel()
        }
        if (e.pointerCount == 2 && e.actionMasked == MotionEvent.ACTION_MOVE && touchEpoch == epoch) {
            val steps = fingers.move(map,e.x,e.y,e.getX(1),e.getY(1))
            repeat(abs(steps)) { mouse(if (steps < 0) 5 else 4, true) }
            paintImage()
        }
        // GestureDetector recognises the second press. Track the rest ourselves,
        // including moves after its long-press timeout. CANCEL has no valid endpoint.
        if (drag) when (e.actionMasked) {
            MotionEvent.ACTION_MOVE -> move(e)
            MotionEvent.ACTION_UP -> { move(e, release = true); drag = false }
            MotionEvent.ACTION_CANCEL -> { mouse(1, false); drag = false }
        }
        if (e.actionMasked == MotionEvent.ACTION_UP || e.actionMasked == MotionEvent.ACTION_CANCEL) {
            touching = false
            dismissLens()
        }
        lastTime = e.eventTime
        lastX = e.x
        lastY = e.y
        return true
    }
}
