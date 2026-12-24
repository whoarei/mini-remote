package org.miniremote

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface
import org.json.JSONObject
import java.nio.ByteBuffer
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread

/** Only this worker enters the native Peer or touches the decoder's buffers. */
internal class Video(private val report: (JSONObject) -> Unit) {
    private val stopped = AtomicBoolean()
    private val pending = ArrayBlockingQueue<JSONObject>(128)
    private val main = Handler(Looper.getMainLooper())
    private var codec: MediaCodec? = null
    private var inputPts = 0L
    @Volatile private var awaiting: Pair<Long, Long>? = null

    // Software codecs on API 29 may never send OnFrameRendered. The texture
    // timestamp proves that Android actually latched an output of this epoch.
    @Synchronized fun presented(timestampNs: Long) {
        val (epoch, firstNs) = awaiting ?: return
        if (timestampNs < firstNs) return
        awaiting = null
        post(command("rendered", "epoch" to epoch))
    }
    private val info = MediaCodec.BufferInfo()
    private var waitSince = 0L

    fun post(value: JSONObject) {
        if (!stopped.get() && !pending.offer(value)) {
            stop()
            report(fields("t" to "ended", "message" to "操作过多，连接已安全断开"))
        }
    }
    fun stop() {
        if (!stopped.getAndSet(true)) Native.run("cancel")
    }
    private fun emit(data: JSONObject) {
        main.post { if (!stopped.get()) report(data) }
    }

    fun start(surface: Surface, login: JSONObject) = thread(name = "remote-view") {
        try {
            val connected = Native.run(login)
            emit(connected.put("t", "connected"))
            val frame = ByteBuffer.allocateDirect(4 * 1024 * 1024)
            while (!stopped.get()) {
                for (i in 0 until 32) {
                    val action = pending.poll() ?: break
                    try {
                        Native.run(action)
                    } catch (e: Exception) {
                        if (action.optString("op") !in listOf("view", "text")) throw e
                        emit(fields("t" to "notice", "message" to e.message))
                    }
                }
                drain()
                val n = Native.poll(frame)
                when {
                    n < 0 -> {
                        val m = Native.run("event")
                        when (m.getString("t")) {
                            "ready" -> configure(m, surface)
                            "desktop_pending" -> release()
                        }
                        emit(m)
                    }
                    n > 0 -> queue(frame, n)
                    else -> Thread.sleep(3)
                }
            }
        } catch (e: Exception) {
            emit(fields("t" to "ended", "message" to (e.message ?: "连接已结束")))
        } finally {
            runCatching { Native.run("close") }
            release()
        }
    }
    private fun configure(m: JSONObject, surface: Surface) {
        release()
        val epoch = m.getLong("epoch")
        val format = MediaFormat.createVideoFormat("video/avc", m.getInt("w"), m.getInt("h"))
        format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
        if (Build.VERSION.SDK_INT >= 30) format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        val decoder = MediaCodec.createDecoderByType("video/avc")
        codec = decoder
        decoder.configure(format, surface, null, 0)
        synchronized(this) { awaiting = epoch to System.nanoTime() }
        decoder.start()
        waitSince = SystemClock.elapsedRealtime()
    }
    private fun release() {
        synchronized(this) { awaiting = null }
        val old = codec
        codec = null
        runCatching { old?.release() }
    }
    private fun drain() {
        val decoder = codec ?: return
        for (i in 0 until 8) {
            val index = decoder.dequeueOutputBuffer(info, 0)
            if (index == MediaCodec.INFO_TRY_AGAIN_LATER) break
            if (index >= 0) {
                decoder.releaseOutputBuffer(index, info.presentationTimeUs * 1000)
                waitSince = SystemClock.elapsedRealtime()
            }
        }
        check(awaiting?.let { System.nanoTime() - it.second < 6_000_000_000L } != false) { "等待首帧显示超时" }
        check(SystemClock.elapsedRealtime() - waitSince < 6000) { "解码器未能输出画面" }
    }
    private fun queue(frame: ByteBuffer, size: Int) {
        val decoder = checkNotNull(codec)
        val start = SystemClock.elapsedRealtime()
        var index: Int
        do {
            drain()
            index = decoder.dequeueInputBuffer(3000)
            check(SystemClock.elapsedRealtime() - start < 500) { "解码器繁忙" }
        } while (index < 0)
        val input = checkNotNull(decoder.getInputBuffer(index))
        frame.clear()
        frame.limit(size)
        check(input.capacity() >= size) { "设备解码缓冲区不足" }
        input.clear()
        input.put(frame)
        inputPts = maxOf(inputPts + 1, System.nanoTime() / 1000)
        decoder.queueInputBuffer(index, 0, size, inputPts, 0)
    }
}
