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

    private fun remote(fixture: JSONObject, mode: String, block: (JSONObject) -> Unit) {
        val inst = InstrumentationRegistry.getInstrumentation()
        val activity = inst.startActivitySync(Intent(context, LabActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)) as LabActivity
        activity.video = video
        val surface = checkNotNull(activity.surface.poll(6, TimeUnit.SECONDS))
        val login = command("open", "mode" to mode, "ip" to fixture.getString("ip"),
            "port" to fixture.getInt("port"), "secret" to password, "quality" to "standard")
        if (mode == "trusted") login.put("host", fixture.getString("host"))
        val worker = video.start(surface, login)
        try {
            val ready = await("ready")
            assertEquals(320, ready.getInt("w"))
            assertEquals(180, ready.getInt("h"))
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
                val text = if (action == "pull") "" else "中文输入测试"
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

    @Test fun stage3DiscoveryAndDesktopApprovalDenial() {
        val result = Native.run("scan")
        assertTrue(result.getJSONArray("addresses").length() > 0)
        assertNotNull(result.getJSONArray("devices"))
    }

    @Test fun stage4WindowsRoundTrip() {
        org.junit.Assume.assumeTrue(InstrumentationRegistry.getArguments().getString("desktop") == "1")
        val host = "10.0.2.2"
        val rejected = runCatching {
            Native.run("open", "mode" to "request", "ip" to host, "quality" to "smooth")
        }.exceptionOrNull()
        assertTrue(rejected?.message.orEmpty(), rejected?.message?.contains("拒绝") == true)
        val events = java.util.ArrayDeque<JSONObject>()
        fun next(t: String): JSONObject {
            val until = System.nanoTime() + 12_000_000_000L
            while (System.nanoTime() < until) {
                if (events.isEmpty()) events.addAll(observed())
                val event = events.poll()
                if (event == null) { Thread.sleep(15); continue }
                if (event.getString("t") == t) return event
                check(event.getString("t") in listOf("started", "progress")) { "Expected $t, got $event" }
            }
            error("等待 $t 超时")
        }
        var sid = ""
        fun chat(op: String, vararg data: Pair<String, Any>) {
            Native.run("chat", "command" to command(op, "sid" to sid, *data))
        }
        chat("connect", "ip" to host)
        sid = next("ready").getString("sid")
        chat("text", "text" to "来自 Android")
        assertTrue(next("text").getBoolean("out"))
        assertEquals("来自 Windows", next("text").getString("text"))
        val folder = java.io.File(context.cacheDir, UUID.randomUUID().toString()).apply { mkdir() }
        val bytes = ByteArray(1_048_613) { (it % 251).toByte() }
        val source = java.io.File(folder, "测试数据.bin").apply { writeBytes(bytes) }
        chat("file", "path" to source.absolutePath)
        next("file")
        next("done")
        chat("cancel", "id" to next("file").getString("id"))
        next("cancel")
        assertEquals(1, folder.listFiles()?.size)
        chat("accept", "id" to next("file").getString("id"), "dir" to folder.absolutePath)
        val saved = java.io.File(next("done").getString("path"))
        assertNotEquals(source, saved)
        assertArrayEquals(bytes, saved.readBytes())
        assertArrayEquals(bytes, source.readBytes())
        folder.deleteRecursively()
    }

    @Test fun stage1PasswordAndRenderedFrame() {
        remote(Native.run("fixture", "secret" to password), "password") { }
    }
}
