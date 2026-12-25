package org.miniremote

import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.net.toUri
import java.io.File
import java.util.UUID

@Composable internal fun UpdatePanel(home: Home) {
    val context=LocalContext.current
    val official=BuildConfig.BUILD_TYPE=="release"
    val busy=home.downloadProgress>=0
    Surface(color=Color.White,shape=tile) {
        Column(Modifier.fillMaxWidth().padding(18.dp),verticalArrangement=Arrangement.spacedBy(8.dp)) {
            Text("软件更新",fontWeight=FontWeight.SemiBold)
            if (official) {
                Text("在应用前台自动检查 GitHub 正式版。点下载后校验安装包，由系统确认安装。",fontSize=13.sp,color=subdued)
                Row(Modifier.horizontalScroll(rememberScrollState()),horizontalArrangement=Arrangement.spacedBy(6.dp)) {
                    for ((days,title) in listOf(1 to "每天",7 to "每周",30 to "每 30 天",0 to "仅手动")) {
                        FilterChip(selected=home.updateDays==days,onClick={home.changeUpdateDays(days)},label={Text(title)})
                    }
                }
            } else {
                Text(if (BuildConfig.BUILD_TYPE=="migration") "旧调试版迁移工具。请先导出加密备份和接收文件，确认可用后再手动更换安装包。"
                    else "开发版与正式版独立安装。手动检查可查看正式版发布页面。",color=subdued,fontSize=13.sp)
            }
            TextButton(onClick={home.checkUpdate()},enabled=!home.checking && !busy) {
                Text(if (home.checking) "正在检查…" else "检查 Android 更新")
            }
            home.update?.let { result ->
                Text(result.message,fontSize=14.sp)
                result.asset?.let { asset ->
                    val file=home.installer
                    when {
                        !official -> TextButton(onClick={
                            runCatching { context.startActivity(Intent(Intent.ACTION_VIEW,RELEASES_PAGE.toUri())) }
                                .onFailure { home.notice("未找到浏览器") }
                        }) { Text("查看正式版") }
                        busy -> {
                            LinearProgressIndicator(progress={home.downloadProgress.coerceIn(0,100)/100f},modifier=Modifier.fillMaxWidth())
                            TextButton(onClick=home::cancelDownload){ Text("取消下载 · ${home.downloadProgress}%") }
                        }
                        !home.updateSafe -> Text("请先结束远控和文件传输。")
                        file!=null -> {
                            Text("已校验版本、长度、SHA-256 和签名。若系统要求授权，请允许此来源后返回再点安装。",fontSize=13.sp)
                            Button(enabled=!home.checking,onClick={
                                runCatching { AndroidUpdates.requestInstall(context,file) }
                                    .onFailure { home.notice("无法打开安装器，请重新下载或检查系统设置") }
                            }){Text("安装更新")}
                        }
                        else -> Button(onClick={home.downloadUpdate(asset)},enabled=!home.checking){Text("下载并校验")}
                    }
                }
            }
        }
    }
}

internal fun backupData(context: Context, uri: Uri, password: String, restore: Boolean) {
    require(uri.scheme=="content" && password.codePointCount(0,password.length) in 8..1024)
    val temp=File(context.cacheDir,"${UUID.randomUUID()}.mrbak")
    val resolver=context.contentResolver
    try {
        if (restore) {
            checkNotNull(resolver.openInputStream(uri)).use { input ->
                temp.outputStream().use { output ->
                    val bytes=ByteArray(64*1024)
                    var size=0L
                    while (true) {
                        val n=input.read(bytes)
                        if (n<0) break
                        size+=n
                        require(size<=256L*1024*1024)
                        output.write(bytes,0,n)
                    }
                }
            }
        }
        Native.run(if (restore) "restore" else "export","path" to temp.absolutePath,
            "password" to password,"full" to true)
        if (!restore) checkNotNull(resolver.openOutputStream(uri,"wt")).use { out ->
            temp.inputStream().use { it.copyTo(out) }
        }
    } finally { temp.delete() }
}

@Composable internal fun BackupPanel(home: Home) {
    var chosen by remember { mutableStateOf<Pair<Uri,Boolean>?>(null) }
    val export=rememberLauncherForActivityResult(ActivityResultContracts.CreateDocument("application/octet-stream")) {
        if(it!=null) chosen=it to false
    }
    val restore=rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) {
        if(it!=null) chosen=it to true
    }
    val available=home.ready && !home.backingUp && home.updateSafe
    Surface(color=Color.White,shape=tile) {
        Column(Modifier.fillMaxWidth().padding(18.dp),verticalArrangement=Arrangement.spacedBy(8.dp)) {
            Text("迁移与备份",fontWeight=FontWeight.SemiBold)
            Text("加密保存设备备注、收藏和已留存的聊天记录。接收文件需另存，设备身份、远控授权及手机偏好不随备份迁移。",color=subdued,fontSize=13.sp)
            Row {
                TextButton(enabled=available,onClick={export.launch("mini-remote.mrbak")}){Text("导出备份")}
                TextButton(enabled=available,onClick={restore.launch(arrayOf("*/*"))}){Text("导入备份")}
            }
            if (home.backingUp) LinearProgressIndicator(Modifier.fillMaxWidth())
        }
    }
    chosen?.let { (uri,importing) ->
        var secret by remember { mutableStateOf("") }
        var repeat by remember { mutableStateOf("") }
        val valid = secret.codePointCount(0,secret.length) in 8..1024 && (importing || secret==repeat)
        AlertDialog(onDismissRequest={chosen=null},title={Text(if(importing)"导入加密备份" else "设置备份密码")},
            text={
                Column(verticalArrangement=Arrangement.spacedBy(8.dp)){
                    Text(if(importing)"将合并设备和记录，同名备注可能被更新。请使用可信来源的备份。" else "密码至少 8 位。忘记密码将无法恢复。")
                    OutlinedTextField(secret,{secret=it},singleLine=true,visualTransformation=PasswordVisualTransformation(),label={Text("备份密码")})
                    if (!importing) OutlinedTextField(repeat,{repeat=it},singleLine=true,visualTransformation=PasswordVisualTransformation(),label={Text("再次输入")})
                }
            },confirmButton={TextButton(enabled=valid && available,onClick={
                home.archiveData(uri,secret,importing); chosen=null
            }){Text(if(importing)"导入" else "导出")}},dismissButton={TextButton(onClick={chosen=null}){Text("取消")}})
    }
}
