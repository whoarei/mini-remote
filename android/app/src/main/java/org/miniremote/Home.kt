package org.miniremote

import android.content.Context
import android.net.Uri
import android.net.wifi.WifiManager
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.compose.runtime.*
import kotlinx.coroutines.*
import org.json.JSONObject
import java.io.File
import java.util.UUID

internal data class Computer(
    val ip: String, val name: String, val os: String, val host: String,
    val identity: Boolean, val expected: String, val utf8: Boolean, val bound: Boolean, val paused: Boolean
) {
    companion object {
        fun parse(j: JSONObject) = Computer(
            j.getString("ip"), j.optString("name").ifBlank { "未命名电脑" },
            when (j.optString("os")) { "linux" -> "Deepin"; "windows" -> "Windows"; else -> "电脑" },
            j.optString("id"), j.optBoolean("identity"), j.optString("expected"),
            j.optBoolean("utf8_name"), j.optBoolean("bound"), j.optBoolean("paused")
        )
    }
}
internal data class Entry(
    val text: String, val mine: Boolean, val id: String = "", val size: Long = 0,
    val status: String = "", val file: File? = null, val image: Boolean = false
)
internal class Conversation(val sid: String, val ip: String, val verified: Boolean) {
    val entries = mutableStateListOf<Entry>()
    var open by mutableStateOf(true)
    var unread by mutableIntStateOf(0)
    var draft by mutableStateOf("")
    fun append(item: Entry) {
        if (entries.size >= 256) {
            val old = entries.indexOfFirst { it.id.isEmpty() || it.status in listOf("完成", "已取消", "失败") }
            if (old >= 0) entries.removeAt(old)
        }
        entries.add(item)
    }
}

internal class Home(private val context: Context) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val prefs = context.getSharedPreferences("desktop", Context.MODE_PRIVATE)
    private val received = File(context.filesDir, "received").apply { mkdirs() }
    private val outgoing = File(context.cacheDir, "outgoing").apply { mkdirs() }
    private val staged = mutableMapOf<String, MutableSet<File>>()
    var downloads by mutableStateOf(listOf<File>())
    var ip by mutableStateOf(prefs.getString("last", "").orEmpty())
    var password by mutableStateOf("")
    var mode by mutableStateOf("request")
    var quality by mutableStateOf("standard")
    var remote by mutableStateOf<Remote?>(null)
    var ready by mutableStateOf(false)
    var searching by mutableStateOf(false)
    var hint by mutableStateOf("正在初始化")
    var address by mutableStateOf("")
    var computers by mutableStateOf(listOf<Computer>())
    var invitation by mutableStateOf<JSONObject?>(null)
    var selected by mutableStateOf<Conversation?>(null)
    val chats = mutableStateListOf<Conversation>()
    var adding by mutableStateOf(false)
    var page by mutableIntStateOf(0)
    private var visible = false
    private var chatListener: Job? = null
    val current get() = computers.find { it.ip == ip }
    private var lastToast: Toast? = null

    fun notice(message: String) {
        lastToast?.cancel()
        lastToast = Toast.makeText(context, message, Toast.LENGTH_LONG).also { it.show() }
    }
    private fun work(block: suspend () -> Unit) = scope.launch {
        try { block() } catch (e: CancellationException) { throw e }
        catch (e: Exception) { notice(e.message ?: "操作失败") }
    }
    fun initialize() = work {
        withContext(Dispatchers.IO) {
            Native.prepare(context)
            // Files staged during a previous process cannot have a live sender.
            outgoing.listFiles()?.forEach { folder ->
                if (folder.isDirectory) {
                    folder.listFiles()?.filter(File::isFile)?.forEach(File::delete)
                    folder.delete()
                }
            }
        }
        ready = true
        refreshFiles()
        listen()
        refresh()
        while (scope.isActive) {
            val events = withContext(Dispatchers.IO) { Native.run("events").getJSONArray("events") }
            for (i in 0 until events.length()) receive(events.getJSONObject(i))
            delay(if (visible) 90 else 800)
        }
    }
    private fun listen() {
        if (!ready) return
        val previous = chatListener
        val on = visible
        chatListener = work {
            previous?.join()
            invokeChat(command("listen", "on" to on))
        }
    }
    fun foreground(on: Boolean) {
        visible = on
        listen()
        if (!on) remote?.finish()
    }
    fun destroy() {
        remote?.finish()
        scope.cancel()
        if (ready) kotlin.concurrent.thread { runCatching { Native.run("chat", "command" to command("stop")) } }
    }
    fun refresh() {
        if (!ready || searching) return
        searching = true
        work {
            try {
                val result = withContext(Dispatchers.IO) {
                    val wifi = context.getSystemService(WifiManager::class.java)
                    val lock = wifi?.createMulticastLock("mini-remote-discovery")
                    runCatching { lock?.acquire() }
                    try { Native.run("scan") }
                    finally { if (lock?.isHeld == true) lock.release() }
                }
                val devices = result.getJSONArray("devices")
                computers = (0 until devices.length()).map { Computer.parse(devices.getJSONObject(it)) }
                    .sortedByDescending { it.bound }
                address = result.getJSONArray("addresses").join(" · ").replace("\"", "")
                hint = if (computers.isEmpty()) "没有发现电脑，可输入 IPv4 直连" else "发现 ${computers.size} 台设备"
            } catch (e: Exception) { hint = "发现失败，仍可通过 IPv4 连接"; notice(e.message ?: hint) }
            finally { searching = false }
        }
    }
    fun pick(c: Computer) {
        password = ""
        ip = c.ip
        mode = if (c.bound && !c.paused) "trusted" else "request"
        page = 0
    }
    fun forget(c: Computer) = work {
        withContext(Dispatchers.IO) { Native.run("forget", "host" to c.host) }
        mode = "request"
        refresh()
    }
    fun connect() {
        if (!ready || remote != null) return
        val device = current
        if (mode == "trusted" && device?.bound != true) { notice("请重新选择已绑定电脑"); return }
        if (mode in listOf("password","enroll") && password.length !in 6..256) {
            notice("请输入电脑端设置的长期密码"); return
        }
        prefs.edit().putString("last", ip).apply()
        val login = command("open", "mode" to mode, "ip" to ip,
            "secret" to if (mode in listOf("password","enroll")) password else "",
            "quality" to quality, "identity" to (device?.identity == true),
            "host" to device?.takeIf { it.bound }?.host.orEmpty(),
            "utf8" to (device?.utf8 == true), "expected" to device?.expected.orEmpty())
        password = ""
        remote = Remote(context, login, ::notice) {
            remote = null
            if (visible) refresh()
        }
    }
    private suspend fun invokeChat(data: JSONObject) = withContext(Dispatchers.IO) {
        Native.run("chat", "command" to data)
    }
    fun chat(data: JSONObject) = work { invokeChat(data) }
    fun add() {
        adding = true
        work {
            try { invokeChat(command("direct_add", "value" to ip, "sid" to "d-" + UUID.randomUUID())) }
            catch (e: Exception) { adding = false; throw e }
        }
    }
    fun talk() {
        val c = chats.find { it.ip == ip && it.open }
        if (c != null) { selected = c; c.unread = 0; return }
        chat(command("connect", "ip" to ip, "expected" to current?.expected.orEmpty(),
            "identity" to (current?.identity != false)))
        notice("正在联系 $ip")
    }
    fun openChat(c: Conversation) { selected = c; c.unread = 0 }
    fun action(c: Conversation, e: Entry, op: String) {
        chat(command(op, "sid" to c.sid, "id" to e.id, "dir" to received.absolutePath))
    }
    private fun refreshFiles() = work {
        downloads = withContext(Dispatchers.IO) {
            received.listFiles()?.filter(File::isFile)?.sortedByDescending(File::lastModified).orEmpty()
        }
    }
    fun export(file: File, uri: Uri) = work {
        withContext(Dispatchers.IO) {
            check(file.canonicalFile.parentFile == received.canonicalFile && file.isFile)
            context.contentResolver.openOutputStream(uri, "wt").use { stream ->
                file.inputStream().use { it.copyTo(checkNotNull(stream)) }
            }
        }
        notice("文件已导出")
    }
    fun sendFile(c: Conversation, uri: Uri) = work {
        check(c.open) { "会话已关闭" }
        notice("正在准备文件")
        val file = withContext(Dispatchers.IO) {
            val resolver = context.contentResolver
            val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                if (it.moveToFirst()) it.getString(0) else null
            } ?: "file.bin"
            require(name !in listOf("", ".", "..") && name.none { it == '/' || it == '\\' }) { "文件名无效" }
            val dir = File(outgoing, UUID.randomUUID().toString())
            check(dir.mkdir())
            val local = File(dir, name)
            try {
                checkNotNull(resolver.openInputStream(uri)).use { src ->
                    local.outputStream().use { dest ->
                        val buf = ByteArray(128 * 1024)
                        var size = 0L
                        while (true) {
                            val n = src.read(buf)
                            if (n < 0) break
                            size += n
                            ensureActive()
                            check(size <= 16L * 1024 * 1024 * 1024) { "文件超过 16 GiB" }
                            dest.write(buf, 0, n)
                        }
                    }
                }
                local
            } catch (e: Exception) { removeTemp(local); throw e }
        }
        staged.getOrPut(c.sid) { mutableSetOf() }.add(file)
        try { invokeChat(command("file", "sid" to c.sid, "path" to file.absolutePath)) }
        catch (e: Exception) { staged[c.sid]?.remove(file); removeTemp(file); throw e }
    }
    private fun removeTemp(file: File) {
        file.delete()
        file.parentFile?.delete()
    }
    private fun receive(v: JSONObject) {
        val t = v.getString("t")
        val sid = v.optString("sid")
        val peer = v.optString("ip")
        when (t) {
            "control_request" -> chat(command("close", "sid" to sid))
            "direct_request" -> if (invitation == null) invitation = v else
                chat(command("direct_reply", "sid" to sid, "busy" to true))
            "direct_end" -> { if (invitation?.optString("sid") == sid) invitation = null; refresh() }
            "direct_result" -> { adding = false; notice(v.optString("error").ifBlank { "已添加设备" }); refresh() }
            "ready" -> {
                val c = Conversation(sid, peer, v.optBoolean("verified"))
                chats.add(0, c)
                if (v.optBoolean("out")) openChat(c) else notice("$peer 已建立设备会话")
            }
            "error", "verify_failed" -> notice(v.optString("message"))
            "closed" -> {
                staged.remove(sid)?.forEach(::removeTemp)
                val c = chats.find { it.sid == sid }
                c?.open = false
                if (v.optBoolean("failed")) notice("会话无法建立或已中断，请检查网络、版本和设备身份")
            }
            "screen" -> chat(command("answer", "sid" to sid, "id" to v.getString("id"), "yes" to false))
            else -> {
                val c = chats.find { it.sid == sid } ?: return
                val mine = v.optBoolean("out")
                val id = v.optString("id")
                if (!mine && c != selected && t in listOf("text","file")) { c.unread++; notice("收到来自 $peer 的消息") }
                when (t) {
                    "text" -> c.append(Entry(v.getString("text"), mine))
                    "file" -> {
                        // Rust already owns an open file handle at this point.
                        val source = File(v.optString("source"))
                        if (mine && staged[sid]?.remove(source) == true) removeTemp(source)
                        c.append(Entry(v.getString("name"), mine, id, v.getLong("size"),
                            if (mine) "等待接收" else if (v.optBoolean("image")) "接收中" else "待确认", image = v.optBoolean("image")))
                    }
                    "started","progress","done","saved","cancel" -> {
                        val i = c.entries.indexOfLast { it.id == id }
                        if (i < 0) return
                        val old = c.entries[i]
                        val path = if (v.isNull("path")) null else File(v.getString("path"))
                        val state = when (t) {
                            "started" -> "传输中"
                            "progress" -> "${100 * v.optLong("bytes") / old.size.coerceAtLeast(1)}%"
                            "cancel" -> if (v.optBoolean("error")) "失败" else "已取消"
                            else -> "完成"
                        }
                        c.entries[i] = old.copy(status = state, file = path)
                        if (path != null) refreshFiles()
                    }
                }
            }
        }
    }
}
