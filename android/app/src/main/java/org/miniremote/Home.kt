package org.miniremote

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.net.wifi.WifiManager
import android.provider.OpenableColumns
import android.widget.Toast
import androidx.compose.runtime.*
import androidx.core.content.edit
import kotlinx.coroutines.*
import org.json.JSONObject
import org.json.JSONArray
import java.io.File
import java.util.UUID

internal data class Computer(
    val ip: String, val name: String, val os: String, val host: String,
    val identity: Boolean, val expected: String, val utf8: Boolean, val bound: Boolean, val paused: Boolean,
    val availability: String = "待检查"
) {
    val profileId get() = expected.ifBlank { if (bound) host else "" }
    companion object {
        fun parse(j: JSONObject) = Computer(
            j.getString("ip"), j.optString("name").ifBlank { "未命名电脑" },
            when (j.optString("os")) { "linux" -> "Deepin"; "windows" -> "Windows"; "android" -> "Android"; else -> "电脑" },
            j.optString("id"), j.optBoolean("identity"), j.optString("expected"),
            j.optBoolean("utf8_name"), j.optBoolean("bound"), j.optBoolean("paused"),
            when {
                j.optBoolean("control_reachable") -> "在线"
                j.optBoolean("chat_reachable") -> "会话在线"
                j.has("chat_reachable") && !j.optBoolean("chat_reachable") && !j.optBoolean("control_reachable") -> "未响应"
                else -> "待检查"
            }
        )
    }
}
internal data class Entry(
    val text: String, val mine: Boolean, val id: String = "", val size: Long = 0,
    val status: String = "", val file: File? = null, val image: Boolean = false,
    val bytes: Long = 0, val speed: Long = 0, val eta: Long = -1, val paused: Boolean = false
) {
    val active get() = id.isNotEmpty() && status !in listOf("完成","已取消","失败","中断","待确认","等待接收")
}
internal class Conversation(val sid: String, val ip: String, val verified: Boolean, val peer: String = "") {
    val entries = mutableStateListOf<Entry>()
    var open by mutableStateOf(true)
    var unread by mutableIntStateOf(0)
    val compose = Draft()
    var draft: String
        get() = compose.text
        set(next) { compose.text = next }
    var preparing by mutableStateOf(false)
    val transferring get() = preparing || entries.any { it.active || it.status == "等待接收" }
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
    private val progress = TransferProgress(context)
    var notifyTransfers by mutableStateOf(prefs.getBoolean("transferNotifications",false))
        private set
    fun notifications(on: Boolean) {
        notifyTransfers = on
        prefs.edit { putBoolean("transferNotifications",on) }
        progress.update(on,chats)
    }
    var pendingShare by mutableStateOf<Incoming?>(null)
        private set
    var pickRecipient by mutableStateOf(false)
    var pendingNames by mutableStateOf(emptyList<String>())
        private set
    fun discardShare() { pendingShare=null; pendingNames=emptyList(); pickRecipient=false }
    fun handleIntent(intent: Intent) {
        if (intent.action == context.packageName+".TRANSFERS") {
            if (remote==null) { selected=null; page=1 }
            return
        }
        val newShare=runCatching { incoming(intent,context.packageName+".received") }
            .getOrElse { notice("请选择不超过 16 个文件或 8 KiB 以内的文字"); return } ?: return
        if (pendingShare!=null || preparingFile || remote!=null) { notice("请先完成当前操作，再重新分享"); return }
        if (newShare.files.any {
            context.checkUriPermission(it,android.os.Process.myPid(),android.os.Process.myUid(),
                Intent.FLAG_GRANT_READ_URI_PERMISSION) != android.content.pm.PackageManager.PERMISSION_GRANTED
        }) { notice("未获得文件的临时读取权限，请在会话里选择文件"); return }
        preview(newShare)
    }
    fun preview(batch: Incoming) {
        if (pendingShare!=null || preparingFile) { notice("请先处理上一批文件"); return }
        if (batch.files.size>MAX_BATCH) { notice("每次最多选择 16 个文件"); return }
        pendingShare=batch
        pickRecipient=false
        if(batch.files.isNotEmpty()) work {
            try {
                val names=withContext(Dispatchers.IO) { batch.files.map(::displayName) }
                if (pendingShare===batch) pendingNames=names
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) {
                if (pendingShare===batch) { discardShare(); notice("无法读取待分享文件，请重新选择") }
            }
        }
    }
    fun confirmShare(c: Conversation, batch: Incoming) {
        if (pendingShare!==batch || c!==selected || !c.open || preparingFile) return
        if (batch.files.isEmpty()) {
            val draft = if (c.draft.isEmpty()) batch.text else c.draft+"\n"+batch.text
            if (draft.toByteArray().size>8192) { notice("合并后超过 8 KiB，请先处理现有草稿"); return }
            c.draft=draft
        } else {
            if (pendingNames.size != batch.files.size) return
            sendBatch(c,batch.files,pendingNames)
        }
        discardShare()
    }
    private fun displayName(uri: Uri): String {
        require(uri.scheme=="content")
        return context.contentResolver.query(uri,arrayOf(OpenableColumns.DISPLAY_NAME),null,null,null)?.use {
            if (it.moveToFirst()) it.getString(0) else null
        } ?: "file.bin"
    }
    private val outgoing = File(context.cacheDir, "outgoing").apply { mkdirs() }
    private val staged = mutableMapOf<String, MutableSet<File>>()
    var downloads by mutableStateOf(listOf<File>())
    var ip by mutableStateOf(prefs.getString("last", "").orEmpty())
    var recents by mutableStateOf(loadRecents(prefs.getString("recent","[]") ?: "[]"))
        private set
    var selectedPeer by mutableStateOf("")
        private set
    private val controls = context.getSharedPreferences("remote-controls",Context.MODE_PRIVATE)
    private val expectedPeer get() = selectedPeer.ifBlank { current?.expected.orEmpty() }
    private fun loadQuality(peer: String) {
        val default = prefs.getString("quality","auto")
        quality = (if (peer.isNotEmpty()) controls.getString("quality/$peer", default) else default)
            ?.takeIf { it in qualities } ?: "auto"
    }
    fun chooseTarget(code: TargetCode) {
        changeAddress(code.ip)
        password = ""; problem = ""; needsAdd = false
        selectedPeer = code.peer
        mode = "request"
        loadQuality(selectedPeer)
        page = 0
    }
    fun clearRecents() {
        recents = emptyList()
        prefs.edit { remove("recent"); remove("last"); remove("lastConnected") }
        if (ip.isNotEmpty()) changeAddress("")
    }
    var password by mutableStateOf("")
    var mode by mutableStateOf("request")
    var quality by mutableStateOf(prefs.getString("quality", "auto")?.takeIf { it in qualities } ?: "auto")
    var allowHevc by mutableStateOf(prefs.getBoolean("hevc", true))
        private set
    var keepHistory by mutableStateOf(false)
        private set
    var profiles by mutableStateOf(emptyMap<String, Profile>())
        private set
    var editProfile by mutableStateOf<String?>(null)
    var archiveFor by mutableStateOf<String?>(null)
    var update by mutableStateOf<UpdateResult?>(null)
    var checking by mutableStateOf(false)
    var savingPolicy by mutableStateOf(false)
    fun chooseQuality(q: String) {
        require(q in qualities)
        quality = q
        if (expectedPeer.isNotEmpty()) controls.edit { putString("quality/$expectedPeer", q) }
        else prefs.edit { putString("quality", q) }
    }
    fun preferHevc(value: Boolean) {
        allowHevc = value
        prefs.edit { putBoolean("hevc", value) }
    }
    fun storeChats(enabled: Boolean) {
        if (savingPolicy || !ready) return
        savingPolicy = true
        work {
            try {
                withContext(Dispatchers.IO) {
                    Native.run("history_set","policy" to fields("chat" to enabled,"transfer" to false,
                        "connection" to false,"days" to 30))
                }
                keepHistory = enabled
            } finally { savingPolicy = false }
        }
    }
    suspend fun archive(peer: String, offset: Int): List<ArchiveRow> = withContext(Dispatchers.IO) {
        Native.run("history_list","kind" to "chat","offset" to offset,"peer" to peer)
            .getJSONArray("result").rows().map { ArchiveRow.parse(it) }
    }
    suspend fun eraseArchive() = withContext(Dispatchers.IO) {
        Native.run("history_clear","kind" to "chat")
    }
    private suspend fun loadProfiles(): Map<String,Profile> = withContext(Dispatchers.IO) {
        Native.run("devices").getJSONArray("result").rows().associate {
            it.getString("id") to Profile(it.optString("alias"), it.optBoolean("favorite"), it.optString("group"))
        }
    }
    fun saveProfile(id: String, profile: Profile) = work {
        require(id.isNotBlank())
        withContext(Dispatchers.IO) {
            Native.run("organize", "device" to fields("id" to id, "alias" to profile.alias.trim(),
                "favorite" to profile.favorite, "group" to profile.group))
        }
        profiles = loadProfiles()
        editProfile = null
    }
    var updateDays by mutableIntStateOf(prefs.getInt("updateDays",1))
        private set
    var downloadProgress by mutableIntStateOf(-1)
        private set
    var installer by mutableStateOf<File?>(null)
        private set
    private var transfer: Job? = null
    private var checkAfter = 0L
    private var updateLoop: Job? = null
    val updateSafe get() = remote==null && !preparingFile && chats.none { it.open && it.transferring }
    fun changeUpdateDays(days: Int) {
        require(days in listOf(0,1,7,30))
        updateDays=days
        prefs.edit { putInt("updateDays",days) }
        automaticCheck()
    }
    private fun automaticCheck() {
        if (!ready || BuildConfig.BUILD_TYPE!="release" || !visible || !updateSafe) return
        val now=System.currentTimeMillis()
        if (now>=checkAfter && updateDue(updateDays,prefs.getLong("lastCheck",0),prefs.getInt("checkVersion",0),
                now,BuildConfig.VERSION_CODE)) checkUpdate(true)
    }
    fun checkUpdate(auto: Boolean=false) {
        if (checking || downloadProgress>=0) return
        checking = true
        checkAfter = System.currentTimeMillis()+3600000L
        work {
            try {
                val result = withContext(Dispatchers.IO) { AndroidUpdates.check() }
                if (result.asset!=update?.asset) { installer?.delete(); installer=null }
                update=result
                prefs.edit {
                    putLong("lastCheck",System.currentTimeMillis())
                    putInt("checkVersion",BuildConfig.VERSION_CODE)
                }
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { if (!auto) notice("未能读取发布信息，请检查网络") }
            finally { checking=false }
        }
    }
    fun downloadUpdate(asset: ApkAsset) {
        if (checking || downloadProgress>=0 || asset!=update?.asset || !updateSafe) return
        downloadProgress=0
        transfer=work {
            try {
                installer=withContext(Dispatchers.IO) {
                    AndroidUpdates.download(context,asset) { percent ->
                        scope.launch { if (downloadProgress>=0) downloadProgress=percent }
                    }
                }
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { notice("下载或校验失败，请检查网络和最新发布。没有安装此文件。") }
            finally { downloadProgress=-1; transfer=null }
        }
    }
    fun cancelDownload() { transfer?.cancel() }

    var backingUp by mutableStateOf(false)
        private set
    fun archiveData(uri: Uri,password: String,restore: Boolean) {
        if (backingUp || !ready || !updateSafe) return
        backingUp=true
        work {
            try {
                withContext(Dispatchers.IO) { backupData(context,uri,password,restore) }
                if (restore) profiles=loadProfiles()
                notice(if (restore) "已导入备份，远控授权需单独申请" else "已导出加密备份，请保管好密码")
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { notice("无法处理备份，请检查密码、文件和可用空间") }
            finally { backingUp=false }
        }
    }
    var remote by mutableStateOf<Remote?>(null)
    var ready by mutableStateOf(false)
    var searching by mutableStateOf(false)
    private var nextTextId = 0L
    private var localIps by mutableStateOf(emptySet<String>())
    val invalidAddress get() = addressError(ip,localIps)
    var checkingAddress by mutableStateOf(false)
        private set
    var problem by mutableStateOf("")
    var needsAdd by mutableStateOf(false)
    var hint by mutableStateOf("正在初始化")
    var address by mutableStateOf("")
    var computers by mutableStateOf(listOf<Computer>())
    var invitation by mutableStateOf<JSONObject?>(null)
    var selected by mutableStateOf<Conversation?>(null)
    val chats = mutableStateListOf<Conversation>()
    var adding by mutableStateOf(false)
    var page by mutableIntStateOf(0)
    private var visible = false
    var preparingFile by mutableStateOf(false)
        private set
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
            File(context.cacheDir,"updates").listFiles()?.filter { it.isFile }?.forEach(File::delete)
            // Files staged during a previous process cannot have a live sender.
            outgoing.listFiles()?.forEach { folder ->
                if (folder.isDirectory) {
                    folder.listFiles()?.filter(File::isFile)?.forEach(File::delete)
                    folder.delete()
                }
            }
        }
        keepHistory = withContext(Dispatchers.IO) {
            Native.run("history_policy").getJSONObject("result").getBoolean("chat")
        }
        profiles = loadProfiles()
        if (prefs.getBoolean("lastConnected",false) && ip == prefs.getString("last",null)) {
            selectedPeer = recents.firstOrNull { it.ip == ip }?.peer.orEmpty()
            loadQuality(selectedPeer)
        }
        ready = true
        // The isolated ARM lab does not advertise the phone or consume fixture events.
        if (BuildConfig.LOCAL_LAB) return@work
        progress.clear()
        automaticCheck()
        refreshFiles()
        listen()
        refresh()
        while (scope.isActive) {
            val events = withContext(Dispatchers.IO) { Native.run("events").getJSONArray("events") }
            for (i in 0 until events.length()) receive(events.getJSONObject(i))
            if (events.length()>0 && notifyTransfers) progress.update(true,chats)
            delay(if (visible) 90 else 800)
        }
    }
    private fun listen() {
        if (!ready || BuildConfig.LOCAL_LAB) return
        val previous = chatListener
        val on = visible
        chatListener = work {
            previous?.join()
            invokeChat(command("listen", "on" to on))
        }
    }
    private var rescan: Job? = null
    private var networkRevision = 0L
    fun networkChanged() {
        remote?.video?.networkAvailable()
        if (!ready || !visible || remote != null || BuildConfig.LOCAL_LAB) return
        networkRevision++
        rescan?.cancel()
        rescan = scope.launch {
            delay(550)
            while (searching && visible && remote == null) delay(150)
            if (visible && remote == null) refresh()
        }
    }
    fun foreground(on: Boolean) {
        visible = on
        listen()
        updateLoop?.cancel()
        if (on && BuildConfig.BUILD_TYPE=="release") updateLoop=work {
            while (visible) { automaticCheck(); delay(60000) }
        }
        if (!on) { rescan?.cancel(); remote?.finish() }
        else if (ready && !searching) networkChanged()
    }
    fun destroy() {
        remote?.finish()
        progress.clear()
        scope.cancel()
        if (ready) kotlin.concurrent.thread { runCatching { Native.run("chat", "command" to command("stop")) } }
    }
    fun refresh(manual: Boolean = false) {
        if (!ready || searching || BuildConfig.LOCAL_LAB) return
        // A partially typed or failed target must not become a background discovery address.
        val confirmed = prefs.getBoolean("lastConnected",false) && ip == prefs.getString("last",null)
        val scanIp = ip.takeIf { (manual || confirmed) && invalidAddress == null }
        val revision = networkRevision
        searching = true
        work {
            try {
                val result = withContext(Dispatchers.IO) {
                    val wifi = context.getSystemService(WifiManager::class.java)
                    val lock = wifi?.createMulticastLock("mini-remote-discovery")
                    runCatching { lock?.acquire() }
                    try {
                        val ips = linkedSetOf<String>()
                        scanIp?.let(ips::add)
                        if (!BuildConfig.APPLICATION_ID.endsWith(".lab")) ips += LanDiscovery.hints(context)
                        ensureActive()
                        Native.run("scan", "hints" to JSONArray(ips.take(16)))
                    }
                    finally { if (lock?.isHeld == true) lock.release() }
                }
                if (revision != networkRevision) return@work
                val devices = result.getJSONArray("devices")
                computers = (0 until devices.length()).map { Computer.parse(devices.getJSONObject(it)) }
                    .sortedByDescending { it.bound }
                val addresses = result.getJSONArray("addresses")
                localIps = (0 until addresses.length()).map { addresses.getString(it) }.toSet()
                address = localIps.joinToString(" · ")
                hint = if (computers.isEmpty()) "没有发现电脑，可输入 IPv4 直连" else "发现 ${computers.size} 台设备"
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { hint = "发现失败，仍可通过 IPv4 连接"; notice(hint) }
            finally { searching = false }
        }
    }
    fun changeAddress(value: String) {
        val next = value.trim()
        if (next == ip) return
        ip = next
        selectedPeer = ""
        loadQuality(current?.profileId.orEmpty())
        problem = ""
        needsAdd = false
        password = ""
        // Reconfirm any device-specific choice when the address changes.
        if (mode == "trusted") mode = "request"
        if (mode == "enroll") mode = "password"
    }
    fun pick(c: Computer) {
        problem = ""
        needsAdd = false
        password = ""
        ip = c.ip
        selectedPeer = c.expected
        loadQuality(c.profileId)
        mode = if (c.bound && !c.paused) "trusted" else "request"
        page = 0
    }
    fun forget(c: Computer) = work {
        withContext(Dispatchers.IO) { Native.run("forget", "host" to c.host) }
        mode = "request"
        refresh()
    }
    private fun route(knownRequired: Boolean, action: () -> Unit) {
        if (!ready || remote != null || checkingAddress) return
        invalidAddress?.let { problem = it; return }
        val address = ip
        val choice = mode
        val expected = expectedPeer
        if (selectedPeer.isNotBlank() && !current?.expected.isNullOrBlank() && current?.expected != selectedPeer) {
            problem = "设备身份与已保存的记录不一致，请在电脑端核对。"
            return
        }
        checkingAddress = true
        problem = ""
        needsAdd = false
        work {
            try {
                val info = withContext(Dispatchers.IO) { Native.run("route","ip" to address) }
                if (address != ip || choice != mode || expected != expectedPeer || !visible || page != 0 || remote != null || selected != null) return@work
                if (knownRequired && info.getBoolean("add")) {
                    needsAdd = true
                    problem = "请先添加 $address，对方同意后再发起控制或会话。"
                } else action()
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) { if (address == ip) problem = e.message ?: "无法检查地址" }
            finally { checkingAddress = false }
        }
    }
    fun connect() = route(mode == "request", ::startRemote)

    // The relay is not the computer's IP. Never put it in direct discovery,
    // address history or chat. The native worker re-parses and verifies the code.
    fun connectRelay(target: RelayTarget, secret: String) {
        if (!ready || !visible || checkingAddress || remote != null || page != 0) return
        if (!(secret.isEmpty() && target.saved) && !passwordValid(secret)) return
        password = ""
        problem = ""
        needsAdd = false
        val login = command("open", "mode" to if (secret.isEmpty()) "trusted" else "password",
            "relay" to target.code, "secret" to secret, "ip" to target.ip,
            "label" to "中继 · " + target.peer.drop(4).take(8),
            "identity" to true, "expected" to target.peer, "host" to target.binding,
            "quality" to wireQuality(quality), "allowHevc" to allowHevc,
            "video" to videoOptions(controls.getBoolean("native/${target.peer}",true),
                controls.getInt("fps/${target.peer}",30).takeIf { it in listOf(15,30,60) } ?: 30, quality))
        remote = Remote(context, login, ::notice, onFailure = { problem = it }) {
            remote = null
            if (visible) refresh()
        }
    }

    private fun startRemote() {
        val device = current
        if (mode == "trusted" && (device?.bound != true || device.paused)) { problem = "请选择授权有效的已绑定电脑"; return }
        if (mode in listOf("password","enroll") && !passwordValid(password)) {
            problem = "请输入电脑端设置的 6 至 128 位长期密码"; return
        }
        if (ip != prefs.getString("last",null)) prefs.edit {
            putString("last", ip)
            putBoolean("lastConnected", false)
        }
        val fps = if (expectedPeer.isEmpty()) 60 else controls.getInt("fps/$expectedPeer",
            if (controls.getBoolean("fps60/$expectedPeer",true)) 60 else 30).takeIf { it in listOf(15,30,60) } ?: 60
        val native = expectedPeer.isEmpty() || controls.getBoolean("native/$expectedPeer",true)
        val login = command("open", "mode" to mode, "ip" to ip, "label" to device?.name,
            "secret" to if (mode in listOf("password","enroll")) password else "",
            "video" to videoOptions(native, fps, quality),
            "quality" to wireQuality(quality), "allowHevc" to allowHevc, "identity" to (device?.identity == true || expectedPeer.isNotBlank()),
            "host" to device?.takeIf { it.bound }?.host.orEmpty(),
            "utf8" to (device?.utf8 == true), "expected" to expectedPeer)
        password = ""
        remote = Remote(context, login, ::notice, onFailure = { problem = it },
            onConnected = { peer ->
                selectedPeer = peer
                val recent = Recent(login.getString("ip"),device?.name.orEmpty().take(60),peer)
                recents = rememberRecent(recents,recent)
                prefs.edit {
                    putBoolean("lastConnected",true)
                    putString("recent",JSONArray(recents.map { fields("ip" to it.ip,"name" to it.name,"peer" to it.peer) }).toString())
                }
            }) {
            remote = null
            if (visible) refresh()
        }
    }
    private suspend fun invokeChat(data: JSONObject) = withContext(Dispatchers.IO) {
        Native.run("chat", "command" to data)
    }
    fun chat(data: JSONObject) = work { invokeChat(data) }
    fun sendDraft(c: Conversation) {
        if (!c.open || c.draft.isBlank()) return
        val value = c.draft
        val id = ++nextTextId
        if (!c.compose.submit(id)) return
        work {
            try {
                invokeChat(command("text", "sid" to c.sid, "text" to value, "request" to id))
                delay(6000)
                if (c.compose.resolve(id,false)) notice("发送状态未知，草稿已保留")
            } catch (e: CancellationException) { throw e }
            catch (e: Exception) {
                c.compose.resolve(id,false)
                notice("消息未发送，草稿已保留")
            }
        }
    }
    fun add() = route(false, ::startAdd)
    private fun startAdd() {
        adding = true
        work {
            try { invokeChat(command("direct_add", "value" to ip, "sid" to "d-" + UUID.randomUUID())) }
            catch (e: Exception) { adding = false; throw e }
        }
    }
    fun talk() = route(true, ::startChat)
    private fun startChat() {
        val c = chats.find { it.ip == ip && it.open && (expectedPeer.isEmpty() || it.peer == expectedPeer) }
        if (c != null) { selected = c; c.unread = 0; return }
        chat(command("connect", "ip" to ip, "expected" to expectedPeer,
            "identity" to (expectedPeer.isNotEmpty() || current?.identity != false)))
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
    fun sendFile(c: Conversation, uri: Uri) = sendBatch(c,listOf(uri),null)
    private fun sendBatch(c: Conversation, uris: List<Uri>, names: List<String>?) = work {
        val pending = c.entries.count { it.active || it.status in listOf("等待接收","待确认") }
        check(uris.size in 1..MAX_BATCH && pending+uris.size<=MAX_BATCH) { "会话最多同时处理 16 个文件，请稍后再试" }
        check(c.open) { "会话已关闭" }
        check(!preparingFile) { "请等待上一份文件准备完成" }
        preparingFile = true
        c.preparing = true
        try {
            var failed=0
            for ((index,uri) in uris.withIndex()) {
                if (!c.open) { notice("会话已结束，已停止发送"); return@work }
                notice("准备文件 ${index+1} / ${uris.size}")
                try { stageDocument(c,uri,names?.get(index)) }
                catch (e: CancellationException) { throw e }
                catch (_: Exception) { failed++ }
            }
            if (failed>0) notice("$failed 个文件准备失败，请检查文件名、空间和读取权限")
        } finally {
            preparingFile = false
            c.preparing = false
        }
    }

    private suspend fun stageDocument(c: Conversation, uri: Uri, expectedName: String?) {
        val file = withContext(Dispatchers.IO) {
            val resolver = context.contentResolver
            val name = displayName(uri)
            require(expectedName==null || expectedName==name)
            require(name.toByteArray().size <= 220 && name.none { it.isISOControl() })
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
        if (!c.open) { removeTemp(file); error("会话已结束") }
        staged.getOrPut(c.sid) { mutableSetOf() }.add(file)
        try {
            invokeChat(command("file", "sid" to c.sid, "path" to file.absolutePath))
            // Wait for the desktop protocol to open this file before staging another.
            val opened = withTimeoutOrNull(15000) {
                while (c.open && staged[c.sid]?.contains(file)==true) delay(80)
                true
            }
            check(opened==true && c.open)
        }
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
            "direct_result" -> {
                adding = false
                problem = v.optString("error")
                if (problem.isBlank()) notice("已添加设备，请选择控制或会话")
                refresh()
            }
            "ready" -> {
                val c = Conversation(sid, peer, v.optBoolean("verified"), v.optString("peer"))
                chats.add(0, c)
                if (v.optBoolean("out")) openChat(c) else notice("$peer 已建立设备会话")
            }
            "error", "verify_failed" -> {
                chats.find { it.sid == sid }?.compose?.resolve(v.optLong("request",-1),false)
                notice(v.optString("message"))
            }
            "closed" -> {
                staged.remove(sid)?.forEach(::removeTemp)
                val c = chats.find { it.sid == sid }
                if (c != null) {
                    c.open = false
                    c.compose.cancel(clear = false)
                    c.entries.indices.forEach { i ->
                        val old = c.entries[i]
                        if (old.active || old.status in listOf("等待接收","待确认")) {
                            c.entries[i] = old.copy(status = "中断", speed = 0, paused = false)
                        }
                    }
                }
                if (v.optBoolean("failed")) notice("会话无法建立或已中断，请检查网络、版本和设备身份")
            }
            "screen" -> chat(command("answer", "sid" to sid, "id" to v.getString("id"), "yes" to false))
            else -> {
                val c = chats.find { it.sid == sid } ?: return
                val mine = v.optBoolean("out")
                val id = v.optString("id")
                if (!mine && c != selected && t in listOf("text","file")) { c.unread++; notice("收到来自 $peer 的消息") }
                when (t) {
                    "text" -> {
                        if (mine) c.compose.resolve(v.optLong("request",-1), true)
                        c.append(Entry(v.getString("text"), mine))
                    }
                    "file" -> {
                        // Rust already owns an open file handle at this point.
                        val source = File(v.optString("source"))
                        if (mine && staged[sid]?.remove(source) == true) removeTemp(source)
                        c.append(Entry(v.getString("name"), mine, id, v.getLong("size"),
                            if (mine) "等待接收" else if (v.optBoolean("image")) "接收中" else "待确认", image = v.optBoolean("image")))
                    }
                    "started","progress","paused","done","saved","cancel" -> {
                        val i = c.entries.indexOfLast { it.id == id }
                        if (i < 0) return
                        val old = c.entries[i]
                        val path = if (v.isNull("path")) null else File(v.getString("path"))
                        val state = when (t) {
                            "started","paused" -> "传输中"
                            "progress" -> "${100 * v.optLong("bytes") / old.size.coerceAtLeast(1)}%"
                            "cancel" -> if (v.optBoolean("error")) "失败" else "已取消"
                            else -> "完成"
                        }
                        c.entries[i] = old.copy(status = state, file = path,
                            bytes = if (state == "完成") old.size else v.optLong("bytes",old.bytes),
                            speed = v.optLong("bytes_per_second"), eta = v.optLong("eta_seconds",-1),
                            paused = state !in listOf("完成","失败","已取消") && v.optBoolean("paused",old.paused))
                        if (path != null) refreshFiles()
                    }
                }
            }
        }
    }
}
