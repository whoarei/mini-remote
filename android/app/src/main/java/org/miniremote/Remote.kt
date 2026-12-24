package org.miniremote

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.view.Surface
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import org.json.JSONObject

internal val qualities = linkedMapOf("smooth" to "流畅", "standard" to "标准", "high" to "高清", "ultra" to "超清")

internal class Remote(
    private val context: Context,
    private val login: JSONObject,
    private val notice: (String) -> Unit,
    private val onEnd: () -> Unit
) {
    var status by mutableStateOf(if (login.optString("mode") == "request") "等待电脑批准本次控制" else "正在认证并建立连接")
    var enabled by mutableStateOf(false)
    var direct by mutableStateOf(false)
    var typing by mutableStateOf(false)
    var epoch by mutableLongStateOf(0L)
    var width by mutableIntStateOf(16)
    var height by mutableIntStateOf(9)
    var screen by mutableIntStateOf(1)
    var count by mutableIntStateOf(1)
    var quality by mutableStateOf(login.getString("quality"))
    var audio by mutableStateOf(false)
    var source by mutableStateOf("")
    var textAvailable by mutableStateOf(false)
    var display: RemoteDisplay? = null
    private var started = false
    private var ended = false
    private var serial = 0L
    private var pull = -1L
    private val clipboard get() = context.getSystemService(ClipboardManager::class.java)
    val video = Video(::handle)

    fun start(surface: Surface) {
        if (!started && !ended) {
            started = true
            video.start(surface, login)
        }
    }
    fun finish() {
        if (ended) return
        ended = true
        video.stop()
        display = null
        onEnd()
    }
    fun release() {
        pull = -1
        if (enabled) video.post(command("release"))
    }
    private fun handle(m: JSONObject) {
        if (ended) return
        when (m.getString("t")) {
            "ended" -> { notice(m.optString("message")); finish() }
            "notice" -> { notice(m.optString("message")); if (status == "切换画面中") enabled = true }
            "connected" -> {
                login.remove("secret")
                textAvailable = m.optBoolean("text")
                status = "正在获取显示器"
                if (m.optBoolean("once")) notice("电脑仅允许本次控制")
                if (!m.isNull("enrolled")) notice("已保存可信设备授权")
            }
            "desktop_pending" -> {
                status = "正在切换登录桌面"
                enabled = false
                pull = -1
                audio = false
                source = ""
            }
            "displays" -> count = m.getJSONArray("list").length()
            "ready" -> {
                enabled = false
                pull = -1
                epoch = m.getLong("epoch")
                width = m.getInt("w")
                height = m.getInt("h")
                screen = m.getInt("id")
                quality = m.getString("quality")
                status = "正在显示首帧"
            }
            "selected" -> { enabled = true; status = "" }
            "cursor" -> display?.echo(m.getInt("x"), m.getInt("y"))
            "audio_state" -> source = m.optString("current")
            "text_result" -> {
                val ok = m.optString("status") == "ok"
                if (pull >= 0 && m.getLong("request") == pull) {
                    pull = -1
                    if (ok && enabled) {
                        clipboard.setPrimaryClip(ClipData.newPlainText("mini-remote", m.getString("value")))
                        notice("已复制电脑剪贴板文字")
                    }
                }
                if (!ok) notice(if (m.optString("status") == "disabled") "电脑未允许文本操作，请检查剪贴板权限和锁屏状态" else "对方未能完成文本操作")
            }
        }
    }
    fun view(id: Int, value: String) {
        if (!enabled || (id == screen && value == quality)) return
        status = "切换画面中"
        enabled = false
        video.post(command("view", "epoch" to epoch, "id" to id, "quality" to value))
    }
    fun key(vararg scans: Int) {
        if (!enabled) return
        fun send(scan: Int, down: Boolean) = video.post(command("key", "epoch" to epoch, "scan" to scan, "down" to down))
        scans.forEach { send(it, true) }
        scans.reversed().forEach { send(it, false) }
    }
    fun sound() {
        audio = !audio
        video.post(command("sound", "volume" to if (audio) 85 else 0))
    }
    fun text(action: String, input: String = "") {
        if (!enabled || !textAvailable) return
        val value = if (action == "push") clipboard.primaryClip?.getItemAt(0)?.text?.toString().orEmpty() else input
        if (action != "pull" && (value.isEmpty() || value.toByteArray().size > 1536)) {
            notice("请提供 1 至 1536 字节的文字")
            return
        }
        serial++
        if (action == "pull") pull = serial
        video.post(command("text", "epoch" to epoch, "action" to action, "value" to value, "request" to serial))
    }
}

@Composable internal fun Desktop(r: Remote) {
    BackHandler { r.finish() }
    var settings by remember { mutableStateOf(false) }
    var input by remember { mutableStateOf("") }
    Column(Modifier.fillMaxSize().background(Color(0xff0a1729)).safeDrawingPadding().imePadding()) {
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
            AndroidView(factory = { RemoteDisplay(it, r).also { pane -> r.display = pane } },
                modifier = Modifier.fillMaxSize(), update = { it.update(r.epoch, r.width, r.height, r.enabled) })
            if (!r.enabled) Column(Modifier.fillMaxSize().background(Color(0xff0a1729)),
                horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                CircularProgressIndicator(color = Color(0xff74dece))
                Spacer(Modifier.height(18.dp))
                Text(r.status, color = Color.White)
            }
        }
        if (r.typing && r.enabled) {
            Row(Modifier.fillMaxWidth().background(Color.White), verticalAlignment = Alignment.CenterVertically) {
                TextField(input, { input = it }, Modifier.weight(1f), maxLines = 3, placeholder = { Text("输入文字后发送到电脑") })
                TextButton(onClick = { r.text("input", input); input = "" }, enabled = r.textAvailable) { Text("发送") }
            }
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                for ((label, code) in listOf("Esc" to 1, "Tab" to 15, "退格" to 14, "Enter" to 28,
                    "Win" to 0x15b, "←" to 0x14b, "↑" to 0x148, "↓" to 0x150, "→" to 0x14d, "Del" to 0x153)) {
                    Tool(label) { r.key(code) }
                }
                Tool("Ctrl+C") { r.key(29,46) }
                Tool("Ctrl+V") { r.key(29,47) }
                Tool("Alt+Tab") { r.key(56,15) }
                Tool("Ctrl+Shift+Esc") { r.key(29,42,1) }
                for (i in 1..12) Tool("F$i") { r.key(if (i <= 10) 58+i else 76+i) }
            }
        }
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f).horizontalScroll(rememberScrollState())) {
                if (r.enabled) {
                    Tool(if (r.direct) "直触" else "触控板") { r.direct = !r.direct }
                    Tool(if (r.typing) "收起" else "键盘") { r.typing = !r.typing }
                    Tool("复位") { r.display?.reset() }
                    Tool("屏幕 " + r.screen + " · " + qualities[r.quality]) { settings = true }
                }
            }
            Tool("断开", Color(0xffffaca1)) { r.finish() }
        }
    }
    if (settings) AlertDialog(onDismissRequest = { settings = false }, title = { Text("远控设置") },
        text = {
            Column {
                Text("屏幕 · ${r.width} × ${r.height}")
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    for (i in 1..r.count) TextButton(onClick = { r.view(i, r.quality); settings = false }) { Text("屏幕 $i") }
                }
                Text("画质")
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    qualities.forEach { (code, label) ->
                        TextButton(onClick = { r.view(r.screen, code); settings = false }) { Text(label) }
                    }
                }
                HorizontalDivider()
                TextButton(onClick = r::sound, enabled = r.source.isNotEmpty()) {
                    Text(if (r.source.isEmpty()) "电脑未共享声音" else (if (r.audio) "静音" else "播放声音") + " · " + r.source)
                }
                TextButton(onClick = { r.text("push") }, enabled = r.textAvailable) { Text("发送手机剪贴板文字") }
                TextButton(onClick = { r.text("pull") }, enabled = r.textAvailable) { Text("读取电脑剪贴板文字") }
                Text("轻点左键，长按右键，双击按住拖动。双指滚动或缩放，三指打开键盘。", style = MaterialTheme.typography.bodySmall)
            }
        }, confirmButton = { TextButton(onClick = { settings = false }) { Text("关闭") } })
}

@Composable private fun Tool(label: String, color: Color = Color.White, action: () -> Unit) {
    TextButton(onClick = action) { Text(label, color = color, maxLines = 1) }
}
