package org.miniremote

import android.os.Bundle
import android.content.Intent
import android.net.ConnectivityManager
import android.net.Network
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.focus.onFocusChanged
import kotlinx.coroutines.launch
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.automirrored.filled.List
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import java.io.File

class MainActivity : ComponentActivity() {
    internal lateinit var home: Home
        private set
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        home = Home(applicationContext)
        home.initialize()
        if (savedInstanceState == null) home.handleIntent(intent)
        setContent { MiniApp(home) }
    }
    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        home.handleIntent(intent)
    }
    private val networks by lazy { getSystemService(ConnectivityManager::class.java) }
    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            runOnUiThread { if (!isDestroyed) home.networkChanged() }
        }
        override fun onLost(network: Network) {
            runOnUiThread { if (!isDestroyed && home.remote == null) home.networkChanged() }
        }
    }
    override fun onStart() {
        super.onStart()
        home.foreground(true)
        runCatching { networks.registerDefaultNetworkCallback(networkCallback) }
    }
    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus && ::home.isInitialized) home.remote?.release()
    }
    override fun onPause() { home.remote?.release(); super.onPause() }
    override fun onStop() {
        runCatching { networks.unregisterNetworkCallback(networkCallback) }
        home.foreground(false)
        super.onStop()
    }
    override fun onDestroy() { home.destroy(); super.onDestroy() }
}

private val blue = Color(0xff155cc3)
private val ink = Color(0xff132945)
internal val subdued = Color(0xff576a80)
private val canvas = Color(0xfff0f4f9)
private val teal = Color(0xff00796a)
internal val tile = RoundedCornerShape(20.dp)
internal val row = Modifier.fillMaxWidth()

@Composable private fun MiniApp(home: Home) {
    var exportFile by remember { mutableStateOf<File?>(null) }
    val export = rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) { uri ->
        exportFile?.let { if (uri != null) home.export(it, uri) }
        exportFile = null
    }
    val save: (File) -> Unit = { exportFile = it; export.launch(it.name) }
    MaterialTheme(colorScheme = lightColorScheme(primary = blue, surface = Color.White, background = canvas,
        onSurface = ink, onBackground = ink, secondaryContainer = Color(0xffdbeaff))) {
        val remote = home.remote
        val chat = home.selected
        val archive = home.archiveFor
        when {
            remote != null -> key(remote) { Desktop(remote) }
            archive != null -> Surface(Modifier.fillMaxSize(), color = canvas) {
                Box(Modifier.safeDrawingPadding(),contentAlignment = Alignment.TopCenter) { Archive(home,archive) }
            }
            chat != null -> BoxWithConstraints(Modifier.fillMaxSize().background(canvas)) {
                val wide = maxWidth >= 820.dp
                Row {
                    if (wide) {
                        Box(Modifier.width(310.dp).safeDrawingPadding()) { Conversations(home) }
                        VerticalDivider()
                    }
                    key(chat.sid) { Messages(home, chat, save) }
                }
            }
            else -> Scaffold(topBar = {
                if(home.pickRecipient) Row(Modifier.safeDrawingPadding().fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
                    Text("打开会话以确认分享",Modifier.padding(start=16.dp).weight(1f))
                    TextButton(onClick=home::discardShare){ Text("取消分享") }
                }
            },bottomBar = {
                NavigationBar(containerColor = Color.White) {
                    val count = home.chats.sumOf { it.unread }
                    listOf("连接", if (count > 0) "会话 · $count" else "会话", "接收文件", if (home.update?.asset!=null) "设置 · 新" else "设置").forEachIndexed { i, label ->
                        NavigationBarItem(selected = home.page == i, onClick = { home.page = i },
                            icon = { Icon(listOf(Icons.Default.Home, Icons.Default.Email, Icons.AutoMirrored.Filled.List, Icons.Default.Settings)[i], null) },
                            label = { Text(label) })
                    }
                }
            }) { margins ->
                Box(Modifier.padding(margins).imePadding().fillMaxSize(), contentAlignment = Alignment.TopCenter) {
                    when (home.page) {
                        0 -> Connect(home)
                        1 -> Conversations(home)
                        2 -> Downloads(home, save)
                        else -> Preferences(home)
                    }
                }
            }
        }
        ShareConfirmation(home)
        home.editProfile?.let { EditProfile(home, it) }
        home.invitation?.let { invite ->
            fun reply(allow: Boolean) {
                home.chat(command("direct_reply", "sid" to invite.getString("sid"), "allow" to allow))
                home.invitation = null
            }
            AlertDialog(onDismissRequest = { reply(false) }, title = { Text("添加设备请求") },
                text = { Text("${invite.optString("name")}（${invite.optString("ip")}）希望互相保存地址。请与对方核对后再同意。添加设备不会授予远控权限。") },
                confirmButton = { TextButton(onClick = { reply(true) }) { Text("同意添加") } },
                dismissButton = { TextButton(onClick = { reply(false) }) { Text("拒绝") } })
        }
    }
}
internal val pageWidth = Modifier.widthIn(max = 640.dp).fillMaxSize()
internal val spacing = Arrangement.spacedBy(14.dp)
internal val padding = PaddingValues(horizontal = 18.dp, vertical = 16.dp)

@Composable internal fun Title(name: String, subtitle: String) {
    Text(name, color = ink, fontWeight = FontWeight.Bold, fontSize = 25.sp)
    Spacer(Modifier.height(4.dp))
    Text(subtitle, color = subdued, fontSize = 13.sp)
}

@Composable private fun Connect(home: Home) {
    val device = home.current
    val ipError = home.invalidAddress
    val valid = home.ready && ipError == null && !home.checkingAddress
    val needsPassword = home.mode in listOf("password","enroll")
    val passwordOk = passwordValid(home.password)
    val list = rememberLazyListState()
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    val focus = LocalFocusManager.current
    var manual by remember { mutableStateOf(false) }
    fun showForm() {
        manual = true
        focus.clearFocus()
        scope.launch {
            if (list.layoutInfo.totalItemsCount > 0) list.scrollToItem(0)
            else scroll.scrollTo(0)
        }
    }
    fun select(c: Computer) { home.pick(c); showForm() }
    var relayCode by remember { mutableStateOf<String?>(null) }
    relayCode?.let { code ->
        RelayDialog(home, code) { relayCode = null }
    }
    var clearRecent by remember { mutableStateOf(false) }
    if (clearRecent) AlertDialog(onDismissRequest = { clearRecent = false },title = { Text("清除最近连接？") },
        text = { Text("将移除本机的地址记录，保留设备授权和已保存的偏好。") },
        confirmButton = { TextButton(onClick={ home.clearRecents(); clearRecent=false }){ Text("清除") } },
        dismissButton = { TextButton(onClick={ clearRecent=false }){ Text("取消") } })
    var showQuality by remember { mutableStateOf(false) }
    var forget by remember { mutableStateOf<Computer?>(null) }
    val header: @Composable () -> Unit = {
            Row(row, verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_remote), null, Modifier.size(42.dp), tint = Color.Unspecified)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Title("mini-remote", if (home.address.isBlank()) "Android · IPv4 直连" else "本机 · ${home.address}")
                }
                ScanTarget(home) { code ->
                    if (code.relay != null) relayCode = code.relay
                    else { home.chooseTarget(code); showForm() }
                }
                IconButton(onClick = { home.refresh(manual = true) }, enabled = home.ready && !home.searching) {
                    if (home.searching) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                    else Icon(Icons.Default.Refresh,"刷新设备",tint = blue)
                }
            }
            if (home.recents.isNotEmpty()) {
                Row(row,verticalAlignment = Alignment.CenterVertically) {
                    Text("最近连接",Modifier.weight(1f),fontWeight=FontWeight.SemiBold)
                    TextButton(onClick={clearRecent=true}) { Text("清除记录") }
                }
                Row(row.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(10.dp)) {
                    home.recents.forEach { entry ->
                        val available = home.computers.find { it.ip == entry.ip }
                        val profile = home.profiles[entry.peer]
                        Surface(onClick={
                            home.chooseTarget(TargetCode(entry.ip,entry.peer))
                            showForm()
                        },shape=RoundedCornerShape(16.dp),color=if (entry.ip==home.ip) Color(0xffdfedff) else Color.White) {
                            Column(Modifier.widthIn(min=150.dp,max=204.dp).padding(horizontal=14.dp,vertical=9.dp)) {
                                val label=profile?.alias.orEmpty().ifBlank { entry.name.ifBlank { "上次连接" } }
                                Text((if (profile?.favorite==true) "★ " else "")+label,color=ink,maxLines=1,overflow=TextOverflow.Ellipsis)
                                Text(entry.ip+" · "+(available?.availability ?: if (home.searching) "查找中" else "未发现"),
                                    color=if (available?.availability=="在线") teal else subdued,fontSize=12.sp)
                            }
                        }
                    }
                }
            }
    }
    val form: @Composable () -> Unit = {
            Surface(shape = tile, color = Color.White) {
                Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(row, verticalAlignment = Alignment.CenterVertically) {
                        Text("远程桌面", fontWeight = FontWeight.Bold, fontSize = 19.sp, modifier = Modifier.weight(1f))
                        Box {
                            TextButton(onClick = { showQuality = true }) {
                                Text("画质 · " + qualities.getValue(home.quality))
                                Icon(Icons.Default.ArrowDropDown, null)
                            }
                            DropdownMenu(expanded = showQuality, onDismissRequest = { showQuality = false }) {
                                qualities.forEach { (k, v) ->
                                    DropdownMenuItem(text = { Text(v) }, onClick = { home.chooseQuality(k); showQuality = false })
                                }
                            }
                        }
                    }
                    OutlinedTextField(home.ip, {
                        home.changeAddress(it)
                    }, row.onFocusChanged { if (it.isFocused) manual = true }, singleLine = true, shape = RoundedCornerShape(12.dp),
                        isError = home.ip.isNotBlank() && ipError != null,
                        label = { Text(device?.name ?: "电脑 IPv4 地址", maxLines = 1, overflow = TextOverflow.Ellipsis) },
                        placeholder = { Text("192.168.1.100") },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal))
                    if (home.selectedPeer.isNotBlank()) Text("连接时将核对 ${home.selectedPeer.take(16)}…",color=teal,fontSize=13.sp)
                    if (home.ip.isNotBlank() && ipError != null) Text(ipError, color = MaterialTheme.colorScheme.error, fontSize = 13.sp)
                    Row(row.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        val options = mutableListOf("request" to "本次控制", "password" to "长期密码")
                        if (device?.bound == true) options.add("trusted" to if (device.paused) "信任已暂停" else "免码连接")
                        options.forEach { (mode, label) ->
                            FilterChip(selected = home.mode == mode || (mode == "password" && home.mode == "enroll"),
                                onClick = {
                                    if (home.mode != mode && !(home.mode == "enroll" && mode == "password")) {
                                        home.mode = mode; home.password = ""; home.problem = ""; home.needsAdd = false
                                    }
                                }, label = { Text(label) },
                                enabled = mode != "trusted" || device?.paused != true)
                        }
                    }
                    if (needsPassword) {
                        OutlinedTextField(home.password, { home.password = it; home.problem = "" }, row, isError = home.password.isNotEmpty() && !passwordOk, label = { Text("电脑端长期密码") },
                            singleLine = true, visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                        if (!passwordOk) Text("请输入电脑端的长期密码，长度 6 至 128 个字符。", color = subdued, fontSize = 13.sp)
                        Row(Modifier.fillMaxWidth().heightIn(min=48.dp).toggleable(home.mode == "enroll",
                            role = Role.Checkbox, onValueChange = { home.mode = if (it) "enroll" else "password" }),
                            verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(home.mode == "enroll", null, Modifier.padding(end=12.dp))
                            Text("申请成为可信设备", fontSize = 14.sp)
                        }
                    } else Text(if (home.mode == "request") "请对方在电脑上允许本次控制，等待上限 45 秒。" else "使用此手机保存的设备授权连接。",
                        color = subdued, fontSize = 13.sp, lineHeight = 20.sp)
                    if (home.problem.isNotBlank()) {
                        Text(home.problem, color = MaterialTheme.colorScheme.error, fontSize = 14.sp)
                        guidance(home.problem).takeIf { it.isNotEmpty() }?.let { Text(it,color=subdued,fontSize=13.sp) }
                    }
                    Button(onClick = { focus.clearFocus(); if (home.needsAdd) home.add() else home.connect() },
                        modifier = row.height(50.dp), enabled = valid && !home.adding && (home.needsAdd || !needsPassword || passwordOk),
                        shape = RoundedCornerShape(13.dp)) {
                        Text(when { home.adding -> "正在等待添加确认"; home.needsAdd -> "发送添加请求"; home.mode == "request" -> "请求控制"; else -> "连接电脑" }, fontWeight = FontWeight.Bold, fontSize = 16.sp)
                    }
                    Row(row.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.SpaceEvenly) {
                        TextButton(onClick = { relayCode = "" }, enabled = home.ready && !home.checkingAddress) { Text("中继连接") }
                        TextButton(onClick = home::talk, enabled = valid) { Text("聊天与传文件") }
                        if (!home.needsAdd) TextButton(onClick = home::add, enabled = valid && !home.adding) {
                            Text(if (home.adding) "等待添加…" else "跨网段添加")
                        }
                    }
                }
            }
    }
    val devices: LazyListScope.() -> Unit = {
        item {
            Text("附近与已添加设备", fontWeight = FontWeight.Bold, fontSize = 17.sp)
            Spacer(Modifier.height(4.dp))
            Text(if (home.searching) "正在查找局域网设备…" else home.hint, color = subdued, fontSize = 13.sp)
        }
        items(home.computers.sortedByDescending { home.profiles[it.profileId]?.favorite == true }) { c ->
            val profile = home.profiles[c.profileId]
            Surface(shape = tile, color = if (home.ip == c.ip) Color(0xffe2efff) else Color.White,
                modifier = row.clickable(onClickLabel = "选择远控目标") { select(c) }) {
                Column(Modifier.padding(horizontal = 16.dp, vertical = 10.dp)) {
                    Row(row, verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            Text(profile?.alias.orEmpty().ifBlank { c.name }, fontWeight = FontWeight.SemiBold, maxLines = 2,
                                overflow = TextOverflow.Ellipsis)
                            Text("${c.os}  ·  ${c.ip}  ·  ${c.availability}", color = subdued, fontSize = 13.sp)
                        }
                        if (c.profileId.isNotEmpty()) IconButton(onClick = { home.editProfile = c.profileId }) {
                            if (profile?.favorite == true) Icon(Icons.Default.Star, "收藏与备注", tint = Color(0xffcb8416))
                            else Icon(Icons.Default.Edit, "收藏与备注", tint = subdued)
                        }
                    }
                    Row(row, verticalAlignment = Alignment.CenterVertically) {
                        if (c.bound) TextButton(onClick = { forget = c }) { Text(if (c.paused) "已暂停" else "已绑定") }
                        Spacer(Modifier.weight(1f))
                        TextButton(onClick = { select(c); home.talk() }) { Text("会话") }
                        FilledTonalButton(onClick = { select(c) }) { Text("远控") }
                    }
                }
            }
        }
        if (home.computers.isEmpty()) item {
            Surface(shape = tile, color = Color(0xffe4edfb), modifier = row) {
                Column(Modifier.padding(18.dp)) {
                    Text("连接前检查", color = blue, fontWeight = FontWeight.SemiBold)
                    Spacer(Modifier.height(6.dp))
                    Text("从电脑端「本机」查看 IPv4 地址。输入同网段地址后点右上角刷新，可单独查找这台电脑。跨网段使用本次控制或会话前，请先添加设备。", color = ink, fontSize = 14.sp, lineHeight = 22.sp)
                }
            }
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize(),contentAlignment = Alignment.TopCenter) {
        if (maxWidth >= 720.dp) {
            Row(Modifier.widthIn(max = 1180.dp).fillMaxSize()) {
                Column(Modifier.weight(1f).verticalScroll(scroll).padding(padding), verticalArrangement = spacing) { header(); form() }
                LazyColumn(Modifier.weight(1f), contentPadding = padding, verticalArrangement = spacing, content = devices)
            }
        } else {
            LazyColumn(pageWidth, state = list, contentPadding = padding, verticalArrangement = spacing) {
                item { header() }
                item {
                    if (manual || home.computers.isEmpty() || home.ip.isNotEmpty() || home.problem.isNotBlank()) form()
                    else Row(row, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton(onClick = { manual = true }, modifier = Modifier.weight(1f)) { Text("手动输入电脑地址") }
                        OutlinedButton(onClick = { relayCode = "" }, enabled = home.ready) { Text("中继连接") }
                    }
                }
                devices()
            }
        }
    }
    forget?.let { c ->
        AlertDialog(onDismissRequest = { forget = null }, title = { Text("本机已保存授权") },
            text = { Text("忘记 ${c.name} 后，需重新申请信任才能免码连接。电脑上的访问许可需在电脑端单独移除。") },
            confirmButton = { TextButton(onClick = { home.forget(c); forget = null }) { Text("忘记绑定") } },
            dismissButton = { TextButton(onClick = { forget = null }) { Text("保留") } })
    }
}

@Composable private fun Conversations(home: Home) {
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item {
            Title("设备会话", if (home.keepHistory) "已开启 30 天加密记录" else "未开启聊天记录，可在设置中更改。")
            TextButton(onClick = { home.archiveFor = "" }) { Text("查看聊天记录") }
        }
        if (home.chats.isEmpty()) item {
            Text("在连接页选择设备或填写地址，然后点「聊天与传文件」。", color = subdued)
            Button(onClick = { home.page = 0 }) { Text("选择设备") }
        }
        items(home.chats.sortedByDescending { home.profiles[it.peer]?.favorite == true }, key = { it.sid }) { c ->
            Surface(onClick = { home.openChat(c) }, color = Color.White, shape = tile, modifier = row) {
                Row(Modifier.padding(18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        val p = home.profiles[c.peer]
                        Text((if (p?.favorite == true) "★  " else "") + p?.alias.orEmpty().ifBlank { c.ip }, fontWeight = FontWeight.SemiBold)
                        Text(c.entries.lastOrNull()?.text ?: "会话已建立", maxLines = 1, overflow = TextOverflow.Ellipsis, color = subdued)
                    }
                    Text(if (!c.open) "已结束" else if (c.unread > 0) "${c.unread} 条未读" else "在线", color = if(c.open) teal else subdued)
                }
            }
        }
    }
}

internal fun fileSize(bytes: Long): String = when {
    bytes >= 1_073_741_824 -> "%.2f GiB".format(bytes / 1073741824.0)
    bytes >= 1_048_576 -> "%.1f MiB".format(bytes / 1048576.0)
    bytes >= 1024 -> "%.1f KiB".format(bytes / 1024.0)
    else -> "$bytes B"
}

@Composable private fun Downloads(home: Home, save: (File) -> Unit) {
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item { Title("接收文件", "文件保存在应用内。卸载前请将需要的文件另存到手机。") }
        if (home.downloads.isEmpty()) item { Text("还没有接收的文件", color = subdued) }
        items(home.downloads) { file ->
            Surface(color = Color.White, shape = tile) {
                Row(row.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(file.name, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                    FileActions(file,save)
                }
            }
        }
    }
}

@Composable private fun Messages(home: Home, c: Conversation, save: (File) -> Unit) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { files ->
        if(files.isNotEmpty() && c.open && home.selected === c) home.preview(Incoming(files.distinct()))
    }
    val list = rememberLazyListState()
    var confirmEnd by remember(c.sid) { mutableStateOf(false) }
    fun close() { home.chat(command("close", "sid" to c.sid)) }
    BackHandler { home.selected = null }
    if (confirmEnd && c.open) AlertDialog(onDismissRequest = { confirmEnd = false },
        title = { Text("结束会话会中断文件传输") },
        text = { Text("文件尚未传完。结束后需要重新发送。返回列表可以让传输继续。") },
        confirmButton = { TextButton(onClick = { confirmEnd = false; close() }) { Text("中断并结束") } },
        dismissButton = { TextButton(onClick = { confirmEnd = false; home.selected = null }) { Text("返回列表，继续传输") } })
    Column(Modifier.background(canvas).fillMaxSize().safeDrawingPadding().imePadding()) {
        Surface(color = Color.White) {
            Row(row.padding(6.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = { home.selected = null }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "返回") }
                Column(Modifier.weight(1f)) {
                    Text(home.profiles[c.peer]?.alias.orEmpty().ifBlank { c.ip }, fontWeight = FontWeight.Bold, color = ink, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(if (!c.open) "会话已结束" else if (c.verified) "已核验设备" else "已加密 · 身份未人工核验", color = subdued, fontSize = 12.sp)
                }
                if (c.peer.isNotEmpty()) {
                    IconButton(onClick = { home.editProfile = c.peer }) { Icon(Icons.Default.Edit,"设备备注与收藏") }
                    IconButton(onClick = { home.archiveFor = c.peer }) { Icon(Icons.AutoMirrored.Filled.List,"这台设备的历史") }
                }
                if (c.open) TextButton(onClick = { if (c.transferring) confirmEnd = true else close() }) { Text("结束") }
            }
        }
        LaunchedEffect(c.entries.size) { if (c.entries.isNotEmpty()) list.scrollToItem(c.entries.lastIndex) }
        LazyColumn(Modifier.weight(1f).fillMaxWidth(), list, contentPadding = padding, verticalArrangement = spacing) {
            items(c.entries) { item ->
                Box(row, contentAlignment = if (item.mine) Alignment.TopEnd else Alignment.TopStart) {
                    Surface(shape = RoundedCornerShape(16.dp), color = if (item.mine) Color(0xffdbeaff) else Color.White,
                        modifier = Modifier.widthIn(max = 295.dp)) {
                        Column(Modifier.padding(14.dp)) {
                            Text(item.text, color = ink)
                            if (item.id.isNotEmpty()) {
                                val status = if (item.paused) "已暂停" else item.status
                                Text("${fileSize(item.size)} · $status", color = subdued, fontSize = 12.sp)
                                if (item.active) {
                                    LinearProgressIndicator(
                                        progress = { (item.bytes.toFloat() / item.size.coerceAtLeast(1)).coerceIn(0f,1f) },
                                        modifier = Modifier.fillMaxWidth().padding(vertical = 8.dp))
                                    val speed = if (item.speed > 0) " · ${fileSize(item.speed)}/s" else ""
                                    val eta = if (item.eta >= 0) " · 剩余 ${item.eta} 秒" else ""
                                    Text(fileSize(item.bytes) + speed + eta, color = subdued, fontSize = 12.sp)
                                }
                                Row {
                                    when {
                                        item.file != null -> FileActions(item.file,save)
                                        !c.open -> Unit
                                        item.status == "待确认" -> {
                                            TextButton(onClick = { home.action(c,item,"accept") }) { Text("接收") }
                                            TextButton(onClick = { home.action(c,item,"cancel") }) { Text("拒绝") }
                                        }
                                        item.status == "完成" && item.image && !item.mine ->
                                            TextButton(onClick = { home.action(c,item,"save_image") }) { Text("保存原图") }
                                        item.active || item.status == "等待接收" -> {
                                            if (item.active) TextButton(onClick = {
                                                home.action(c,item,if (item.paused) "resume" else "pause")
                                            }) { Text(if (item.paused) "继续" else "暂停") }
                                            TextButton(onClick = { home.action(c,item,"cancel") }) { Text("取消") }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if (!c.open && c.draft.isNotEmpty()) Column(row.background(Color.White).padding(16.dp)) {
            Text("未发送的草稿 · 长按复制",color = subdued, fontSize = 12.sp)
            SelectionContainer { Text(c.draft, modifier = Modifier.heightIn(max = 112.dp).verticalScroll(rememberScrollState())) }
        }
        if (c.open) Row(row.background(Color.White).padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
            if (home.preparingFile) CircularProgressIndicator(Modifier.padding(10.dp).size(24.dp))
            else IconButton(onClick = { picker.launch(arrayOf("*/*")) }) { Icon(Icons.Default.Add, "选择文件", tint = blue) }
            OutlinedTextField(c.draft, { c.draft = it }, Modifier.weight(1f), maxLines = 4, placeholder = { Text("输入消息") })
            IconButton(onClick = { home.sendDraft(c) }, enabled = !c.compose.sending && c.draft.isNotBlank()) { Icon(Icons.AutoMirrored.Filled.Send, "发送", tint = blue) }
        }
    }
}
