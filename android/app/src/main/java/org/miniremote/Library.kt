package org.miniremote

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject
import java.text.DateFormat
import java.util.Date

internal fun JSONArray.rows() = (0 until length()).map { getJSONObject(it) }

internal data class Profile(val alias: String = "", val favorite: Boolean = false, val group: String = "")
internal data class ArchiveRow(val stamp: Long, val sender: String, val peer: String, val message: String) {
    companion object {
        fun parse(row: JSONObject): ArchiveRow {
            val data = row.getJSONObject("data")
            val who = if (data.optBoolean("out")) "我" else data.optString("ip")
            val body = if (row.optBoolean("media")) "图片 · " + data.optString("name") else data.optString("text")
            return ArchiveRow(row.getLong("stamp"), who, data.optString("peer"), body)
        }
    }
}
@Composable internal fun Preferences(home: Home) {
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item { Title("设置", "mini-remote  ·  Android ${BuildConfig.VERSION_NAME}") }
        item {
            Surface(color = androidx.compose.ui.graphics.Color.White, shape = tile) {
                Column(Modifier.padding(18.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                    PreferenceSwitch("优先使用 H.265", "有硬件解码器且电脑支持时启用，失败自动回退到 H.264。下次连接生效。",
                        home.allowHevc, onChange = home::preferHevc)
                    HorizontalDivider()
                    NotificationOption(home)
                    HorizontalDivider()
                    PreferenceSwitch("保留聊天记录", "在此设备加密保存最近 30 天的文字和图片。关闭后不再新增，清除已有记录需单独确认。",
                        home.keepHistory, home.ready && !home.savingPolicy, home::storeChats)
                    TextButton(onClick = { home.archiveFor = "" }, enabled = home.ready) { Text("查看与清除聊天记录") }
                }
            }
        }
        item { UpdatePanel(home) }
        item { BackupPanel(home) }
        item {
            Text("设备备注与收藏", fontWeight = FontWeight.Bold, fontSize = 17.sp)
            Text("在已建立的会话或已绑定电脑上设置。备注跟随设备身份，不能授予控制权限。", color = subdued,fontSize = 13.sp)
        }
        val profiles = home.profiles.entries.filter { it.value.alias.isNotBlank() || it.value.favorite }.sortedByDescending { it.value.favorite }
        items(profiles, key = { it.key }) { (id, p) ->
            Surface(onClick = { home.editProfile = id }, shape = tile, modifier = row) {
                Column(Modifier.padding(16.dp)) {
                    Text((if (p.favorite) "★  " else "") + p.alias.ifBlank { "未设置备注" }, fontWeight = FontWeight.SemiBold)
                    Text(id.take(15) + "…", color = subdued, fontSize = 13.sp)
                }
            }
        }
    }
}

@Composable internal fun PreferenceSwitch(title: String, help: String, value: Boolean, enabled: Boolean = true,
                                         onChange: (Boolean) -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(end=12.dp)) {
            Text(title, fontWeight = FontWeight.SemiBold)
            Text(help, color = subdued, fontSize = 13.sp, lineHeight = 20.sp)
        }
        Switch(checked = value, onCheckedChange = onChange, enabled = enabled)
    }
}

@Composable internal fun EditProfile(home: Home, id: String) {
    val original = home.profiles[id] ?: Profile()
    var name by remember(id) { mutableStateOf(original.alias) }
    var favorite by remember(id) { mutableStateOf(original.favorite) }
    AlertDialog(onDismissRequest = { home.editProfile = null }, title = { Text("设备备注") },
        text = {
            Column {
                Text("设备标识  " + id.take(15) + "…", color = subdued, fontSize = 13.sp)
                OutlinedTextField(name,{ if (it.length <= 64) name = it }, label = { Text("仅自己可见") },singleLine = true)
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(favorite,{ favorite = it })
                    Text("收藏并优先显示")
                }
            }
        },
        confirmButton = { TextButton(onClick = { home.saveProfile(id, original.copy(alias=name,favorite=favorite)) }) { Text("保存") } },
        dismissButton = { TextButton(onClick = { home.editProfile = null }) { Text("取消") } })
}

@Composable internal fun Archive(home: Home, peer: String) {
    val scope = rememberCoroutineScope()
    var offset by remember(peer) { mutableIntStateOf(0) }
    var history by remember(peer) { mutableStateOf(emptyList<ArchiveRow>()) }
    var busy by remember { mutableStateOf(true) }
    var confirm by remember { mutableStateOf(false) }
    fun exit() { home.archiveFor = null }
    BackHandler { exit() }
    LaunchedEffect(peer,offset) {
        busy = true
        try { history = home.archive(peer,offset) }
        catch (e: Exception) { home.notice("无法读取历史记录") }
        finally { busy = false }
    }
    LazyColumn(pageWidth, contentPadding = padding, verticalArrangement = spacing) {
        item {
            Row(row, verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = { exit() }) { Text("返回") }
                Text("聊天记录", Modifier.weight(1f), fontSize = 20.sp, fontWeight = FontWeight.Bold)
                if (peer.isEmpty()) TextButton(onClick = { confirm = true }, enabled = !busy && history.isNotEmpty()) { Text("清除全部") }
            }
            if (peer.isNotEmpty()) Text(home.profiles[peer]?.alias.orEmpty().ifEmpty { peer.take(16) + "…" }, color = subdued)
            if (busy) LinearProgressIndicator(row)
            else if (history.isEmpty()) Text("没有保存的聊天记录", color = subdued)
        }
        items(history) { e ->
            val sender = if (e.sender == "我") "我" else home.profiles[e.peer]?.alias.orEmpty().ifEmpty { e.sender }
            Surface(shape = tile, modifier = row) {
                Column(Modifier.padding(16.dp)) {
                    Text(sender + " · " + DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT).format(Date(e.stamp)), fontSize = 12.sp, color = subdued)
                    SelectionContainer { Text(e.message) }
                }
            }
        }
        item {
            Row {
                if (offset > 0) TextButton(onClick = { offset -= 50 }, enabled = !busy) { Text("上一页") }
                if (history.size == 50) TextButton(onClick = { offset += 50 }, enabled = !busy) { Text("更早记录") }
            }
        }
    }
    if (confirm) AlertDialog(onDismissRequest = { confirm = false }, title = { Text("清除本机聊天记录？") },
        text = { Text("将删除本机已保存的全部历史文字和图片。当前会话和已接收文件会保留。") },
        confirmButton = { TextButton(onClick = {
            confirm = false
            scope.launch {
                runCatching { home.eraseArchive() }.onSuccess { history = emptyList(); offset = 0 }
                    .onFailure { home.notice("清除失败") }
            }
        }) { Text("确认清除") } },
        dismissButton = { TextButton(onClick = { confirm = false }) { Text("取消") } })
}
