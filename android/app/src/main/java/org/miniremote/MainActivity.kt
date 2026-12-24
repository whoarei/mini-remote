package org.miniremote

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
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
    private lateinit var home: Home
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        home = Home(applicationContext)
        home.initialize()
        setContent { MiniApp(home) }
    }
    override fun onStart() { super.onStart(); home.foreground(true) }
    override fun onPause() { home.remote?.release(); super.onPause() }
    override fun onStop() { home.foreground(false); super.onStop() }
    override fun onDestroy() { home.destroy(); super.onDestroy() }
}

private val blue = Color(0xff155cc3)
private val ink = Color(0xff132945)
private val subdued = Color(0xff576a80)
private val canvas = Color(0xfff0f4f9)
private val teal = Color(0xff00796a)
private val tile = RoundedCornerShape(20.dp)
private val addressPattern = Regex("""(?:[0-9]{1,3}\.){3}[0-9]{1,3}""")
private val row = Modifier.fillMaxWidth()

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
        when {
            remote != null -> key(remote) { Desktop(remote) }
            chat != null -> key(chat.sid) { Messages(home, chat, save) }
            else -> Scaffold(bottomBar = {
                NavigationBar(containerColor = Color.White) {
                    val count = home.chats.sumOf { it.unread }
                    listOf("连接", if (count > 0) "会话 · $count" else "会话", "接收文件").forEachIndexed { i, label ->
                        NavigationBarItem(selected = home.page == i, onClick = { home.page = i },
                            icon = { Icon(listOf(Icons.Default.Home, Icons.Default.Email, Icons.Default.List)[i], null) },
                            label = { Text(label) })
                    }
                }
            }) { margins ->
                Box(Modifier.padding(margins).imePadding().fillMaxSize(), contentAlignment = Alignment.TopCenter) {
                    when (home.page) {
                        0 -> Connect(home)
                        1 -> Conversations(home)
                        else -> Downloads(home, save)
                    }
                }
            }
        }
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
private val pageWidth = Modifier.widthIn(max = 640.dp).fillMaxSize()
private val spacing = Arrangement.spacedBy(14.dp)
private val padding = PaddingValues(horizontal = 18.dp, vertical = 16.dp)

@Composable private fun Title(name: String, subtitle: String) {
    Text(name, color = ink, fontWeight = FontWeight.Bold, fontSize = 25.sp)
    Spacer(Modifier.height(4.dp))
    Text(subtitle, color = subdued, fontSize = 13.sp)
}

@Composable private fun Connect(home: Home) {
    val device = home.current
    val valid = home.ready && addressPattern.matches(home.ip) &&
        home.ip.split(".").all { it.toInt() in 0..255 }
    var showQuality by remember { mutableStateOf(false) }
    var forget by remember { mutableStateOf<Computer?>(null) }
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item {
            Row(row, verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_remote), null, Modifier.size(42.dp), tint = Color.Unspecified)
                Spacer(Modifier.width(12.dp))
                Column(Modifier.weight(1f)) {
                    Title("mini-remote", if (home.address.isBlank()) "Android · IPv4 直连" else home.address)
                }
                IconButton(onClick = home::refresh, enabled = home.ready && !home.searching) {
                    if (home.searching) CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp)
                    else Icon(Icons.Default.Refresh,"刷新设备",tint = blue)
                }
            }
        }
        item {
            Surface(shape = tile, color = Color.White) {
                Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(row, verticalAlignment = Alignment.CenterVertically) {
                        Text("远程桌面", fontWeight = FontWeight.Bold, fontSize = 19.sp, modifier = Modifier.weight(1f))
                        Box {
                            TextButton(onClick = { showQuality = true }) {
                                Text(qualities.getValue(home.quality))
                                Icon(Icons.Default.ArrowDropDown, null)
                            }
                            DropdownMenu(expanded = showQuality, onDismissRequest = { showQuality = false }) {
                                qualities.forEach { (k, v) ->
                                    DropdownMenuItem(text = { Text(v) }, onClick = { home.quality = k; showQuality = false })
                                }
                            }
                        }
                    }
                    OutlinedTextField(home.ip, {
                        home.ip = it.trim().take(15)
                        home.password = ""
                        home.mode = "request"
                    }, row, singleLine = true, shape = RoundedCornerShape(12.dp),
                        label = { Text(device?.name ?: "电脑 IPv4 地址") },
                        placeholder = { Text("192.168.1.100") },
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Decimal))
                    Row(row.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        val options = mutableListOf("request" to "本次控制", "password" to "长期密码")
                        if (device?.bound == true) options.add("trusted" to if (device.paused) "信任已暂停" else "免码连接")
                        options.forEach { (mode, label) ->
                            FilterChip(selected = home.mode == mode || (mode == "password" && home.mode == "enroll"),
                                onClick = { home.mode = mode; home.password = "" }, label = { Text(label) },
                                enabled = mode != "trusted" || device?.paused != true)
                        }
                    }
                    if (home.mode in listOf("password","enroll")) {
                        OutlinedTextField(home.password, { home.password = it }, row, label = { Text("电脑端长期密码") },
                            singleLine = true, visualTransformation = PasswordVisualTransformation(),
                            keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(home.mode == "enroll", { home.mode = if (it) "enroll" else "password" })
                            Text("申请成为可信设备", fontSize = 14.sp)
                        }
                    } else Text(if (home.mode == "request") "请对方在电脑上允许本次控制，等待上限 45 秒。" else "使用此手机保存的设备授权连接。",
                        color = subdued, fontSize = 13.sp, lineHeight = 20.sp)
                    Button(onClick = home::connect, modifier = row.height(50.dp), enabled = valid,
                        shape = RoundedCornerShape(13.dp)) {
                        Text(if (home.mode == "request") "请求控制" else "连接电脑", fontWeight = FontWeight.Bold, fontSize = 16.sp)
                    }
                    Row(row, horizontalArrangement = Arrangement.SpaceEvenly) {
                        TextButton(onClick = home::talk, enabled = valid) { Text("聊天与传文件") }
                        TextButton(onClick = home::add, enabled = valid && !home.adding) {
                            Text(if (home.adding) "等待添加…" else "跨网段添加")
                        }
                    }
                }
            }
        }
        item {
            Text("附近与已添加设备", fontWeight = FontWeight.Bold, fontSize = 17.sp)
            Spacer(Modifier.height(4.dp))
            Text(if (home.searching) "正在查找局域网设备…" else home.hint, color = subdued, fontSize = 13.sp)
        }
        items(home.computers) { c ->
            Surface(shape = tile, color = Color.White, modifier = row.clickable { home.pick(c) }) {
                Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(c.name, fontWeight = FontWeight.SemiBold)
                        Text("${c.os}  ·  ${c.ip}", color = subdued, fontSize = 13.sp)
                    }
                    if (c.bound) TextButton(onClick = { forget = c }) { Text(if (c.paused) "已暂停" else "已绑定") }
                    TextButton(onClick = { home.pick(c); home.talk() }) { Text("会话") }
                }
            }
        }
        if (home.computers.isEmpty()) item {
            Surface(shape = tile, color = Color(0xffe4edfb), modifier = row) {
                Column(Modifier.padding(18.dp)) {
                    Text("连接前检查", color = blue, fontWeight = FontWeight.SemiBold)
                    Spacer(Modifier.height(6.dp))
                    Text("在电脑上打开 mini-remote，从「本机」查看地址。跨网段使用本次控制或会话前，请先添加设备。", color = ink, fontSize = 14.sp, lineHeight = 22.sp)
                }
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
        item { Title("设备会话", "文字仅在本次运行中显示，普通文件需要确认接收。") }
        if (home.chats.isEmpty()) item {
            Text("在连接页选择设备或填写地址，然后点「聊天与传文件」。", color = subdued)
            Button(onClick = { home.page = 0 }) { Text("选择设备") }
        }
        items(home.chats, key = { it.sid }) { c ->
            Surface(onClick = { home.openChat(c) }, color = Color.White, shape = tile, modifier = row) {
                Row(Modifier.padding(18.dp), verticalAlignment = Alignment.CenterVertically) {
                    Column(Modifier.weight(1f)) {
                        Text(c.ip, fontWeight = FontWeight.SemiBold)
                        Text(c.entries.lastOrNull()?.text ?: "会话已建立", maxLines = 1, overflow = TextOverflow.Ellipsis, color = subdued)
                    }
                    Text(if (!c.open) "已结束" else if (c.unread > 0) "${c.unread} 条未读" else "在线", color = if(c.open) teal else subdued)
                }
            }
        }
    }
}

@Composable private fun Downloads(home: Home, save: (File) -> Unit) {
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item { Title("接收文件", "文件保存在应用内。卸载前请将需要的文件另存到手机。") }
        if (home.downloads.isEmpty()) item { Text("还没有接收的文件", color = subdued) }
        items(home.downloads) { file ->
            Surface(color = Color.White, shape = tile) {
                Row(row.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                    Text(file.name, Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis)
                    TextButton(onClick = { save(file) }) { Text("另存为") }
                }
            }
        }
    }
}

@Composable private fun Messages(home: Home, c: Conversation, save: (File) -> Unit) {
    val picker = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { if (it != null) home.sendFile(c, it) }
    val list = rememberLazyListState()
    BackHandler { home.selected = null }
    Column(Modifier.background(canvas).fillMaxSize().safeDrawingPadding().imePadding()) {
        Surface(color = Color.White) {
            Row(row.padding(6.dp), verticalAlignment = Alignment.CenterVertically) {
                IconButton(onClick = { home.selected = null }) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "返回") }
                Column(Modifier.weight(1f)) {
                    Text(c.ip, fontWeight = FontWeight.Bold, color = ink)
                    Text(if (!c.open) "会话已结束" else if (c.verified) "已核验设备" else "已加密 · 身份未人工核验", color = subdued, fontSize = 12.sp)
                }
                if (c.open) TextButton(onClick = { home.chat(command("close", "sid" to c.sid)) }) { Text("结束") }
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
                                Text("${item.size} 字节 · ${item.status}", color = subdued, fontSize = 12.sp)
                                Row {
                                    when {
                                        item.file != null -> TextButton(onClick = { save(item.file) }) { Text("另存为") }
                                        !c.open -> Unit
                                        item.status == "待确认" -> {
                                            TextButton(onClick = { home.action(c,item,"accept") }) { Text("接收") }
                                            TextButton(onClick = { home.action(c,item,"cancel") }) { Text("拒绝") }
                                        }
                                        item.status == "完成" && item.image && !item.mine ->
                                            TextButton(onClick = { home.action(c,item,"save_image") }) { Text("保存原图") }
                                        item.status !in listOf("已取消","失败","完成") ->
                                            TextButton(onClick = { home.action(c,item,"cancel") }) { Text("取消") }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if (c.open) Row(row.background(Color.White).padding(8.dp), verticalAlignment = Alignment.CenterVertically) {
            IconButton(onClick = { picker.launch(arrayOf("*/*")) }) { Icon(Icons.Default.Add, "选择文件", tint = blue) }
            OutlinedTextField(c.draft, { c.draft = it }, Modifier.weight(1f), maxLines = 4, placeholder = { Text("输入消息") })
            IconButton(onClick = {
                home.chat(command("text", "sid" to c.sid, "text" to c.draft)); c.draft = ""
            }, enabled = c.draft.isNotBlank()) { Icon(Icons.AutoMirrored.Filled.Send, "发送", tint = blue) }
        }
    }
}
