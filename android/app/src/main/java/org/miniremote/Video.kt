package org.miniremote

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.Surface
import org.json.JSONObject
import java.net.SocketException
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

private const val MAX_FRAME_SIZE = 8 * 1024 * 1024

/** The same worker owns the Peer, the decoder, and the direct input buffer. */
internal class Video(
    private val decoders: Decoders = Decoders(),
    private val report: (JSONObject) -> Unit
) {
    private val stopped = AtomicBoolean()
    @Volatile private var owner = 0L
    private val pending = LinkedBlockingDeque<JSONObject>(128)
    fun awaitingApproval() = owner != 0L && !stopped.get() && Native.run("waiting","owner" to owner).getBoolean("waiting")
    private val main = Handler(Looper.getMainLooper())
    private val wake = java.util.concurrent.Semaphore(0)
    private val frames = AtomicInteger()
    private val timing = DecodeTiming()
    private var codec: MediaCodec? = null
    private var inputPts = 0L
    private var awaitSince = 0L
    private var queuedSince = 0L
    private var firstFrameMs = 0L
    private var hevc = false
    private var epoch = 0L
    private var extended = false
    private var preferHevc = false
    private val info = MediaCodec.BufferInfo()
    @Volatile private var attempt = 0
    @Volatile private var accepting = false
    @Volatile private var visibleLease = 0L
    @Volatile private var awaiting: Pair<Long, Long>? = null

    // Software decoders may omit OnFrameRendered. Ignore texture updates from
    // a previous codec or a previous connection sharing the same Surface.
    @Synchronized fun presented(timestampNs: Long) {
        val first = awaiting
        if (first != null) {
            if (timestampNs < first.second) return
            awaiting = null
            pending.offer(command("rendered", "epoch" to first.first))
        }
        timing.display((System.nanoTime() - timestampNs) / 1000)
        frames.incrementAndGet()
    }

    private fun JSONObject.motion() = optString("op") == "mouse" && optInt("button") == 0
    @Synchronized fun post(value: JSONObject) {
        if (stopped.get() || !accepting) return
        val lease = visibleLease
        if (lease != 0L && !value.has("lease")) {
            when (value.optString("op")) {
                "mouse", "key", "text" -> value.put("lease", lease)
            }
        }
        val last = pending.peekLast()
        if (value.motion() && last != null && last.motion() && last.optLong("epoch") == value.optLong("epoch")) {
            // Remove that exact item only. The worker may already have consumed it.
            pending.removeLastOccurrence(last)
        }
        if (!pending.offer(value)) {
            if (value.optString("op") == "mouse" && value.optInt("button") == 0) return
            stop()
            report(fields("t" to "ended", "message" to "操作过多，连接已安全断开"))
        }
    }
    fun networkAvailable() { wake.release() }
    fun stop() {
        if (!stopped.getAndSet(true)) {
            accepting = false
            wake.release()
            if (owner != 0L) Native.run("cancel", "owner" to owner)
        }
    }
    private fun emit(data: JSONObject) {
        val current = attempt
        main.post {
            if (stopped.get() || attempt != current) return@post
            // Stamp input at UI enqueue time, never upgrade queued input when
            // the worker learns that control has moved to another session.
            when (data.optString("t")) {
                "connected" -> visibleLease = 0L
                "input_state" -> visibleLease = data.getJSONObject("status").getLong("version")
            }
            report(data)
        }
    }

    fun start(surface: Surface, login: JSONObject): Thread {
        owner = Native.run("begin").getLong("owner")
        return thread(name = "remote-view") { runSession(surface, login) }
    }
    private fun runSession(surface: Surface, login: JSONObject) {
        try {
            val frame = ByteBuffer.allocateDirect(MAX_FRAME_SIZE)
            preferHevc = login.optBoolean("allowHevc", true) && decoders.supportsHevc()
            val request = JSONObject(login.toString()).put("owner", owner)
            var canResume = false
            var lostAt = 0L
            var retries = 0
            var selectedSince = 0L
            while (!stopped.get()) {
                var lost = false
                try {
                    request.put("hevc", preferHevc)
                    val connected = Native.run(request)
                    request.remove("secret")
                    if (stopped.get()) break
                    emit(connected.put("t", "connected"))
                    val connectedAt = SystemClock.elapsedRealtime()
                    var sampleAt = connectedAt
                    firstFrameMs = 0
                    frames.set(0)
                    pending.clear()
                    while (!stopped.get()) {
                        dispatch(request)
                        decoding { drain() }
                        when (val n = Native.poll(frame)) {
                            -1 -> {
                                val m = Native.run("event")
                                when (m.getString("t")) {
                                    "ready" -> {
                                        accepting = false
                                        pending.clear()
                                        request.put("quality", m.getString("quality"))
                                        if (!decoding { configure(m, surface) }) continue
                                    }
                                    "selected" -> {
                                        accepting = true
                                        selectedSince = SystemClock.elapsedRealtime()
                                        if (firstFrameMs == 0L) firstFrameMs = selectedSince - connectedAt
                                        canResume = request.optString("mode") == "trusted"
                                        m.put("firstMs", firstFrameMs)
                                    }
                                    "desktop_pending" -> {
                                        accepting = false
                                        pending.clear()
                                        release()
                                    }
                                    "stats" -> {
                                        val now = SystemClock.elapsedRealtime()
                                        val elapsed = (now - sampleAt).coerceAtLeast(1)
                                        m.put("fps", (frames.getAndSet(0) * 1000L + elapsed / 2) / elapsed)
                                        val sample = timing.take()
                                        m.put("decodeMs",sample.decodeMs).put("displayMs",sample.displayMs)
                                            .put("discarded",sample.discarded)
                                        sampleAt = now
                                    }
                                }
                                emit(m)
                            }
                            0 -> Thread.sleep(if (codec == null) 10 else 4)
                            else -> decoding { queue(frame, n) }
                        }
                    }
                    return
                } catch (e: SocketException) {
                    lost = true
                    if (!canResume || stopped.get()) throw e
                    val now = SystemClock.elapsedRealtime()
                    if (lostAt == 0L || (selectedSince > lostAt && now - selectedSince > 5000)) {
                        lostAt = now
                        retries = 0
                    }
                    if (retries >= 5 || now - lostAt > 24_000L) error("网络未恢复，请检查地址后重新连接")
                    request.put("retry", true)
                    attempt++
                    emit(fields("t" to "retry", "attempt" to ++retries))
                } finally {
                    accepting = false
                    pending.clear()
                    runCatching { Native.run(if (lost) "lost" else "close") }
                    release()
                }
                if (stopped.get()) break
                // Only an interrupted trusted session can use the server's short
                // retry window. Do not issue a fresh login if that window expires.
                wake.drainPermits()
                if (stopped.get()) break
                wake.tryAcquire(listOf(1300L, 2300L, 3500L, 5000L, 6500L)[retries-1], TimeUnit.MILLISECONDS)
                if (SystemClock.elapsedRealtime() - lostAt > 24_000L) error("重连窗口已过，请手动连接")
            }
        } catch (e: Exception) {
            emit(fields("t" to "ended", "message" to (e.message ?: "连接已结束")))
        }
    }

    private fun dispatch(request: JSONObject) {
        for (i in 0 until 32) {
            val action = pending.poll() ?: break
            try {
                Native.run(action)
                if (action.optString("op") == "view") request.put("video", action.optJSONObject("video"))
            } catch (e: IllegalStateException) {
                if (action.optString("op") !in listOf("view", "text")) throw e
                emit(fields("t" to "notice", "message" to e.message, "request" to action.optLong("request",-1L)))
            }
        }
    }

    private inline fun decoding(block: () -> Unit): Boolean {
        try {
            block()
            return true
        } catch (e: Exception) {
            if (!hevc && !extended) throw e
            val wasHevc = hevc
            accepting = false
            if (wasHevc) preferHevc = false
            extended = false
            hevc = false
            pending.clear()
            release()
            Native.run("fallback", "epoch" to epoch)
            emit(fields("t" to "fallback", "avc" to wasHevc))
            return false
        }
    }
    private fun configure(m: JSONObject, surface: Surface) {
        release()
        epoch = m.getLong("epoch")
        hevc = m.optBoolean("hevc")
        val width = m.getInt("w")
        val height = m.getInt("h")
        val fps = m.optJSONObject("video")?.optInt("fps",30) ?: 30
        extended = width > 1920 || height > 1080 || fps > 30
        val decoder = if (extended) decoders.openExtended(hevc, width, height, fps, surface)
            else decoders.open(hevc, width, height, surface)
        codec = decoder
        m.put("hardware", decoder.codecInfo.isHardwareAccelerated)
        m.put("decoder", decoder.name)
        synchronized(this) { awaiting = epoch to System.nanoTime() }
        awaitSince = SystemClock.elapsedRealtime()
    }
    @Synchronized private fun release() {
        awaiting = null
        queuedSince = 0
        timing.take()
        val old = codec
        codec = null
        runCatching { old?.release() }
    }
    private fun drain() {
        val decoder = codec ?: return
        // Skip only fully decoded output, never compressed reference frames.
        // Keep the first frame for the Ready/Ack barrier.
        var newest = -1
        var pts = 0L
        var delayUs = 0L
        for (i in 0 until 8) {
            val index = decoder.dequeueOutputBuffer(info, 0)
            if (index == MediaCodec.INFO_TRY_AGAIN_LATER) break
            if (index < 0) continue
            if (newest >= 0) {
                decoder.releaseOutputBuffer(newest, false)
                timing.output(delayUs,true)
            }
            newest = index
            pts = info.presentationTimeUs
            delayUs = System.nanoTime()/1000 - pts
            queuedSince = 0
            if (awaiting != null) break
        }
        if (newest >= 0) {
            timing.output(delayUs,false)
            decoder.releaseOutputBuffer(newest, pts * 1000)
        }
        val now = SystemClock.elapsedRealtime()
        val timeout = if (hevc || extended) 2200L else 6000L
        check(awaiting == null || now - awaitSince < timeout) { "等待首帧显示超时" }
        check(queuedSince == 0L || now - queuedSince < timeout) { "解码器未能输出画面" }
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
        if (queuedSince == 0L) queuedSince = start
    }
}

internal open class Decoders {
    private val available by lazy { MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos }
    private fun candidates(type: String, width: Int, height: Int) = available.filter { codec ->
        !codec.isEncoder && !codec.isAlias && codec.supportedTypes.any { it.equals(type, true) } &&
            runCatching { codec.getCapabilitiesForType(type).videoCapabilities?.isSizeSupported(width, height) == true }
                .getOrDefault(false)
    }.sortedByDescending { it.isHardwareAccelerated }

    open fun supportsHevc() = candidates("video/hevc", 1920, 1080).any { it.isHardwareAccelerated }

    open fun open(hevc: Boolean, width: Int, height: Int, surface: Surface): MediaCodec =
        openCodec(hevc, width, height, null, surface)

    open fun openExtended(hevc: Boolean, width: Int, height: Int, fps: Int, surface: Surface): MediaCodec =
        openCodec(hevc, width, height, fps, surface)

    private fun openCodec(hevc: Boolean, width: Int, height: Int, fps: Int?, surface: Surface): MediaCodec {
        val type = if (hevc) "video/hevc" else "video/avc"
        val codecs = candidates(type, width, height)
        for (info in codecs) {
            if ((hevc || fps != null) && !info.isHardwareAccelerated) continue
            if (fps != null && !runCatching {
                    info.getCapabilitiesForType(type).videoCapabilities
                        ?.areSizeAndRateSupported(width, height, fps.toDouble()) == true
                }.getOrDefault(false)) continue
            val decoder = runCatching { MediaCodec.createByCodecName(info.name) }.getOrNull() ?: continue
            try {
                val format = MediaFormat.createVideoFormat(type, width, height)
                format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, MAX_FRAME_SIZE)
                if (fps != null) format.setInteger(MediaFormat.KEY_FRAME_RATE, fps)
                if (Build.VERSION.SDK_INT >= 30 && info.getCapabilitiesForType(type)
                        .isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)) {
                    format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
                }
                decoder.configure(format, surface, null, 0)
                decoder.start()
                return decoder
            } catch (_: Exception) {
                runCatching { decoder.release() }
            }
        }
        error("未找到可用的 ${if (hevc) "H.265" else "H.264"} 解码器")
    }
}
