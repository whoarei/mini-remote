package org.miniremote

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.webkit.MimeTypeMap
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import java.io.File

internal const val MAX_BATCH = 16
internal data class Incoming(val files: List<Uri>, val text: String = "")

internal fun incoming(intent: Intent, ownAuthority: String): Incoming? {
    val files = when (intent.action) {
        Intent.ACTION_SEND -> listOfNotNull(IntentCompat.getParcelableExtra(intent,Intent.EXTRA_STREAM,Uri::class.java))
        Intent.ACTION_SEND_MULTIPLE -> IntentCompat.getParcelableArrayListExtra(intent,Intent.EXTRA_STREAM,Uri::class.java).orEmpty()
        else -> return null
    }
    if (files.isEmpty()) {
        val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString().orEmpty()
        require(text.isNotBlank() && text.toByteArray().size <= 8192)
        return Incoming(emptyList(),text)
    }
    require(files.size <= MAX_BATCH && files.all {
        it.scheme == "content" && !it.authority.isNullOrBlank() &&
            it.authority?.substringAfterLast('@') != ownAuthority
    })
    return Incoming(files.distinct())
}

internal fun fileIntent(context: Context, file: File, share: Boolean): Intent {
    require(file.isFile && file.canonicalFile.parentFile == File(context.filesDir,"received").canonicalFile)
    val uri = FileProvider.getUriForFile(context,context.packageName+".received",file)
    val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(file.extension.lowercase()) ?: "application/octet-stream"
    return Intent(if(share) Intent.ACTION_SEND else Intent.ACTION_VIEW).apply {
        if (share) { type=mime; putExtra(Intent.EXTRA_STREAM,uri) }
        else setDataAndType(uri,mime)
        clipData = ClipData.newRawUri("mini-remote",uri)
        addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
}

@Composable internal fun FileActions(file: File, save: (File) -> Unit) {
    val context=LocalContext.current
    var expanded by remember(file) { mutableStateOf(false) }
    fun launch(share: Boolean) {
        expanded=false
        runCatching { context.startActivity(Intent.createChooser(fileIntent(context,file,share),null)) }
            .onFailure { android.widget.Toast.makeText(context,"无法打开文件，请先另存为",android.widget.Toast.LENGTH_SHORT).show() }
    }
    Box {
        TextButton(onClick={ expanded=true }){Text("文件操作")}
        DropdownMenu(expanded=expanded,onDismissRequest={expanded=false}) {
            DropdownMenuItem(text={Text("打开")},onClick={launch(false)})
            DropdownMenuItem(text={Text("分享")},onClick={launch(true)})
            DropdownMenuItem(text={Text("另存为")},onClick={expanded=false; save(file)})
        }
    }
}

/** Aggregate, privacy-preserving progress. It never includes a path, filename or peer. */
internal class TransferProgress(private val context: Context) {
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val channel = "file-progress"
    private val id = 1631
    private var last: Pair<Int,Int>?=null
    fun clear() { manager.cancel(id); last=null }
    fun update(enabled: Boolean, chats: List<Conversation>) {
        if (!enabled || !manager.areNotificationsEnabled()) {
            if (last!=null) clear()
            return
        }
        val items = chats.flatMap { it.entries.filter(Entry::active) }
        if (items.isEmpty()) { if (last!=null) clear(); return }
        val size=items.sumOf { it.size }
        val progress=(items.sumOf { it.bytes }.toDouble()*100 / size.coerceAtLeast(1)).toInt().coerceIn(0,100)
        val current = items.size to progress
        if (current == last) return
        if (last == null) manager.createNotificationChannel(
            NotificationChannel(channel,"文件传输",NotificationManager.IMPORTANCE_LOW))
        val open = PendingIntent.getActivity(context,0,Intent(context,MainActivity::class.java)
            .setAction(context.packageName+".TRANSFERS"),PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val note = Notification.Builder(context,channel).setSmallIcon(android.R.drawable.stat_sys_upload)
            .setContentTitle("mini-remote · ${items.size} 个文件").setContentText("传输进度 $progress%")
            .setProgress(100,progress,size==0L).setOnlyAlertOnce(true).setOngoing(true)
            .setContentIntent(open).setVisibility(Notification.VISIBILITY_PRIVATE).build()
        if (Build.VERSION.SDK_INT < 33 || context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)==PackageManager.PERMISSION_GRANTED) {
            try { manager.notify(id,note); last=current } catch (_: SecurityException) { last=null }
        }
    }
}

@Composable internal fun NotificationOption(home: Home) {
    val context = LocalContext.current
    val request=rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        home.notifications(granted)
        if (!granted) home.notice("未允许通知，仍可在会话内查看进度")
    }
    PreferenceSwitch("文件传输进度通知","在通知栏显示数量与进度，不显示文件名。",home.notifyTransfers,onChange={on->
        if(on && Build.VERSION.SDK_INT>=33 &&
            context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS)!=PackageManager.PERMISSION_GRANTED)
            request.launch(Manifest.permission.POST_NOTIFICATIONS)
        else home.notifications(on)
    })
}

@Composable internal fun ShareConfirmation(home: Home) {
    val batch = home.pendingShare ?: return
    if(home.remote!=null) return
    val c=home.selected?.takeIf { it.open }
    if (c==null) {
        if (!home.pickRecipient) AlertDialog(onDismissRequest=home::discardShare,
            title={Text("选择接收电脑")},text={Text("请先打开与目标电脑的会话，确认后再发送。")},
            confirmButton={TextButton(onClick={home.pickRecipient=true; home.page=if(home.chats.any{it.open})1 else 0}){Text("选择会话")}},
            dismissButton={TextButton(onClick=home::discardShare){Text("取消")}})
        return
    }
    val files = batch.files.isNotEmpty()
    AlertDialog(onDismissRequest=home::discardShare,
        title={Text(if(files) "确认发送 ${batch.files.size} 个文件" else "将文字放入草稿？")},text={
            Column(Modifier.verticalScroll(rememberScrollState()),verticalArrangement=Arrangement.spacedBy(8.dp)) {
                Text("接收电脑 · "+c.ip)
                if (c.peer.isNotBlank()) Text(c.peer,fontSize=12.sp,color=subdued)
                if(files) home.pendingNames.forEach { Text(it,maxLines=3) }
                else Text(batch.text,maxLines=8)
                if (!files && c.draft.isNotBlank()) Text("将追加到当前草稿末尾。")
            }
        },confirmButton={ TextButton(enabled=!home.preparingFile && (!files || home.pendingNames.size==batch.files.size),
            onClick={ home.confirmShare(c,batch) }){Text(if(files)"发送文件" else "加入草稿")} },
        dismissButton={TextButton(onClick=home::discardShare){Text("取消")}})
}
