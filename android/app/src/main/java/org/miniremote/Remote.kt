package org.miniremote

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.res.Configuration
import android.os.SystemClock
import androidx.compose.ui.platform.LocalConfiguration
import kotlinx.coroutines.delay
import androidx.activity.compose.LocalActivity
import android.view.KeyEvent
import android.view.Surface
import androidx.core.content.edit
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.text.font.FontWeight
import kotlin.math.roundToInt
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.foundation.focusable
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import org.json.JSONObject

internal val qualities = linkedMapOf("auto" to "自动", "smooth" to "流畅", "standard" to "标准", "high" to "高清", "ultra" to "超清")

internal fun wireQuality(choice: String) = if (choice == "auto") "high" else choice

internal fun videoOptions(native: Boolean, fps: Int, choice: String) = fields(
    "native" to native, "fps60" to (fps == 60),
    "picture" to fields("fps" to fps, "auto" to (choice == "auto"))
)

internal class Remote(
    private val context: Context,
    private val login: JSONObject,
    private val notice: (String) -> Unit,
    private val onFailure: (String) -> Unit = notice,
    private val onConnected: (String) -> Unit = {},
    private val onEnd: () -> Unit
) {
    val target = listOf(login.optString("label"), login.optString("ip")).filter { it.isNotBlank() }.joinToString(" · ")
    val requestOnly = login.optString("mode") == "request"
    var opening by mutableStateOf(true)
        private set
    var status by mutableStateOf(if (requestOnly) "正在联系电脑" else "正在认证并建立连接")
    var confirmExit by mutableStateOf(false)
    val draft = Draft()
    private val handler = android.os.Handler(android.os.Looper.getMainLooper())
    fun openKeyboard() {
        if (!ownsInput) { notice(controlLabel); return }
        release()
        typing = true
    }
    fun back() {
        when {
            confirmExit -> confirmExit = false
            switching -> switching = false
            holding -> release()
            settings -> settings = false
            typing -> typing = false
            !enabled -> finish()
            else -> { release(); confirmExit = true }
        }
    }
    var enabled by mutableStateOf(false)
    var controlMode by mutableStateOf("pending")
        private set
    var controlVersion by mutableLongStateOf(0L)
        private set
    private var operator by mutableLongStateOf(0L)
    val ownsInput get() = controlMode == "owner"
    val canClaim get() = controlMode == "free" || controlMode == "idle"
    val canTake get() = canClaim || controlMode == "busy"
    val controlLabel get() = when (controlMode) {
        "owner" -> if (controlVersion == 0L) "旧版共享输入" else "你正在操作"
        "busy" -> "#$operator 正在操作"
        "held" -> "请等待对方松开键鼠"
        "local" -> "对方正在本机操作"
        "paused" -> "对方已暂停远程输入"
        "free", "idle" -> "轻点画面接管控制"
        else -> "正在确认控制权"
    }
    fun requestControl(action: String) {
        if (!enabled || controlVersion == 0L) return
        if (action == "yield") release()
        video.post(command("input_request", "epoch" to epoch, "version" to controlVersion, "action" to action))
    }
    private val prefs = context.getSharedPreferences("remote-controls", Context.MODE_PRIVATE)
    private var profile = ""
    var mouseDelay by mutableIntStateOf(300)
        private set
    fun chooseDelay(value: Int) {
        if (value !in listOf(0,300,500,-1)) return
        release()
        mouseDelay = value
        prefs.edit { putInt(personalized("mouseDelay"), value) }
    }
    var savedZoom = 1f
        private set
    fun rememberZoom(value: Float) {
        if (value == savedZoom || !value.isFinite() || typing) return
        savedZoom = value
        if (profile.isNotEmpty()) prefs.edit { putFloat("zoom/$profile",value) }
    }
    private fun restoreProfile(id: String) {
        if (id.isEmpty() || profile == id) return
        profile = id
        mouseDelay = prefs.getInt("mouseDelay/$id",300).takeIf { it in listOf(0,300,500,-1) } ?: 300
        sensitivity = prefs.getFloat("speed/$id",prefs.getFloat("speed",1.35f)).coerceIn(.5f,3f)
        pointerSize = prefs.getFloat("pointer/$id",prefs.getFloat("pointer",.8f)).coerceIn(.5f,1.5f)
        picture = PictureMode.entries.find { it.name == prefs.getString("picture/$id",prefs.getString("picture","")) } ?: PictureMode.FIT
        savedZoom = prefs.getFloat("zoom/$id",1f)
        prefs.edit { putString("quality/$id",preferred) }
    }
    private fun personalized(key: String) = if (profile.isEmpty()) key else "$key/$profile"
    var toolbar by mutableStateOf(orderOf(prefs.getString("toolbar",null), toolbarItems))
        private set
    var shortcuts by mutableStateOf(orderOf(prefs.getString("shortcuts",null), keyActions.keys.toList()))
        private set
    fun layout(tools: Boolean, order: List<String>) {
        if (tools) toolbar = order else shortcuts = order
        prefs.edit { putString(if (tools) "toolbar" else "shortcuts",order.joinToString("|")) }
    }
    var showGuide by mutableStateOf(!prefs.getBoolean("guideSeen",false))
    fun hideGuide() { showGuide=false; prefs.edit { putBoolean("guideSeen",true) } }
    var landscapeFull by mutableStateOf(prefs.getBoolean("landscapeFull",true))
        private set
    var direct by mutableStateOf(prefs.getBoolean("direct", false))
        private set
    var sensitivity by mutableFloatStateOf(prefs.getFloat("speed", 1.35f))
        private set
    var picture by mutableStateOf(PictureMode.entries.find { it.name == prefs.getString("picture", "") } ?: PictureMode.FIT)
        private set
    var showStats by mutableStateOf(prefs.getBoolean("stats", false))
        private set
    var immersive by mutableStateOf(prefs.getBoolean("fullscreen", true))
        private set
    var fine by mutableStateOf(prefs.getBoolean("fine",false))
        private set
    var lens by mutableStateOf(prefs.getBoolean("lens",false))
        private set
    var pointerSize by mutableFloatStateOf(prefs.getFloat("pointer",.8f))
        private set
    var confirmToolbar by mutableStateOf(prefs.getBoolean("confirmToolbar",true))
        private set
    var mousePanel by mutableStateOf(false)
    var holding by mutableStateOf(false)
    var monitors by mutableStateOf(emptyList<Monitor>())
    var switching by mutableStateOf(false)
    var pipeline by mutableStateOf("")
    var adaptive by mutableStateOf(prefs.getBoolean("adaptive",false))
        private set
    var videoModes by mutableStateOf(false)
        private set
    var nativeVideo by mutableStateOf(login.optJSONObject("video")?.optBoolean("native") == true)
        private set
    var independentRates by mutableStateOf(false)
        private set
    var frameRate by mutableIntStateOf(login.optJSONObject("video")?.let {
        it.optJSONObject("picture")?.optInt("fps") ?: if (it.optBoolean("fps60")) 60 else 30
    } ?: 30)
        private set
    var preferred by mutableStateOf(if (login.optJSONObject("video")?.optJSONObject("picture")
        ?.optBoolean("auto") == true) "auto" else login.getString("quality"))
        private set
    private val governor = QualityGovernor()
    private val applyVideo = Runnable {
        if (!ended && enabled) view(screen, preferred, automatic = true, modeChanged = true)
    }
    fun videoMode(native: Boolean = nativeVideo, fps: Int = frameRate, choice: String = preferred) {
        if (!enabled || choice !in qualities || fps !in listOf(15,30,60)) return
        nativeVideo = native
        frameRate = fps
        preferred = choice
        if (profile.isNotEmpty()) prefs.edit {
            putBoolean("native/$profile", native)
            putInt("fps/$profile", fps)
            putString("quality/$profile", choice)
        }
        governor.reset(12)
        handler.removeCallbacks(applyVideo)
        handler.postDelayed(applyVideo, 250)
    }
    fun setFlag(key: String, value: Boolean) {
        when (key) {
            "confirmToolbar" -> confirmToolbar = value
            "fine" -> fine = value
            "landscapeFull" -> landscapeFull = value
            "lens" -> lens = value
            "adaptive" -> { adaptive = value; governor.reset() }
            "shareClipboard" -> {
                localClipboard = value
                resetClipboard(clear = true)
            }
            else -> error("unknown option")
        }
        prefs.edit { putBoolean(key,value) }
    }
    fun pointer(value: Float) {
        pointerSize = value.coerceIn(.5f,1.5f)
        prefs.edit { putFloat(personalized("pointer"), pointerSize) }
        display?.refreshPointer()
    }
    fun disconnect() { if (confirmToolbar) { release(); confirmExit = true } else finish() }
    fun panel() { release(); mousePanel = !mousePanel }
    fun screens() { release(); switching = true }
    var collapsed by mutableStateOf(false)
    var settings by mutableStateOf(false)
    var details by mutableStateOf("")
    var stats by mutableStateOf("")
    var firstMs by mutableLongStateOf(0)
    var volume by mutableFloatStateOf(prefs.getFloat("volume", 85f))
        private set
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
    var localClipboard by mutableStateOf(prefs.getBoolean("shareClipboard", true))
        private set
    private var remoteClipboard by mutableStateOf<Boolean?>(false)
    val canShare get() = enabled && ownsInput && textAvailable && localClipboard && remoteClipboard != false
    val sharedClipboard get() = canShare && remoteClipboard == true
    private val route = ClipboardRoute()
    val pasteLabel get() = if (sharedClipboard) route.source.label else "电脑"
    private val stamp get() = clipboard.primaryClipDescription?.timestamp ?: 0L
    private var readStamp = 0L
    private var copying = false
    private var pasteAfterCopy = false
    private val clipboard get() = context.getSystemService(ClipboardManager::class.java)
    val video = Video(report = ::handle)
    private val keyboard = ControllerKeys(::sendKey) {
        if (it == "cut") rememberCut() else text(it)
    }

    private fun rememberCut() {
        resetClipboard()
        route.remote(stamp)
    }
    private fun resetClipboard(clear: Boolean = false) {
        pull = -1L
        copying = false
        pasteAfterCopy = false
        if (clear) route.clear() else route.cancel()
    }
    fun observeClipboard(): () -> Unit {
        if (!canShare) return {}
        val listener = ClipboardManager.OnPrimaryClipChangedListener {
            if (canShare) localChanged()
        }
        clipboard.addPrimaryClipChangedListener(listener)
        localChanged()
        return { clipboard.removePrimaryClipChangedListener(listener) }
    }
    private fun localChanged() {
        val now = stamp
        if (pull >= 0 && readStamp != now) resetClipboard()
        route.localChanged(now)
    }
    fun pasteFromComputer() {
        if (enabled && ownsInput) {
            resetClipboard()
            if (sharedClipboard) route.remote(stamp)
            chord(29, 47)
        }
    }

    private fun sendKey(scan: Int, down: Boolean) {
        video.post(command("key", "epoch" to epoch, "scan" to scan, "down" to down))
    }
    fun mousePressed() {
        pasteAfterCopy = false
        keyboard.flush()
    }

    fun toggleDirect() {
        release()
        direct = !direct
        prefs.edit { putBoolean("direct", direct) }
    }
    fun setPictureMode(value: PictureMode) {
        release()
        picture = value
        rememberZoom(1f)
        display?.reset()
        prefs.edit { putString(personalized("picture"), value.name) }
    }
    fun speed(value: Float) {
        sensitivity = value.coerceIn(.5f, 3f)
        prefs.edit { putFloat(personalized("speed"), sensitivity) }
    }
    fun toggleStats() {
        showStats = !showStats
        prefs.edit { putBoolean("stats", showStats) }
    }
    fun toggleFullscreen() {
        immersive = !immersive
        prefs.edit { putBoolean("fullscreen", immersive) }
    }
    fun externalKey(e: KeyEvent): Boolean {
        if (!enabled || !ownsInput || typing || settings || switching || confirmExit || e.isSystem || e.device?.isVirtual != false) return false
        if (e.action != KeyEvent.ACTION_DOWN && e.action != KeyEvent.ACTION_UP) return false
        val code = pcScan(e.scanCode)
        if (code == 0) return false
        keyboard.key(code, e.action == KeyEvent.ACTION_DOWN, sharedClipboard,
            e.isCtrlPressed && !e.isShiftPressed && !e.isAltPressed && !e.isMetaPressed)
        return true
    }
    fun start(surface: Surface) {
        if (!started && !ended) {
            started = true
            video.start(surface, login)
        }
    }
    fun finish() {
        if (ended) return
        ended = true
        handler.removeCallbacksAndMessages(null)
        draft.cancel(clear = true)
        video.stop()
        display = null
        onEnd()
    }
    fun release() {
        resetClipboard()
        keyboard.clear()
        display?.cancelInput()
        if (enabled) video.post(command("release"))
    }
    private fun handle(m: JSONObject) {
        if (ended) return
        when (m.getString("t")) {
            "ended" -> { onFailure(m.optString("message")); finish() }
            "notice" -> {
                draft.resolve(m.optLong("request",-1),false)
                notice(m.optString("message"))
                if (status == "切换画面中") enabled = true
            }
            "retry", "fallback", "desktop_pending" -> {
                enabled = false
                epoch = 0L
                typing = false
                settings = false
                confirmExit = false
                switching = false
                governor.reset()
                draft.cancel(clear = m.getString("t") == "desktop_pending")
                resetClipboard(clear = m.getString("t") != "fallback")
                keyboard.clear()
                if (m.getString("t") != "fallback") remoteClipboard = false
                display?.cancelInput()
                if (m.optString("t") != "fallback") {
                    source = ""
                    audio = false
                    stats = ""
                }
                status = when (m.optString("t")) {
                    "retry" -> "网络中断，正在重连 · ${m.getInt("attempt")}/5"
                    "fallback" -> if (m.optBoolean("avc",true)) "正在切换到 H.264" else "正在降低视频规格"
                    else -> "正在更新远端桌面"
                }
            }
            "stats" -> {
                val loss = if (m.isNull("loss")) "" else "  丢包 %.1f%%".format(m.getInt("loss") / 10f)
                stats = "${m.getInt("fps")} fps   ${m.getInt("rtt")} ms   %.1f Mbps".format(m.getLong("kbps") / 1000f) + loss
                val decode = m.optString("decodeMs","–")
                val displayTime = m.optString("displayMs","–")
                pipeline = "解码 $decode ms · 入队至显示 $displayTime ms · 跳过 ${m.optInt("discarded")} 帧"
                if (adaptive && enabled && !typing && !settings && !switching && !confirmExit &&
                    !draft.sending && pull < 0 && display?.idle == true) {
                    val levels = qualities.keys.filterNot { it == "auto" }
                    val limit = if (preferred != "auto") preferred
                        else if (width.toLong() * height > 1920L * 1080) "ultra" else "high"
                    val next = governor.sample(levels.indexOf(quality), levels.indexOf(limit),
                        m.optInt("rtt"), if (m.isNull("loss")) null else m.getInt("loss"))
                    if (next != null) view(screen, if (levels[next] == limit) preferred else levels[next], automatic = true)
                }
            }
            "connected" -> {
                resetClipboard(clear = true)
                // Legacy text peers have no dynamic notice. Modern peers
                // start disabled until the first ClipboardState.
                remoteClipboard = if (m.optBoolean("clipboardKeys", true)) false else null
                controlVersion = 0
                controlMode = if (m.optBoolean("inputControl")) "pending" else "owner"
                val id = if (m.isNull("peer")) "" else m.getString("peer")
                videoModes = m.optBoolean("videoModes")
                independentRates = m.optBoolean("pictureControls")
                restoreProfile(id)
                onConnected(id)
                opening = false
                login.remove("secret")
                login.remove("relay")
                textAvailable = m.optBoolean("text")
                status = "正在获取显示器"
                if (m.optBoolean("once")) notice("电脑仅允许本次控制")
                if (!m.isNull("enrolled")) notice("已保存可信设备授权")
            }
            "displays" -> {
                val screens = m.getJSONArray("list")
                count = screens.length()
                monitors = (0 until count).map { i ->
                    val d = screens.getJSONObject(i)
                    Monitor(d.getInt("id"),d.getInt("w"),d.getInt("h"),d.optBoolean("primary"))
                }
            }
            "ready" -> {
                enabled = false
                resetClipboard(clear = screen != m.getInt("id"))
                keyboard.clear()
                display?.cancelInput()
                epoch = m.getLong("epoch")
                width = m.getInt("w")
                height = m.getInt("h")
                draft.cancel(clear = screen != m.getInt("id"))
                screen = m.getInt("id")
                quality = m.getString("quality")
                val format = if (m.optBoolean("hevc")) "H.265" else "H.264"
                val decoder = if (m.optBoolean("hardware")) "硬解" else "软解"
                val limits = m.optJSONObject("video")
                val target = if (limits != null) " · 最高 ${limits.getInt("fps")} fps · ${limits.getInt("mbps")} Mbps" else ""
                details = "$width × $height   $format · $decoder · ${qualities[quality]}$target"
                status = "正在显示首帧"
            }
            "input_stalled" -> {
                resetClipboard()
                keyboard.clear()
                display?.cancelInput()
            }
            "clipboard_state" -> {
                remoteClipboard = textAvailable && m.getBoolean("enabled")
                if (remoteClipboard != true) resetClipboard(clear = true)
            }
            "input_state" -> {
                val info = m.getJSONObject("status")
                val mode = info.getString("mode")
                val version = info.getLong("version")
                if (version != controlVersion || mode != controlMode) {
                    resetClipboard(clear = true)
                    keyboard.clear()
                    draft.cancel(clear = false)
                    display?.ownershipChanged(mode == "owner")
                    if (mode != "owner") typing = false
                    controlMode = mode
                    controlVersion = version
                    operator = info.getLong("owner")
                }
            }
            "selected" -> { firstMs = m.optLong("firstMs"); enabled = true; status = "" }
            "cursor" -> display?.echo(m.getInt("x"), m.getInt("y"))
            "audio_state" -> source = m.optString("current")
            "text_result" -> {
                val ok = m.optString("status") == "ok"
                draft.resolve(m.getLong("request"),ok)
                if (pull >= 0 && m.getLong("request") == pull) {
                    val wasCopy = copying
                    val paste = pasteAfterCopy
                    val current = canShare && readStamp == stamp
                    resetClipboard()
                    val value = m.optString("value")
                    if (ok && current && validClipboardText(value)) {
                        clipboard.setPrimaryClip(ClipData.newPlainText("mini-remote", value))
                        if (wasCopy) route.remote(stamp) else {
                            route.clear()
                            notice("已复制电脑剪贴板文字")
                        }
                        if (paste) chord(29, 47)
                    } else if (paste) {
                        notice("未确认复制，已取消粘贴")
                    }
                    if (wasCopy || !current) return
                }
                if (!ok) notice(if (m.optString("status") == "disabled") "电脑未允许文本操作，请检查剪贴板权限和锁屏状态" else "对方未能完成文本操作")
            }
        }
    }
    fun view(id: Int, value: String, automatic: Boolean = false, modeChanged: Boolean = false) {
        if (!enabled || value !in qualities || id !in 1..count) return
        handler.removeCallbacks(applyVideo)
        if (!automatic && id == screen) {
            preferred = value
            if (profile.isNotEmpty()) prefs.edit { putString("quality/$profile",value) }
            governor.reset(12)
        }
        if (id == screen && value == quality && !modeChanged) return
        release()
        status = "切换画面中"
        enabled = false
        val choice = if (screen == id) value else preferred
        video.post(command("view", "epoch" to epoch, "id" to id, "quality" to wireQuality(choice),
            "video" to videoOptions(nativeVideo, frameRate, choice)))
    }
    fun key(vararg scans: Int) {
        if (!enabled || !ownsInput) return
        if (sharedClipboard && scans.size == 2 && scans[0] == 29 && scans[1] in 46..47) {
            text(if (scans[1] == 46) "copy" else "paste")
        } else {
            if (sharedClipboard && scans.contentEquals(intArrayOf(29,45))) rememberCut()
            chord(*scans)
        }
    }
    private fun chord(vararg scans: Int) {
        scans.forEach { sendKey(it, true) }
        scans.reversed().forEach { sendKey(it, false) }
    }
    fun sound() {
        audio = !audio
        video.post(command("sound", "volume" to if (audio) volume.roundToInt() else 0))
    }
    fun gain(value: Float) {
        volume = value.coerceIn(1f, 100f)
        prefs.edit { putFloat("volume", volume) }
        if (audio) video.post(command("sound","volume" to volume.roundToInt()))
    }
    fun text(action: String, input: String = "") {
        if (!enabled || !textAvailable || !ownsInput) return
        if (action != "input" && !canShare) {
            notice("请在手机和电脑上开启共享剪贴板")
            return
        }
        if (action == "paste") {
            localChanged()
            when (route.source) {
                PasteSource.WAIT -> { pasteAfterCopy = true; return }
                PasteSource.REMOTE -> { chord(29,47); return }
                PasteSource.CHOOSE -> { notice("未确认电脑复制，请在远控设置选择粘贴来源"); return }
                PasteSource.LOCAL -> Unit
            }
        }
        if (action != "input" && pull >= 0) {
            notice("请等待本次复制完成")
            return
        }
        val read = action == "pull" || action == "copy"
        val op = if (action == "phonePaste") "paste" else action
        val value = if (op == "push" || op == "paste")
            clipboard.primaryClip?.getItemAt(0)?.text?.toString().orEmpty() else input
        if (!read && !validClipboardText(value)) {
            notice("请提供 1 至 1536 字节的文字")
            return
        }
        serial++
        if (action == "input") {
            val id = serial
            if (value != draft.text || !draft.submit(id)) return
            handler.postDelayed({
                if (draft.resolve(id,false)) notice("未收到输入确认，草稿已保留，请核对电脑后再决定是否重发")
            }, 5000)
        }
        if (read) {
            resetClipboard()
            pull = serial
            readStamp = stamp
            copying = action == "copy"
            if (copying) route.copy(readStamp)
            val id = serial
            handler.postDelayed({
                if (pull == id) {
                    if (pasteAfterCopy) notice("复制超时，已取消粘贴")
                    resetClipboard()
                }
            }, 4000)
        }
        if (action == "phonePaste") route.clear()
        video.post(command("text", "epoch" to epoch, "action" to op, "value" to value, "request" to serial))
    }
}

@Composable internal fun Desktop(r: Remote) {
    val activity = checkNotNull(LocalActivity.current)
    val landscape = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
    val fullscreen = if (landscape) r.landscapeFull else r.immersive
    DisposableEffect(activity, fullscreen, landscape) {
        val bars = WindowCompat.getInsetsController(activity.window, activity.window.decorView)
        val old = bars.systemBarsBehavior
        if (fullscreen) {
            bars.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            bars.hide(WindowInsetsCompat.Type.systemBars())
        }
        onDispose {
            bars.show(WindowInsetsCompat.Type.systemBars())
            bars.systemBarsBehavior = old
        }
    }
    DisposableEffect(r, r.canShare) {
        val stop = r.observeClipboard()
        onDispose { stop() }
    }
    BackHandler(onBack = r::back)
    val remoteFocus = remember { FocusRequester() }
    LaunchedEffect(r.enabled, r.typing, r.settings) {
        if (r.enabled && !r.typing && !r.settings) remoteFocus.requestFocus()
    }
    Column(Modifier.fillMaxSize().background(Color(0xff081320)).safeDrawingPadding().imePadding()
        .onPreviewKeyEvent { r.externalKey(it.nativeKeyEvent) }
        .focusRequester(remoteFocus).focusable()) {
        Box(Modifier.weight(1f).fillMaxWidth(), contentAlignment = Alignment.Center) {
            AndroidView(factory = { RemoteDisplay(it, r).also { pane -> r.display = pane } },
                modifier = Modifier.fillMaxSize(), update = { it.update(r.epoch, r.width, r.height, r.enabled, r.typing && landscape) })
            if (!r.enabled) {
                Column(Modifier.fillMaxSize().background(Color(0xff081320)),
                    horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                    var approval by remember { mutableStateOf("") }
                    LaunchedEffect(r.opening) {
                        if (r.opening && r.requestOnly) {
                            var start = 0L
                            while (r.opening) {
                                if (r.video.awaitingApproval()) {
                                    if (start == 0L) start = SystemClock.elapsedRealtime()
                                    val seconds = (45L - (SystemClock.elapsedRealtime()-start)/1000).coerceAtLeast(0)
                                    approval = "等待电脑批准 · 剩余 $seconds 秒"
                                } else if (start != 0L) approval = "正在核对审批结果"
                                delay(200)
                            }
                        }
                    }
                    CircularProgressIndicator(color = Color(0xff74dece))
                    Spacer(Modifier.height(18.dp))
                    Text(r.target, color = Color(0xffb6cbe2), fontSize = 14.sp, maxLines = 2)
                    Text(if (r.opening && approval.isNotBlank()) approval else r.status, color = Color.White)
                    Tool(if (r.requestOnly && r.opening) "取消请求" else "取消连接", Color(0xffffaca1)) { r.finish() }
                }
            } else {
                if (r.showStats) Surface(Modifier.align(Alignment.TopStart).padding(8.dp),
                    color = Color(0xd414263b), shape = RoundedCornerShape(10.dp)) {
                    Column(Modifier.padding(horizontal = 12.dp, vertical = 6.dp)) {
                        Text(r.details, color = Color.White, fontSize = 12.sp)
                        Text(r.stats.ifEmpty { "正在采样" }, color = Color(0xff91e4d0), fontSize = 12.sp)
                    }
                }
                if (!r.ownsInput && !r.settings) {
                    Surface(Modifier.align(Alignment.TopCenter).padding(8.dp),
                        color=Color(0xf016293d), shape=RoundedCornerShape(14.dp)) {
                        Row(Modifier.padding(horizontal=12.dp),verticalAlignment=Alignment.CenterVertically) {
                            Text(r.controlLabel, color=Color.White, fontSize=13.sp, modifier=Modifier.padding(vertical=10.dp))
                            if (r.canTake) Tool("接管", Color(0xff74dece)) { r.requestControl("take") }
                        }
                    }
                } else if (r.showGuide && !r.typing && !r.settings && !r.switching && !r.confirmExit) {
                    LaunchedEffect(r) { delay(9000); r.hideGuide() }
                    Surface(Modifier.align(Alignment.TopCenter).padding(8.dp).widthIn(max=470.dp),
                        color=Color(0xf016293d),shape=RoundedCornerShape(16.dp)) {
                        Row(Modifier.padding(start=14.dp,end=6.dp),verticalAlignment=Alignment.CenterVertically) {
                            Text("轻点左键 · 长按右键 · 双指滚动或缩放\n双击按住拖动，也可点「鼠标」展开按键",
                                Modifier.weight(1f),fontSize=12.sp,color=Color.White,lineHeight=17.sp)
                            Tool("知道了",Color(0xff74dece),r::hideGuide)
                        }
                    }
                }
                if (!r.typing) FloatingTools(r)
            }
        }
        if (r.typing && r.enabled) Keyboard(r, landscape)
    }
    if (r.settings && r.enabled) RemoteOptions(r)
    if (r.switching && r.enabled) AlertDialog(onDismissRequest = { r.switching = false },
        title = { Text("切换屏幕") }, text = {
            Column(Modifier.verticalScroll(rememberScrollState())) {
                for (screen in r.monitors) TextButton(onClick = {
                    r.switching = false
                    r.view(screen.id, r.quality)
                },modifier = Modifier.fillMaxWidth()) {
                    Text(screen.label + if (screen.id == r.screen) "  ·  当前" else "")
                }
            }
        }, confirmButton = { TextButton(onClick = { r.switching = false }) { Text("关闭") } })
    if (r.confirmExit) AlertDialog(onDismissRequest = { r.confirmExit = false },
        title = { Text("断开远控？") }, text = { Text("将结束对 ${r.target} 的控制。") },
        confirmButton = { TextButton(onClick = r::finish) { Text("断开连接") } },
        dismissButton = { TextButton(onClick = { r.confirmExit = false }) { Text("继续控制") } })
}

@Composable private fun Keyboard(r: Remote, landscape: Boolean) {
    val input = r.draft.text
    val focus = remember { FocusRequester() }
    var shortcuts by remember(landscape) { mutableStateOf(false) }
    var literal by remember { mutableStateOf(false) }
    val keyboard = androidx.compose.ui.platform.LocalSoftwareKeyboardController.current
    LaunchedEffect(focus,literal) {
        focus.requestFocus()
        if (literal) keyboard?.hide() else keyboard?.show()
    }
    Row(Modifier.fillMaxWidth().background(Color.White), verticalAlignment = Alignment.CenterVertically) {
        if (landscape && !literal) IconButton(onClick = { shortcuts = !shortcuts }) {
            Icon(Icons.Default.MoreVert, if (shortcuts) "隐藏快捷键" else "显示快捷键")
        }
        val length = input.toByteArray().size
        TextField(input, { r.draft.text = it }, Modifier.weight(1f).focusRequester(focus),
            readOnly=literal,
            keyboardOptions = KeyboardOptions(autoCorrectEnabled = false),
            maxLines = if (landscape) 1 else 2, isError = length > 1536,
            placeholder = { Text(if (r.textAvailable) "输入文字后发送到电脑" else "当前电脑不支持文本输入",maxLines = 1) })
        TextButton(onClick = { literal = !literal },contentPadding=PaddingValues(horizontal=4.dp)) {
            Text(if(literal)"输入法" else "原样")
        }
        TextButton(onClick = { r.text("input", input) },
            enabled = !r.draft.sending && r.textAvailable && length in 1..1536) {
            Text(when { length > 1536 -> "超长"; r.draft.sending -> "等待确认"; else -> "发送" })
        }
        IconButton(onClick = { r.typing = false }) { Icon(Icons.Default.KeyboardArrowDown,"收起键盘") }
    }
    if (literal) LiteralKeys(r.draft,landscape) else if (!landscape || shortcuts) Shortcuts(r)
}

@Composable private fun Shortcuts(r: Remote) {
    Row(Modifier.horizontalScroll(rememberScrollState())) {
        for (label in r.shortcuts) {
            Tool(if (label == "Ctrl+V") "$label · ${r.pasteLabel}" else label) {
                r.key(*keyActions.getValue(label))
            }
        }
    }
}

@Composable private fun FloatingTools(r: Remote) {
    // Relative placement keeps the handle reachable across rotation and split-screen resizing.
    var x by remember { mutableFloatStateOf(.5f) }
    var y by remember { mutableFloatStateOf(1f) }
    BoxWithConstraints(Modifier.fillMaxSize().padding(8.dp)) {
        val width = minOf(maxWidth, if (r.collapsed) 52.dp else 438.dp)
        val height = if (r.mousePanel && !r.collapsed) 104.dp else 52.dp
        val dx = with(androidx.compose.ui.platform.LocalDensity.current) { (maxWidth-width).toPx() }
        val dy = with(androidx.compose.ui.platform.LocalDensity.current) { (maxHeight-height).toPx().coerceAtLeast(0f) }
        Surface(Modifier.width(width).height(height)
            .offset { IntOffset((dx*x).roundToInt(), (dy*y).roundToInt()) }
            .pointerInput(dx,dy) {
                detectDragGestures { change, drag ->
                    change.consume()
                    if (dx > 0) x = (x + drag.x / dx).coerceIn(0f,1f)
                    if (dy > 0) y = (y + drag.y / dy).coerceIn(0f,1f)
                }
            },
            shape = RoundedCornerShape(26.dp), color = Color(0xf216293d),
            contentColor = Color.White, shadowElevation = 5.dp) {
            Column {
              if (r.mousePanel && !r.collapsed) Row(Modifier.fillMaxWidth().height(52.dp)
                    .horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceEvenly) {
                if (!r.holding) for ((label,button) in listOf("左键" to 1, "中键" to 2, "右键" to 3)) {
                    Tool(label) { r.display?.virtualButton(button) }
                }
                Tool(if (r.holding) "松开左键" else "按住拖动", Color(0xff74dece)) { r.display?.toggleHold() }
                if (r.holding) Text("滑动画面，抬手松开",fontSize = 12.sp)
                else Tool(if (r.lens) "关闭放大镜" else "放大镜") { r.setFlag("lens",!r.lens) }
              }
              Row(Modifier.height(52.dp).fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.SpaceEvenly) {
                IconButton(onClick = { r.release(); r.collapsed = !r.collapsed }) {
                    Icon(if (r.collapsed) Icons.Default.Menu else Icons.Default.KeyboardArrowDown,
                        if (r.collapsed) "展开工具栏" else "收起工具栏", tint = Color(0xff79e4ce))
                }
                if (!r.collapsed) {
                    BoxWithConstraints(Modifier.weight(1f)) {
                        val buttons = r.toolbar.filter { it != "切屏" || r.count>1 }
                        val scale = androidx.compose.ui.platform.LocalDensity.current.fontScale.coerceAtLeast(1f)
                        val slots = ((maxWidth.value-6*scale)/(48*scale)).toInt().coerceAtLeast(1)
                        val count = if (buttons.size <= slots) buttons.size else slots-1
                        fun title(item: String) = if (item=="模式") (if(r.direct)"直触" else "触控板") else item
                        fun runTool(item: String) {
                            when(item) {
                                "模式" -> r.toggleDirect()
                                "键盘" -> r.openKeyboard()
                                "鼠标" -> r.panel()
                                "切屏" -> r.screens()
                                "复位" -> r.setPictureMode(PictureMode.FIT)
                            }
                        }
                        Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically,
                            horizontalArrangement=Arrangement.SpaceEvenly) {
                            for (item in buttons.take(count)) TextButton(onClick={ runTool(item) },
                                modifier=Modifier.width((if(item=="模式")54.dp else 48.dp)*scale),
                                contentPadding=PaddingValues(0.dp)) {
                                Text(title(item),maxLines=1,color=if(item=="鼠标" && r.mousePanel) Color(0xff74dece) else Color.White)
                            }
                            if (count < buttons.size) Box {
                                var expanded by remember { mutableStateOf(false) }
                                IconButton(onClick={expanded=true}) { Icon(Icons.Default.MoreVert,"更多操作") }
                                DropdownMenu(expanded=expanded,onDismissRequest={expanded=false}) {
                                    for(item in buttons.drop(count)) DropdownMenuItem(
                                        text={Text(title(item))},onClick={ expanded=false; runTool(item) })
                                }
                            }
                        }
                    }
                    IconButton(onClick = { r.release(); r.settings = true }) { Icon(Icons.Default.Settings, "远控设置") }
                    IconButton(onClick = r::disconnect) { Icon(Icons.Default.Close, "断开", tint = Color(0xffffaca1)) }
                }
                }
            }
        }
    }
}

@Composable private fun RemoteOptions(r: Remote) {
    Dialog(onDismissRequest = { r.settings = false }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Surface(Modifier.padding(12.dp).widthIn(max = 480.dp).fillMaxWidth().heightIn(max = 680.dp),
            shape = RoundedCornerShape(24.dp), color = Color(0xff12243a), contentColor = Color.White) {
            Column(Modifier.padding(horizontal = 18.dp, vertical = 12.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("远控设置", Modifier.weight(1f), fontWeight = FontWeight.Bold, fontSize = 20.sp)
                    IconButton(onClick = { r.settings = false }) { Icon(Icons.Default.Close, "关闭设置") }
                }
                Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(verticalAlignment=Alignment.CenterVertically) {
                        Text(r.controlLabel, Modifier.weight(1f), color=Color(0xff8de9d5), fontSize=14.sp)
                        if (r.controlVersion != 0L && (r.ownsInput || r.canTake)) {
                            Tool(if (r.ownsInput) "释放控制" else "接管控制") {
                                r.requestControl(if (r.ownsInput) "yield" else "take")
                                r.settings = false
                            }
                        }
                    }
                    Text(r.details, color = Color(0xff8de9d5), fontSize = 14.sp)
                    Text(r.stats, fontSize = 13.sp)
                    if (r.pipeline.isNotEmpty()) Text(r.pipeline, color = Color(0xffb6cbe2),fontSize = 12.sp)
                    Text("连接就绪至可操作  ${r.firstMs} ms", color = Color(0xffb6cbe2), fontSize = 12.sp)
                    Choices(PictureMode.entries.map { it.title }, r.picture.ordinal) { r.setPictureMode(PictureMode.entries[it]) }
                    if (r.count > 1) Choices(r.monitors.map { it.label },r.screen-1) {
                        r.settings = false
                        r.view(it+1,r.quality)
                    }
                    Text("画面设置", fontWeight = FontWeight.Bold)
                    if (r.videoModes) {
                        Choices(listOf("1080p", "原画 · 最高 4K"), if (r.nativeVideo) 1 else 0) {
                            r.videoMode(native = it == 1)
                        }
                        val rates = if (r.independentRates) listOf(15,30,60) else listOf(30,60)
                        if (!r.independentRates && r.preferred == "smooth") {
                            Text("旧版设备的流畅档固定为 15 fps")
                        } else Choices(rates.map { "$it fps" }, rates.indexOf(r.frameRate).coerceAtLeast(0)) {
                            r.videoMode(fps = rates[it])
                        }
                    } else Text("旧版设备仅支持默认分辨率和帧率")
                    Choices(qualities.values.toList(), qualities.keys.indexOf(r.preferred)) {
                        r.videoMode(choice = qualities.keys.elementAt(it))
                    }
                    Tool("恢复推荐设置") { r.videoMode(true, 60, "auto") }
                    Text("外接鼠标移入画面", fontSize = 14.sp)
                    val delays = listOf(0,300,500,-1)
                    Choices(listOf("立即", "300 ms", "500 ms", "点击后"), delays.indexOf(r.mouseDelay)) {
                        r.chooseDelay(delays[it])
                    }
                    Text("触控板指针速度   %.2f ×".format(r.sensitivity), fontSize = 14.sp)
                    Slider(r.sensitivity, r::speed, valueRange = .5f..3f, steps = 49, colors = sliderColors())
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        val wide = LocalConfiguration.current.orientation == Configuration.ORIENTATION_LANDSCAPE
                        Tool(if (if (wide) r.landscapeFull else r.immersive) "退出全屏" else "进入全屏") {
                            if (wide) r.setFlag("landscapeFull",!r.landscapeFull) else r.toggleFullscreen()
                        }
                        Tool(if (r.showStats) "隐藏统计" else "显示统计") { r.toggleStats() }
                    }
                    Text("指针大小   ${(r.pointerSize*100).roundToInt()}%",fontSize = 14.sp)
                    Slider(r.pointerSize,r::pointer,valueRange = .5f..1.5f,steps = 9,colors = sliderColors())
                    Option("横屏自动全屏",r.landscapeFull) { r.setFlag("landscapeFull",it) }
                    Option("慢速精细移动",r.fine) { r.setFlag("fine",it) }
                    Option("移动时显示放大镜",r.lens) { r.setFlag("lens",it) }
                    Option("浮条断开前确认",r.confirmToolbar) { r.setFlag("confirmToolbar",it) }
                    Option("弱网自动调整画质",r.adaptive) { r.setFlag("adaptive",it) }
                    Text("网络持续拥堵时逐档降低，恢复后逐档回到所选画质。可能影响同屏其他用户。",color = Color(0xffb6cbe2),fontSize = 12.sp)
                    HorizontalDivider(color = Color(0xff3a5069))
                    if (r.source.isNotEmpty()) {
                        Tool((if (r.audio) "静音" else "播放声音") + " · " + r.source) { r.sound() }
                        if (r.audio) Slider(r.volume, r::gain, valueRange = 1f..100f, colors = sliderColors())
                    } else Text("电脑未共享声音", color = Color(0xffb6cbe2), fontSize = 13.sp)
                    Option("共享文字剪贴板", r.localClipboard) { r.setFlag("shareClipboard", it) }
                    if (r.ownsInput) {
                        Text("Ctrl+V · ${r.pasteLabel}", fontSize = 14.sp)
                        Row(Modifier.horizontalScroll(rememberScrollState())) {
                            Tool("粘贴电脑剪贴板") { r.pasteFromComputer() }
                            if (r.sharedClipboard) Tool("粘贴手机文字") { r.text("phonePaste") }
                        }
                        if (r.canShare) Row(Modifier.horizontalScroll(rememberScrollState())) {
                            Tool("发送剪贴板到电脑") { r.text("push") }
                            Tool("读取电脑剪贴板") { r.text("pull") }
                        }
                    }
                    Customize(r)
                    Text("工具栏可以拖动。轻点左键，长按右键，双击按住拖动。双指滚动或缩放，三指打开键盘。",
                        color = Color(0xffb6cbe2),style = MaterialTheme.typography.bodySmall)
                }
            }
        }
    }
}

@Composable private fun Option(label: String, checked: Boolean, change: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Text(label,Modifier.weight(1f),fontSize = 14.sp)
        Switch(checked = checked,onCheckedChange = change)
    }
}

@Composable private fun sliderColors() = SliderDefaults.colors(
    thumbColor = Color(0xff74dece), activeTrackColor = Color(0xff74dece), inactiveTrackColor = Color(0xff456078)
)

@Composable private fun Choices(items: List<String>, selected: Int, choose: (Int) -> Unit) {
    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
        items.forEachIndexed { index, label ->
            val on = index == selected
            Surface(onClick = { choose(index) }, shape = RoundedCornerShape(12.dp),
                color = if (on) Color(0xff74dece) else Color(0xff233c56),
                contentColor = if (on) Color(0xff092539) else Color.White) {
                Text(label, Modifier.padding(horizontal = 13.dp, vertical = 10.dp), fontSize = 14.sp)
            }
        }
    }
}

@Composable private fun Tool(label: String, color: Color = Color.White, action: () -> Unit) {
    TextButton(onClick = action) { Text(label, color = color, maxLines = 1) }
}
