package org.miniremote

import android.content.Intent
import androidx.test.platform.app.InstrumentationRegistry
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test
import java.util.UUID
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

class ProtocolTest {
    private val context = InstrumentationRegistry.getInstrumentation().targetContext
    private val password = UUID.randomUUID().toString()
    private val results = LinkedBlockingQueue<JSONObject>()
    private var video = Video { results.offer(it) }

    @Before fun init() {
        Native.prepare(context)
        Native.run("events")
    }
    private fun await(kind: String): JSONObject {
        while (true) {
            val response = results.poll(23, TimeUnit.SECONDS)
                ?: error("Timeout waiting for $kind " + Native.run("events"))
            if (response.optString("t") == kind) return response
            if (response.optString("t") == "ended") error("$response " + Native.run("events"))
        }
    }

    private fun remote(fixture: JSONObject, mode: String, hd: Boolean = false, uhd: Boolean = false,
                       block: (JSONObject) -> Unit) {
        val inst = InstrumentationRegistry.getInstrumentation()
        val activity = inst.startActivitySync(Intent(context, LabActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as LabActivity
        activity.video = video
        val surface = checkNotNull(activity.surface.poll(6, TimeUnit.SECONDS))
        val login = command("open", "mode" to mode, "ip" to fixture.getString("ip"),
            "port" to fixture.getInt("port"), "secret" to password, "quality" to "standard")
        if (uhd) {
            login.put("quality", wireQuality("auto"))
            login.put("video", videoOptions(true, 60, "auto"))
        }
        if (mode == "trusted") login.put("host", fixture.getString("host"))
        val worker = video.start(surface, login)
        try {
            val ready = await("ready")
            assertEquals(if (hd) 1920 else 320, ready.getInt("w"))
            assertEquals(if (hd) 1080 else 180, ready.getInt("h"))
            android.util.Log.i("RemoteLab", "decoder=" + ready.optString("decoder") + " hw=" + ready.optBoolean("hardware") + " hevc="+ready.optBoolean("hevc"))
            val selected = await("selected")
            assertEquals(1, selected.getInt("id"))
            block(selected)
        } finally {
            video.stop()
            worker.join(3000)
            surface.release()
            inst.runOnMainSync { activity.finish() }
            assertFalse(worker.isAlive)
        }
    }

    private fun observed(): List<JSONObject> {
        val list = Native.run("events").getJSONArray("events")
        return (0 until list.length()).map { list.getJSONObject(it) }
    }
    // build/test-relay-native.py supplies a fresh, isolated Xvfb desktop.
    // Keep temporary credentials out of instrumentation arguments and logs.
    @Test fun relayDesktop() {
        if (InstrumentationRegistry.getArguments().getString("relay") != "1") return
        val file = java.io.File(context.dataDir, "relay-test.json")
        val supplied = try { org.json.JSONArray(file.readText()) } finally { file.delete() }
        val bytes = android.util.Base64.decode(supplied.getString(2), android.util.Base64.DEFAULT)
        val image = android.graphics.BitmapFactory.decodeByteArray(bytes,0,bytes.size)
        val scanned = try { decodeTarget(image) } finally { image.recycle() }
        assertTrue(scanned.relay == supplied.getString(0))
        val target = RelayTarget.parse(checkNotNull(scanned.relay))
        val inst = InstrumentationRegistry.getInstrumentation()
        val activity = inst.startActivitySync(Intent(context, LabActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as LabActivity
        activity.video = video
        val surface = checkNotNull(activity.surface.poll(6, TimeUnit.SECONDS))
        val login = command("open", "mode" to "password", "ip" to target.ip, "relay" to target.code,
            "host" to target.binding, "expected" to target.peer, "secret" to supplied.getString(1),
            "quality" to "high", "allowHevc" to false)
        val worker = video.start(surface, login)
        try {
            assertEquals(target.peer, await("connected").getString("peer"))
            val ready = await("ready")
            assertEquals(640, ready.getInt("w"))
            assertEquals(480, ready.getInt("h"))
            val epoch = await("selected").getLong("epoch")
            for (down in listOf(true, false)) {
                video.post(command("mouse", "epoch" to epoch, "x" to 16384, "y" to 32768,
                    "button" to 1, "down" to down))
                video.post(command("key", "epoch" to epoch, "scan" to 30, "down" to down))
            }
            await("stats")
        } finally {
            video.stop()
            worker.join(3000)
            surface.release()
            inst.runOnMainSync { activity.finish() }
            assertFalse(worker.isAlive)
        }
    }
    @Test fun fullHdStream() {
        val seconds = InstrumentationRegistry.getArguments().getString("duration")?.toIntOrNull()?.coerceIn(2,1800) ?: 3
        val host = Native.run("fixture", "secret" to password, "hd" to true, "seconds" to seconds + 40)
        remote(host, "password", hd = true) { selected ->
            val start = android.os.SystemClock.elapsedRealtime()
            val samples = mutableListOf<Int>()
            var reportAt = 0L
            var peak = 0
            do {
                val stats = await("stats")
                val time = (android.os.SystemClock.elapsedRealtime() - start) / 1000
                samples.add(stats.getInt("fps"))
                if (time >= reportAt || time >= seconds) {
                    val pss = android.os.Debug.getPss().toInt()
                    peak = maxOf(pss, peak)
                    android.util.Log.i("RemoteLab", "HD t=$time first=" + selected.getLong("firstMs") +
                        " fps=" + samples.average() + " rtt=" + stats.getInt("rtt") +
                        " kbps=" + stats.getLong("kbps") + " pss=$pss peak=$peak")
                    reportAt = time + 60
                }
            } while (android.os.SystemClock.elapsedRealtime() - start < seconds * 1000L)
            assertTrue(samples.any { it > 0 })
            assertTrue(samples.takeLast(3).any { it > 0 })
        }
    }

    @Test fun unavailable4kDecoderFallsBackWithoutEnablingInputEarly() {
        val attempts = mutableListOf<Triple<Int, Int, Int>>()
        val decoder = object : Decoders() {
            override fun supportsHevc() = false
            override fun openExtended(hevc: Boolean, width: Int, height: Int, fps: Int,
                                      surface: android.view.Surface): android.media.MediaCodec {
                attempts.add(Triple(width, height, fps))
                error("4K unavailable in this fixture")
            }
        }
        video = Video(decoder) { results.offer(it) }
        val host = Native.run("fixture", "secret" to password, "uhd" to true)
        remote(host, "password", hd = true, uhd = true) {
            assertEquals(listOf(Triple(3840, 2160, 60), Triple(3840, 2160, 30)), attempts)
            assertEquals(3, it.getInt("epoch"))
            val fallbacks = observed().filter { event -> event.optString("t") == "fallback" }
            assertEquals(listOf(1, 2), fallbacks.map { event -> event.getInt("epoch") })
        }
    }

    @Test fun hevcDecoderFailureRequestsOneAvcFallback() {
        var sawHevc = false
        val decoder = object : Decoders() {
            override fun supportsHevc() = true
            override fun open(hevc: Boolean, width: Int, height: Int, surface: android.view.Surface): android.media.MediaCodec {
                if (hevc) { sawHevc = true; error("deliberately unavailable") }
                return super.open(false,width,height,surface)
            }
        }
        video = Video(decoder) { results.offer(it) }
        remote(Native.run("fixture","secret" to password,"hevc" to true), "password") {
            assertTrue(sawHevc)
            assertEquals(2, it.getInt("epoch"))
            assertEquals(1, observed().count { event -> event.optString("t") == "fallback" })
        }
    }

    @Test fun hevcStreamDecodes() {
        // Deliberately exercise a software codec in the lab. A real phone only advertises hardware HEVC.
        val decoder = object : Decoders() {
            override fun supportsHevc() = true
            override fun open(hevc: Boolean, width: Int, height: Int, surface: android.view.Surface): android.media.MediaCodec {
                check(hevc)
                val codec = android.media.MediaCodec.createDecoderByType("video/hevc")
                codec.configure(android.media.MediaFormat.createVideoFormat("video/hevc", width, height),surface,null,0)
                codec.start()
                return codec
            }
        }
        video = Video(decoder) { results.offer(it) }
        remote(Native.run("fixture","secret" to password,"hevc" to true), "password") {
            assertEquals(1, it.getInt("epoch"))
        }
    }

    private fun interrupted(revoke: Boolean) {
        val host = Native.run("fixture","secret" to password,"trust" to true,"disconnect" to true,"revoke" to revoke)
        remote(host, "enroll") {}
        results.clear()
        video = Video { results.offer(it) }
        remote(host, "trusted") {
            await("retry")
            video.post(command("key","scan" to 28, "epoch" to 1, "down" to true))
            video.networkAvailable()
            if (revoke) {
                assertTrue(await("ended").getString("message").contains("移除"))
            } else {
                await("selected")
                assertFalse(observed().any { it.optString("t") == "observed" })
            }
        }
        if (!revoke) Native.run("forget","host" to host.getString("host"))
    }
    @Test fun trustedSessionRestartsAfterTransportLoss() = interrupted(false)
    @Test fun revokedTrustStopsRetries() = interrupted(true)
    @Test fun passwordLoginDoesNotRetry() {
        remote(Native.run("fixture","secret" to password,"disconnect" to true),"password") {
            while (true) {
                val e = results.poll(10,TimeUnit.SECONDS) ?: error("没有收到结束通知")
                assertNotEquals("retry",e.optString("t"))
                if (e.optString("t") == "ended") break
            }
            assertFalse(observed().any { it.optString("t") == "retry_login" })
        }
    }
    @Test fun remoteStopNeverReconnects() {
        val host = Native.run("fixture","secret" to password,"trust" to true,"stop" to true)
        remote(host,"enroll") {}
        results.clear()
        video = Video { results.offer(it) }
        remote(host,"trusted") { assertTrue(await("ended").getString("message").contains("结束")) }
        Native.run("forget","host" to host.getString("host"))
    }

    @Test fun stage2InputAndScreenBarrier() {
        remote(Native.run("fixture", "secret" to password), "password") { first ->
            val epoch = first.getLong("epoch")
            video.post(command("mouse", "epoch" to epoch, "x" to 65535, "y" to 38, "button" to 1, "down" to true))
            video.post(command("release"))
            video.post(command("key", "epoch" to epoch, "scan" to 28, "down" to true))
            video.post(command("key", "epoch" to epoch, "scan" to 28, "down" to false))
            Thread.sleep(300)
            video.post(command("view", "id" to 2, "quality" to "smooth", "epoch" to epoch))
            val ready = await("ready")
            assertEquals("smooth", ready.getString("quality"))
            assertEquals(2, await("selected").getInt("id"))
            video.post(command("key", "epoch" to epoch, "scan" to 29, "down" to true))
            Thread.sleep(200)
            val input = observed().filter { it.optString("t") == "observed" }.map { it.getJSONObject("input") }
            assertEquals(3, input.size)
            assertEquals(65535, input.first().getInt("x"))
            assertFalse(input.last().getBoolean("down"))
        }
    }

    @Test fun releasingAndReclaimingConsumesTheFirstTap() {
        withDisplay { remote, pane ->
            assertTrue(remote.ownsInput)
            val old = remote.controlVersion
            assertTrue(old > 0)
            inst.runOnMainSync { remote.requestControl("yield") }
            waitFor("已释放控制") { remote.canClaim }
            observed()
            inst.runOnMainSync {
                remote.key(30)
                pane.performClick()
            }
            waitFor("重新取得控制权") { remote.ownsInput }
            assertTrue(remote.controlVersion > old)
            inst.runOnMainSync {
                remote.video.post(command("key", "epoch" to remote.epoch, "lease" to old,
                    "scan" to 28, "down" to true))
                pane.performClick()
            }
            Thread.sleep(400)
            val input = observed().filter { it.optString("t") == "observed" }.map { it.getJSONObject("input") }
            assertEquals(listOf(true, false), input.map { it.getBoolean("down") })
            assertTrue(input.all { it.getString("t") == "mouse" && it.getLong("lease") == remote.controlVersion })
        }
    }

    @Test fun stage3EnrollAndTrustedReconnect() {
        val host = Native.run("fixture", "secret" to password, "trust" to true)
        remote(host, "enroll") {}
        results.clear()
        video = Video { results.offer(it) }
        remote(host, "trusted") {}
        Native.run("forget", "host" to host.getString("host"))
    }

    @Test fun stage4TextAndSoundSelection() {
        remote(Native.run("fixture", "secret" to password), "password") { first ->
            video.post(command("sound", "volume" to 80))
            for ((i, action) in listOf("input", "push", "pull").withIndex()) {
                val text = if (action == "pull") "" else "mrtest Remote021 中文输入测试"
                video.post(command("text", "epoch" to first.getLong("epoch"), "request" to i + 1,
                    "action" to action, "value" to text))
                val result = await("text_result")
                assertEquals("ok", result.getString("status"))
                assertEquals(text, result.getString("value"))
            }
            Thread.sleep(500)
            video.post(command("sound", "volume" to 0))
            Thread.sleep(200)
            val states = observed().filter { it.optString("t") == "sound" }.map { it.getBoolean("enabled") }
            assertTrue(states.contains(true))
            assertFalse(states.last())
        }
    }

    private val inst get() = InstrumentationRegistry.getInstrumentation()

    private fun waitFor(description: String, condition: () -> Boolean) {
        val until = System.nanoTime() + 12_000_000_000L
        while (System.nanoTime() < until) {
            var ready = false
            inst.runOnMainSync { ready = condition() }
            if (ready) return
            Thread.sleep(40)
        }
        error("等待 $description 超时")
    }
    private fun launch(): MainActivity {
        val activity = inst.startActivitySync(Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as MainActivity
        waitFor("应用初始化") { activity.home.ready }
        return activity
    }

    private fun toolbarClick(label: String) {
        var clicked = false
        val limit = android.os.SystemClock.uptimeMillis()+6500
        val nodes = mutableSetOf<String>()
        fun find(node: android.view.accessibility.AccessibilityNodeInfo?, text: String): android.view.accessibility.AccessibilityNodeInfo? {
            if (node == null || !node.isVisibleToUser) return null
            nodes.add("${node.packageName}:${node.contentDescription}/${node.text}")
            if (node.contentDescription?.toString() == text || node.text?.toString().equals(text,true)) return node
            for (i in 0 until node.childCount) find(node.getChild(i),text)?.let { return it }
            return null
        }
        while (!clicked && android.os.SystemClock.uptimeMillis() < limit) {
            val root = inst.uiAutomation.rootInActiveWindow
            if (!BuildConfig.LOCAL_LAB && root?.packageName?.toString() in listOf("com.android.systemui", "android")) {
                // One-time system tip on the disposable AVD, not a permission dialog.
                val ok = find(root, "Got it") ?: find(root,"知道了")
                ok?.performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK)
            }
            var target = if (root?.packageName?.toString() == context.packageName) find(root,label) else null
            while (target != null && !target.isClickable) target = target.parent
            clicked = target?.performAction(android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK) == true
            if (!clicked) Thread.sleep(100)
        }
        if (!clicked) captureLab("missing")
        assertTrue("找不到可点击的 $label $nodes", clicked)
    }
    private fun captureLab(name: String) {
        if (BuildConfig.LOCAL_LAB || InstrumentationRegistry.getArguments().getString("screenshots") != "1") return
        Thread.sleep(600)
        val image = checkNotNull(inst.uiAutomation.takeScreenshot())
        java.io.File(context.getExternalFilesDir(null), "$name.png").outputStream().use {
            image.compress(android.graphics.Bitmap.CompressFormat.PNG,100,it)
        }
        image.recycle()
    }

    private fun withDisplay(block: (Remote, RemoteDisplay) -> Unit) {
        val f = Native.run("fixture","secret" to password,"hd" to true)
        val login = command("open","mode" to "password","secret" to password,"quality" to "standard",
            "ip" to f.getString("ip"),"port" to f.getInt("port"))
        val a = inst.startActivitySync(Intent(context, LabActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as LabActivity
        lateinit var pane: RemoteDisplay
        lateinit var r: Remote
        try {
            inst.runOnMainSync {
                r = Remote(context,login,{ results.offer(fields("message" to it)) }) {}
                if (!r.direct) r.toggleDirect()
                r.setPictureMode(PictureMode.FIT)
                pane = RemoteDisplay(a,r)
                r.display = pane
                a.setContentView(pane)
            }
            waitFor("触控画面就绪") { r.enabled && pane.width > 0 }
            inst.runOnMainSync { pane.update(r.epoch,r.width,r.height,true,false) }
            block(r,pane)
        } finally {
            inst.runOnMainSync { if (r.direct) r.toggleDirect(); r.finish(); a.finish() }
        }
    }

    @Test fun externalMouseIgnoresPassThroughAndRestartsAfterExit() {
        withDisplay { r, pane ->
            val t = android.os.SystemClock.uptimeMillis()
            val step = 6 * pane.resources.displayMetrics.density
            fun hover(ms: Long, n: Int, exit: Boolean = false) {
                val e = android.view.MotionEvent.obtain(t, t+ms,
                    if (exit) android.view.MotionEvent.ACTION_HOVER_EXIT else android.view.MotionEvent.ACTION_HOVER_MOVE,
                    pane.width/2f+n*step, pane.height/2f, 0)
                e.source = android.view.InputDevice.SOURCE_MOUSE
                pane.onGenericMotionEvent(e)
                e.recycle()
            }
            waitFor("窗口焦点") { pane.hasWindowFocus() }
            observed()
            inst.runOnMainSync {
                r.chooseDelay(300)
                hover(0,0)
                hover(50,5)
                hover(500,6)
                hover(600,7)
                hover(700,8)
            }
            Thread.sleep(200)
            assertFalse(observed().any { it.optString("t") == "observed" })
            inst.runOnMainSync {
                hover(800,9)
                hover(810,9,exit=true)
                hover(820,10)
            }
            Thread.sleep(300)
            val input = observed().filter { it.optString("t") == "observed" }.map { it.getJSONObject("input") }
            assertEquals(1, input.size)
            assertEquals(0,input.single().getInt("button"))
        }
    }

    @Test fun dragReleasesAtFingerUpEvenWithMissingMovesAndCursorEcho() {
        withDisplay { r, pane ->
            val width = minOf(pane.width.toFloat(), pane.height * 1920f / 1080f)
            val left = (pane.width - width) / 2
            val y = pane.height/2f
            val t = android.os.SystemClock.uptimeMillis()
            fun drag(offset: Long, start: Float, end: Float, cancel: Boolean = false) {
                inst.runOnMainSync {
                    val first = t + offset
                    fun event(time: Long, action: Int, x: Float) {
                        val e = android.view.MotionEvent.obtain(if (time < 100) first else first+100,
                            first+time, action, left + width*x, y, 0)
                        pane.dispatchTouchEvent(e)
                        e.recycle()
                    }
                    event(0, android.view.MotionEvent.ACTION_DOWN, start)
                    event(30, android.view.MotionEvent.ACTION_UP, start)
                    event(100, android.view.MotionEvent.ACTION_DOWN, start)
                    event(240, android.view.MotionEvent.ACTION_MOVE, .5f)
                    // An older host position can arrive after the last MOVE.
                    pane.echo(8192,32768)
                    event(780, if (cancel) android.view.MotionEvent.ACTION_CANCEL else android.view.MotionEvent.ACTION_UP, end)
                }
            }
            fun buttons(): List<Int> {
                val clicks = mutableListOf<JSONObject>()
                waitFor("拖动的按下和释放") {
                    clicks += observed().mapNotNull { it.optJSONObject("input") }.filter { it.optInt("button") == 1 }
                    clicks.size >= 4
                }
                assertEquals(listOf(true,false,true,false), clicks.map { it.getBoolean("down") })
                return clicks.map { it.getInt("x") }
            }
            drag(0, .25f, .75f)
            assertEquals(listOf(16384,16384,16384,49151), buttons())
            drag(1400, .75f, .25f)
            assertEquals(listOf(49151,49151,49151,16384), buttons())
            drag(2800, .25f, .75f, cancel = true)
            assertEquals(32768, buttons().last())
            inst.runOnMainSync { r.toggleDirect(); r.speed(1f); pane.echo(16384,32768) }
            try {
                drag(4200, .25f, .75f)
                assertEquals(49152, buttons().last())
            } finally {
                inst.runOnMainSync { r.speed(1.35f) }
            }
        }
    }

    @Test fun mousePanelSendsPairedButtonsAndReleasesOnLift() {
        // The Home event pump shares the native event queue. Observe the wire in a standalone pane.
        withDisplay { r,pane ->
            inst.runOnMainSync {
                for (code in 1..3) pane.virtualButton(code)
                pane.toggleHold()
                val time = android.os.SystemClock.uptimeMillis()
                for ((i,action) in listOf(0,2,1).withIndex()) {
                    val e=android.view.MotionEvent.obtain(time,time+i*30L,action,
                        pane.width*(.4f + .1f*i),pane.height*.5f,0)
                    pane.dispatchTouchEvent(e)
                    e.recycle()
                }
            }
            val sent = mutableListOf<JSONObject>()
            waitFor("三个按键和拖动均成对释放") {
                sent += observed().mapNotNull { it.optJSONObject("input") }.filter { it.optInt("button") > 0 }
                !r.holding && sent.size >= 8
            }
            assertEquals(listOf(1,1,2,2,3,3,1,1),sent.map { it.getInt("button") })
            assertEquals(List(8) { it%2==0 },sent.map { it.getBoolean("down") })
            assertTrue(sent.last().getInt("x")>sent[6].getInt("x"))
        }
    }

    @Test fun directModeWheelUsesGestureInsteadOfLastClick() {
        withDisplay { r,pane ->
            inst.runOnMainSync {
                // Measure the two positions within the fitted image. A wide phone
                // can have 240 px bars on both sides of a 1920 x 1080 frame.
                val width = minOf(pane.width.toFloat(), pane.height * 1920f / 1080f)
                val left = (pane.width - width) / 2
                val y = pane.height/2f
                val gap = width * .055f
                val x = left + width * .75f
                val t = android.os.SystemClock.uptimeMillis()
                fun event(action: Int, time: Long, vararg points: Pair<Float,Float>) {
                    val properties=Array(points.size){i -> android.view.MotionEvent.PointerProperties().apply {
                        id=i; toolType=android.view.MotionEvent.TOOL_TYPE_FINGER
                    }}
                    val coords=Array(points.size){i -> android.view.MotionEvent.PointerCoords().apply {
                        this.x=points[i].first; this.y=points[i].second; pressure=1f; size=.1f
                    }}
                    val e=android.view.MotionEvent.obtain(if (time<400) t else t+500,t+time,action,points.size,
                        properties,coords,0,0,1f,1f,0,0,android.view.InputDevice.SOURCE_TOUCHSCREEN,0)
                    pane.dispatchTouchEvent(e)
                    e.recycle()
                }
                event(0,0,left+width*.25f to y)
                event(1,30,left+width*.25f to y)
                event(0,500,x-gap to y)
                event(261,510,x-gap to y,x+gap to y)
                val end = y-55*pane.resources.displayMetrics.density
                event(2,550,x-gap to end,x+gap to end)
                event(262,570,x-gap to end,x+gap to end)
                event(1,580,x-gap to end)
            }
            val inputs = mutableListOf<JSONObject>()
            waitFor("点击和滚轮到达正确的水平位置") {
                inputs += observed().mapNotNull { it.optJSONObject("input") }
                inputs.count { it.optInt("button") == 5 } >= 3
            }
            val taps = inputs.filter { it.optInt("button") == 1 }
            assertEquals(listOf(true, false), taps.map { it.getBoolean("down") })
            val clicks = taps.map { it.getInt("x") }
            assertEquals(listOf(16384,16384),clicks)
            val wheels = inputs.filter { it.optInt("button") == 5 }.map { it.getInt("x") }
            assertEquals(listOf(49151,49151,49151),wheels)
            android.util.Log.i("RemoteLab","direct clicks=$clicks wheel=$wheels")
            inst.runOnMainSync {
                r.draft.text="invalid\u0001"
                r.text("input",r.draft.text)
            }
            waitFor("拒绝后保留远程文字") { !r.draft.sending && r.draft.text=="invalid\u0001" }
            inst.runOnMainSync {
                r.draft.text="first"
                r.text("input",r.draft.text)
                r.draft.text="new"
            }
            waitFor("旧回执不会清空新输入") { !r.draft.sending && r.draft.text=="new" }
            inst.runOnMainSync { r.text("input",r.draft.text) }
            waitFor("输入成功") { r.draft.text.isEmpty() }
        }
    }

    @Test fun formsAndTransferGuard() {
        val activity=launch()
        val home=activity.home
        try {
            waitFor("等待首次扫描") { !home.searching }
            inst.runOnMainSync {
                home.changeAddress("192.168.100.100:47321")
                assertEquals("192.168.100.100:47321",home.ip)
                assertNotNull(home.invalidAddress)
                home.changeAddress("")
                home.computers=(1..6).map { Computer("192.0.2.$it","测试电脑 $it","Windows","",true,"",false,false,false) }
            }
            toolbarClick("测试电脑 1")
            waitFor("选中电脑") { home.ip=="192.0.2.1" }
            toolbarClick("长期密码")
            toolbarClick("申请成为可信设备")
            waitFor("通过文字勾选信任") { home.mode=="enroll" }
            val c=Conversation("expired","192.0.2.1",false)
            inst.runOnMainSync {
                c.draft="消息发送失败时保留"
                c.entries.add(Entry("mock.bin",false,"1",1200000,"传输中"))
                home.chats.add(c)
                home.openChat(c)
            }
            toolbarClick("发送")
            Thread.sleep(300)
            waitFor("发送失败可编辑") { !c.compose.sending && c.draft=="消息发送失败时保留" }
            toolbarClick("结束")
            toolbarClick("返回列表，继续传输")
            waitFor("保留传输") { home.selected==null && c.open && c.transferring }
        } finally { inst.runOnMainSync { activity.finish() } }
    }

    @Test fun stage2LiveViewerAndBackground() {
        val activity = launch()
        val home = activity.home
        try {
            if (BuildConfig.LOCAL_LAB) {
                // Keep a visible launcher behind the private test surfaces. Some
                // phones block the runner from directly opening a background Activity.
                waitFor("真机前台窗口") { activity.hasWindowFocus() }
                directModeWheelUsesGestureInsteadOfLastClick()
                waitFor("从手势测试返回") { activity.hasWindowFocus() }
                results.clear()
                fullHdStream()
                waitFor("从视频测试返回") { activity.hasWindowFocus() }
                results.clear()
                if (Decoders().supportsHevc()) {
                    video = Video { results.offer(it) }
                    remote(Native.run("fixture","secret" to password,"hevc" to true),"password") {
                        assertEquals(1,it.getInt("epoch"))
                    }
                    waitFor("从 HEVC 测试返回") { activity.hasWindowFocus() }
                    results.clear()
                }
            }
            val f = Native.run("fixture", "secret" to password, "hd" to true)
            val login = command("open", "mode" to "password", "secret" to password,
                "ip" to f.getString("ip"), "port" to f.getInt("port"), "quality" to "standard")
            inst.runOnMainSync {
                home.remote = Remote(context, login, { message -> results.offer(fields("error" to message)) }) {
                    home.remote = null
                }
            }
            waitFor("远控界面出图") {
                check(results.isEmpty()) { results.peek()?.toString().orEmpty() }
                home.remote?.enabled == true && (home.remote?.display?.width ?: 0) > 0
            }
            inst.runOnMainSync {
                activity.requestedOrientation = android.content.pm.ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE
            }
            waitFor("横屏并保持画面") {
                val pane = home.remote?.display
                pane != null && pane.width > pane.height && home.remote?.enabled == true
            }
            val pane = checkNotNull(home.remote?.display)
            toolbarClick("收起工具栏")
            waitFor("工具栏已收起") { home.remote?.collapsed == true }
            inst.runOnMainSync { home.remote!!.back() }
            waitFor("收起时返回同样确认") { home.remote?.confirmExit == true }
            toolbarClick("继续控制")
            toolbarClick("展开工具栏")
            waitFor("工具栏展开") { home.remote?.collapsed == false }
            inst.runOnMainSync { home.remote!!.back() }
            waitFor("展开时返回同样确认") { home.remote?.confirmExit == true }
            toolbarClick("继续控制")
            toolbarClick("断开")
            waitFor("断开按钮需确认") { home.remote?.confirmExit == true }
            toolbarClick("继续控制")
            toolbarClick("鼠标")
            waitFor("虚拟按键展开") { home.remote?.mousePanel == true }
            observed()
            for (name in listOf("左键","中键","右键")) toolbarClick(name)
            toolbarClick("按住拖动")
            waitFor("锁定左键") { home.remote?.holding == true }
            inst.runOnMainSync {
                val r = checkNotNull(home.remote)
                r.setFlag("lens",true)
                val time = android.os.SystemClock.uptimeMillis()
                for ((i,action) in listOf(0,2,1).withIndex()) {
                    val e = android.view.MotionEvent.obtain(time,time+i*40L,action,
                        pane.width*(.4f + .1f*i),pane.height*.5f,0)
                    pane.dispatchTouchEvent(e)
                    e.recycle()
                }
                r.setFlag("lens",false)
            }
            waitFor("手指抬起时退出拖动") { home.remote?.holding == false }
            captureLab("mouse")
            toolbarClick("鼠标")
            captureLab("remote")
            toolbarClick("远控设置")
            waitFor("设置对话框") { home.remote?.settings == true }
            captureLab("controls")
            toolbarClick("原始比例")
            waitFor("切换像素比例") { home.remote?.picture == PictureMode.PIXEL }
            toolbarClick("关闭设置")
            waitFor("关闭对话框") { home.remote?.settings == false }
            inst.runOnMainSync {
                home.remote?.setPictureMode(PictureMode.FIT)
                home.remote?.speed(2f)
                home.remote?.speed(1.35f)
                val down = android.os.SystemClock.uptimeMillis()
                for (a in 0..1) {
                    val e = android.view.MotionEvent.obtain(down, down+a*25, a, pane.width/2f, pane.height/2f, 0)
                    assertTrue(pane.dispatchTouchEvent(e))
                    e.recycle()
                }
                home.remote!!.openKeyboard()
            }
            val original = "mrtest Remote021 中文"
            val editor = android.view.inputmethod.EditorInfo()
            waitFor("远控输入框就绪") {
                val ic = activity.currentFocus?.onCreateInputConnection(editor) ?: return@waitFor false
                try { ic.commitText(original,1) } finally { ic.closeConnection() }
            }
            assertEquals(0,editor.inputType and android.text.InputType.TYPE_TEXT_FLAG_AUTO_CORRECT)
            waitFor("保留输入法提交的原文") { home.remote?.draft?.text == original }
            Thread.sleep(750)
            captureLab("typing")
            android.util.Log.i("RemoteLab","landscape viewport=${pane.width}x${pane.height}")
            toolbarClick("收起键盘")
            waitFor("关闭键盘") { home.remote?.typing==false }
            toolbarClick("键盘")
            waitFor("恢复草稿") { home.remote?.typing==true && home.remote?.draft?.text==original }
            inst.runOnMainSync { home.remote!!.draft.text="" }
            toolbarClick("原样")
            for (char in "mrtest") toolbarClick(char.toString())
            waitFor("原样输入不追加空格") { home.remote?.draft?.text == "mrtest" }
            android.util.Log.i("RemoteLab","literal exact=true")
            captureLab("literal")
            toolbarClick("发送")
            waitFor("原样文字收到回执") { home.remote?.draft?.text == "" }
            inst.runOnMainSync { home.remote!!.draft.text = "不应带到另一屏" }
            toolbarClick("收起键盘")
            toolbarClick("切屏")
            waitFor("切屏面板") { home.remote?.switching == true }
            val second = checkNotNull(home.remote).monitors[1]
            assertEquals(2,second.id)
            toolbarClick(second.label)
            waitFor("第二个屏幕") { home.remote?.screen == 2 && home.remote?.enabled == true }
            assertTrue(home.remote!!.draft.text.isEmpty())
            inst.runOnMainSync { activity.moveTaskToBack(true) }
            waitFor("后台断开") { home.remote == null }
        } finally { inst.runOnMainSync { activity.finish() } }
    }
    private fun scanCode(code: String): TargetCode {
        val matrix = com.google.zxing.qrcode.QRCodeWriter().encode(code, com.google.zxing.BarcodeFormat.QR_CODE,512,512)
        val bitmap=android.graphics.Bitmap.createBitmap(512,512,android.graphics.Bitmap.Config.ARGB_8888)
        for (y in 0 until 512) for (x in 0 until 512)
            bitmap.setPixel(x,y,if (matrix[x,y]) android.graphics.Color.BLACK else android.graphics.Color.WHITE)
        return try { decodeTarget(bitmap) } finally { bitmap.recycle() }
    }
    @Test fun relayQrIsSeparateFromDirectTargetsAndDoesNotExposeTheToken() {
        val peer = "mr1-"+"12".repeat(32)
        val key = "a5".repeat(32)
        val token = "A".repeat(42)+"E"
        val code = "mini-remote:relay:1:192.0.2.42:47324:$token:$peer:$key"
        val target = scanCode(code)
        assertTrue(target.relay == code)
        assertFalse(target.toString().contains(token))
        assertEquals(peer,target.peer)
        val parsed = RelayTarget.parse(code)
        assertEquals("192.0.2.42:47324",parsed.address)
        assertEquals(key,parsed.binding)
        assertFalse(parsed.saved)
        assertTrue(runCatching { RelayTarget.parse(code.replace(":relay:",":host:")) }.isFailure)
    }
    @Test fun scanConnectionCodeAndConfirmBeforeSharing() {
        val peer = "mr1-"+"12".repeat(32)
        val code = "mini-remote:connect:1:192.0.2.42:$peer"
        val target = scanCode(code)
        assertEquals(TargetCode("192.0.2.42",peer),target)
        val own=context.packageName+".received"
        for (bad in listOf("file:///tmp/not-shared","content://$own/secret","https://example.invalid")) {
            val i = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM,android.net.Uri.parse(bad))
            assertTrue(runCatching { incoming(i,own) }.isFailure)
        }
        val external=android.net.Uri.parse("content://test/1")
        val i=Intent(Intent.ACTION_SEND_MULTIPLE).putParcelableArrayListExtra(Intent.EXTRA_STREAM,arrayListOf(external,external))
        assertEquals(listOf(external),incoming(i,own)?.files)
        val a=launch()
        val h=a.home
        try {
            val chat=Conversation("preview","192.0.2.31",true,peer)
            inst.runOnMainSync {
                h.chooseTarget(target)
                h.handleIntent(Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_TEXT,"新文字"))
            }
            assertNull(h.remote)
            assertEquals(peer,h.selectedPeer)
            val shared=checkNotNull(h.pendingShare)
            inst.runOnMainSync {
                h.changeAddress("192.0.2.31")
                chat.draft="已有草稿"
                h.confirmShare(chat,shared)
            }
            assertEquals("",h.selectedPeer)
            assertEquals("已有草稿",chat.draft)
            inst.runOnMainSync { h.openChat(chat); h.confirmShare(chat,shared) }
            assertEquals("已有草稿\n新文字",chat.draft)
            assertNull(h.pendingShare)
            assertTrue(chat.entries.isEmpty())
            inst.runOnMainSync { h.preview(shared); h.discardShare(); h.confirmShare(chat,shared) }
            assertEquals("已有草稿\n新文字",chat.draft)
        } finally { inst.runOnMainSync { a.finish() } }
    }
    @Test fun encryptedMigrationRejectsWrongPasswordAndRestoresProfiles() {
        val cr=context.contentResolver
        val uri=checkNotNull(cr.insert(android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI,
            android.content.ContentValues().apply {
                put(android.provider.MediaStore.Downloads.DISPLAY_NAME,"migration-"+UUID.randomUUID()+".mrbak")
                put(android.provider.MediaStore.Downloads.IS_PENDING,1)
                put(android.provider.MediaStore.Downloads.MIME_TYPE,"application/octet-stream")
            }))
        val id = "mr1-" + UUID.randomUUID().toString().replace("-","").repeat(2)
        fun set(label:String) { Native.run("organize", "device" to fields("id" to id,"alias" to label,"group" to "","favorite" to true)) }
        fun get() = Native.run("devices").getJSONArray("result").rows().first { it.optString("id")==id }.getString("alias")
        try {
            set("迁移保留")
            backupData(context,uri,password,false)
            assertFalse(checkNotNull(cr.openInputStream(uri)).use{it.readBytes()}.toString(Charsets.UTF_8).contains("迁移保留"))
            set("未导入")
            assertTrue(runCatching { backupData(context,uri,password.reversed(),true) }.isFailure)
            assertEquals("未导入",get())
            backupData(context,uri,password,true)
            assertEquals("迁移保留",get())
        } finally { cr.delete(uri,null,null) }
    }

    @Test fun preferencesAndPackageSelection() {
        fun release(version: String, tag: String = "v$version", domain: String = "github.com"): JSONObject {
            val name = "mini-remote-android-$version.apk"
            val file = fields("name" to name, "state" to "uploaded", "size" to 52428800, "digest" to "sha256:"+"ab".repeat(32),
                "browser_download_url" to "https://$domain/whoarei/mini-remote/releases/download/$tag/$name")
            return fields("tag_name" to tag,"draft" to false,"prerelease" to false,"assets" to org.json.JSONArray().put(file))
        }
        val candidates = org.json.JSONArray()
            .put(release("9.0.0").put("prerelease",true)).put(release("8.0.0","../other"))
            .put(release("7.0.0", domain = "example.org")).put(release("0.2.0"))
            .put(release("0.11.0")).put(release("0.4.0"))
            .put(release("3.0.0","v4.0.0")).put(release("2.0.0").put("draft",true))
            .put(release("1.9.0").apply { getJSONArray("assets").getJSONObject(0).remove("digest") })
            .put(release("1.8.0").apply { getJSONArray("assets").getJSONObject(0).put("size",0) })
            .put(release("1.7.0").apply { getJSONArray("assets").put(getJSONArray("assets").get(0)) })
        assertTrue(AndroidUpdates.select(candidates,"0.2.0-dev").asset!!.url.endsWith("0.11.0.apk"))
        assertNull(AndroidUpdates.select(candidates,"1.0.0").asset)
        assertNull(AndroidUpdates.select(candidates,"0.11.0").asset)
        assertEquals(32000,AndroidUpdates.select(org.json.JSONArray().put(release("0.32.0")),"0.31.0").asset!!.code)
        assertNull(AndroidUpdates.select(org.json.JSONArray().put(release("0.2.0-dev")),"0.1.0").asset)
        val activity = launch()
        val home = activity.home
        try {
            inst.runOnMainSync {
                home.chooseQuality("smooth")
                home.preferHevc(false)
                val r = Remote(context, command("open","quality" to "smooth"), {}) {}
                r.speed(1.7f)
                r.setPictureMode(PictureMode.FOLLOW)
                val next = Remote(context, command("open","quality" to "smooth"), {}) {}
                assertEquals(PictureMode.FOLLOW,next.picture)
                assertEquals(1.7f,next.sensitivity,.001f)
                next.speed(1.35f)
                next.setPictureMode(PictureMode.FIT)
                val prefs = context.getSharedPreferences("desktop", android.content.Context.MODE_PRIVATE)
                assertEquals("smooth",prefs.getString("quality",null))
                assertFalse(prefs.getBoolean("hevc",true))
                home.chooseQuality("standard")
                home.preferHevc(true)
            }
        } finally { inst.runOnMainSync { activity.finish() } }
    }

    @Test fun stage3Discovery() {
        org.junit.Assume.assumeFalse(BuildConfig.LOCAL_LAB)
        val result = Native.run("scan")
        assertTrue(result.getJSONArray("addresses").length() > 0)
        assertNotNull(result.getJSONArray("devices"))
    }

    @Test fun stage4WindowsRoundTrip() {
        org.junit.Assume.assumeTrue(!BuildConfig.LOCAL_LAB && InstrumentationRegistry.getArguments().getString("desktop") == "1")
        val host = "10.0.2.2"
        val pending = launch()
        try {
            inst.runOnMainSync {
                pending.home.changeAddress(host)
                pending.home.mode = "request"
                pending.home.connect()
            }
            waitFor("审批开始") { pending.home.remote?.video?.awaitingApproval() == true }
            inst.runOnMainSync { pending.home.remote!!.back() }
            waitFor("取消后回到连接页") { pending.home.remote == null }
        } finally { inst.runOnMainSync { pending.finish() } }
        // Respect the desktop's prompt rate limiter before a separate denial.
        Thread.sleep(3300)
        val began = android.os.SystemClock.elapsedRealtime()
        val rejected = runCatching {
            Native.run("open", "mode" to "request", "ip" to host, "quality" to "smooth")
        }.exceptionOrNull()
        assertTrue(rejected?.message.orEmpty(), rejected?.message?.contains("拒绝") == true)
        val activity = launch()
        val home = activity.home
        val resolver = context.contentResolver
        fun document(name: String) = checkNotNull(resolver.insert(
            android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI,
            android.content.ContentValues().apply {
                put(android.provider.MediaStore.Downloads.DISPLAY_NAME, name)
                put(android.provider.MediaStore.Downloads.IS_PENDING, 1)
                put(android.provider.MediaStore.Downloads.MIME_TYPE, "application/octet-stream")
            }
        ))
        val fileName = "往返-" + UUID.randomUUID() + ".bin"
        val uri = document(fileName)
        val dest = document("export-$fileName")
        val second = document("batch-$fileName")
        val bytes = ByteArray(1_048_613) { (it % 251).toByte() }
        val folder = java.io.File(context.filesDir, "received")
        val conflict = java.io.File(folder, fileName)
        val sentinel = "保留原文件"
        try {
            checkNotNull(resolver.openOutputStream(uri)).use { it.write(bytes) }
            checkNotNull(resolver.openOutputStream(second)).use { out -> repeat(8) { out.write(bytes) } }
            conflict.writeText(sentinel)
            inst.runOnMainSync { home.storeChats(true) }
            waitFor("开启加密记录") { home.keepHistory && !home.savingPolicy }
            inst.runOnMainSync {
                home.mode = "password"
                home.changeAddress(host)
                assertEquals("password", home.mode)
                home.talk()
            }
            waitFor("Windows 会话") { home.selected?.open == true }
            val c = checkNotNull(home.selected)
            assertTrue(c.peer.startsWith("mr1-"))
            inst.runOnMainSync { home.saveProfile(c.peer,Profile("测试工作站",true)) }
            waitFor("保存设备备注") { home.profiles[c.peer]?.favorite == true }
            val records = Native.run("devices").getJSONArray("result").rows()
            assertTrue(records.any { it.optString("id") == c.peer && it.optString("alias") == "测试工作站" })
            inst.runOnMainSync {
                c.draft = "来自 Android"
                home.sendDraft(c)
                c.draft = "下一条尚未发送"
            }
            waitFor("双向聊天") { c.entries.any { it.mine && it.text == "来自 Android" } &&
                c.entries.any { !it.mine && it.text == "来自 Windows" } }
            assertEquals("下一条尚未发送", c.draft)
            assertFalse(c.compose.sending)
            val batch = Incoming(listOf(uri,second))
            inst.runOnMainSync { home.preview(batch) }
            waitFor("批量文件预览") { home.pendingNames.size == 2 }
            assertFalse(c.entries.any { it.id.isNotBlank() })
            inst.runOnMainSync { home.confirmShare(c,batch) }
            waitFor("回传文件") { c.entries.count { it.mine && it.status == "完成" } == 2 && c.entries.any { it.status == "待确认" } }
            inst.runOnMainSync { home.action(c, c.entries.first { it.status == "待确认" }, "cancel") }
            waitFor("拒收后再次发送") { c.entries.any { it.status == "已取消" } && c.entries.any { it.status == "待确认" } }
            assertEquals(1, folder.listFiles().orEmpty().count { it.name.startsWith(fileName.removeSuffix(".bin")) })
            val offer = c.entries.first { it.status == "待确认" }
            // Freeze the receiver before issuing the first window, independent of emulator speed.
            inst.runOnMainSync { home.action(c, offer, "pause") }
            waitFor("暂停传输") { c.entries.any { it.id == offer.id && it.paused } }
            inst.runOnMainSync { home.action(c, offer, "accept") }
            Thread.sleep(300)
            assertFalse(c.entries.any { it.file != null })
            inst.runOnMainSync { home.action(c, offer, "resume"); home.foreground(false) }
            waitFor("后台接收文件") { c.entries.any { it.file != null } }
            inst.runOnMainSync { home.foreground(true) }
            val saved = checkNotNull(c.entries.first { it.file != null }.file)
            assertNotEquals(conflict, saved)
            assertArrayEquals(bytes, saved.readBytes())
            for (share in listOf(false,true)) {
                val intent = fileIntent(context,saved,share)
                assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, intent.flags)
                val exposed = checkNotNull(intent.clipData).getItemAt(0).uri
                assertEquals(context.packageName+".received",exposed.authority)
                assertArrayEquals(bytes,checkNotNull(resolver.openInputStream(exposed)).use { it.readBytes() })
            }
            assertEquals(sentinel, conflict.readText())
            val job = home.export(saved, dest)
            kotlinx.coroutines.runBlocking { job.join() }
            assertArrayEquals(bytes, checkNotNull(resolver.openInputStream(dest)).use { it.readBytes() })
            saved.delete()
            val recordsForPeer = kotlinx.coroutines.runBlocking { home.archive(c.peer,0) }
            assertTrue(recordsForPeer.any { it.message == "来自 Android" })
            assertTrue(recordsForPeer.any { it.message == "来自 Windows" })
            val archiveFiles = context.noBackupFilesDir.walkTopDown().filter { it.name.endsWith(".db") || it.name.endsWith(".db-wal") }.toList()
            assertTrue(archiveFiles.isNotEmpty())
            assertTrue(archiveFiles.none { it.readBytes().toString(Charsets.UTF_8).contains("来自 Android") })
            inst.runOnMainSync { home.storeChats(false) }
            waitFor("关闭记录") { !home.keepHistory && !home.savingPolicy }
            kotlinx.coroutines.runBlocking {
                assertTrue(home.archive(c.peer,0).isNotEmpty())
                home.eraseArchive()
                assertTrue(home.archive(c.peer,0).isEmpty())
            }
            // Exercise a separate approval with the real three-second prompt limit.
            Thread.sleep((3300 - (android.os.SystemClock.elapsedRealtime() - began)).coerceAtLeast(0))
            assertTrue(Native.run("ticket").getBoolean("verified"))
        } finally {
            conflict.delete()
            resolver.delete(uri, null, null)
            resolver.delete(dest, null, null)
            resolver.delete(second,null,null)
            inst.runOnMainSync { activity.finish() }
        }
    }

    @Test fun stage1RefusedPasswordNeverStartsVideo() {
        val fixture = Native.run("fixture", "secret" to password)
        val denied = runCatching {
            Native.run("open", "mode" to "password", "ip" to fixture.getString("ip"),
                "port" to fixture.getInt("port"), "secret" to password.reversed(), "quality" to "standard")
        }.exceptionOrNull()
        assertTrue(denied?.message.orEmpty(), denied?.message?.contains("密码验证失败") == true)
        assertTrue(runCatching { Native.run("event") }.isFailure)
    }

    @Test fun stage1PasswordAndRenderedFrame() {
        remote(Native.run("fixture", "secret" to password), "password") { }
    }
}
