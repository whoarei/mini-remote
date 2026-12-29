package org.miniremote

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.net.Uri
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.google.zxing.*
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import kotlinx.coroutines.*
import org.json.JSONArray

internal data class Recent(val ip: String, val name: String, val peer: String)
internal fun rememberRecent(previous: List<Recent>, top: Recent): List<Recent> =
    (listOf(top) + previous.filter { it.ip != top.ip && (top.peer.isBlank() || it.peer != top.peer) }).take(6)

internal fun loadRecents(json: String): List<Recent> = runCatching {
    val saved = JSONArray(json)
    (0 until minOf(saved.length(),6)).mapNotNull {
        val item = saved.getJSONObject(it)
        val ip = item.getString("ip")
        if (addressError(ip,emptySet()) == null)
            Recent(ip,item.getString("name"),item.getString("peer")) else null
    }
}.getOrDefault(emptyList())

internal data class TargetCode(val ip: String, val peer: String, val relay: String? = null) {
    override fun toString() = "TargetCode(ip=$ip, peer=$peer)"
}
internal fun decodeTarget(bitmap: Bitmap): TargetCode {
    val w = bitmap.width
    val h = bitmap.height
    require(w.toLong()*h <= 4_194_304)
    val pixels = IntArray(w*h)
    bitmap.getPixels(pixels,0,w,0,0,w,h)
    val source = BinaryBitmap(HybridBinarizer(RGBLuminanceSource(w,h,pixels)))
    val text = try {
        QRCodeReader().decode(source,mapOf(DecodeHintType.TRY_HARDER to true)).text
    } catch (_: ReaderException) {
        // A dense, perfectly square screenshot can confuse the perspective
        // detector. Try the exact module grid before rejecting the picture.
        QRCodeReader().decode(source,mapOf(DecodeHintType.PURE_BARCODE to true)).text
    }
    require(text.length in 32..256)
    if (text.startsWith("mini-remote:relay:1:")) {
        val relay = Native.run("inspect_relay","code" to text)
        return TargetCode(relay.getString("ip"), relay.getString("expected"), text)
    }
    val value = Native.run("read_code","code" to text)
    return TargetCode(if(value.isNull("ip")) "" else value.getString("ip"),value.getString("id"))
}

private fun readPicture(context: Context, uri: Uri): Bitmap {
    require(uri.scheme == "content")
    val options = BitmapFactory.Options().apply { inJustDecodeBounds=true }
    context.contentResolver.openInputStream(uri).use { BitmapFactory.decodeStream(it,null,options) }
    require(options.outWidth in 1..32768 && options.outHeight in 1..32768)
    while (maxOf(options.outWidth,options.outHeight) / options.inSampleSize.coerceAtLeast(1) > 1600)
        options.inSampleSize = options.inSampleSize.coerceAtLeast(1)*2
    options.inJustDecodeBounds = false
    return context.contentResolver.openInputStream(uri).use { checkNotNull(BitmapFactory.decodeStream(it,null,options)) }
}

@Composable internal fun ScanTarget(home: Home, select: (TargetCode) -> Unit) {
    val scope = rememberCoroutineScope()
    val context = LocalContext.current
    var menu by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(false) }
    var proposal by remember { mutableStateOf<TargetCode?>(null) }
    fun recognize(load: () -> Bitmap) {
        loading = true
        scope.launch {
            try {
                val result = withContext(Dispatchers.IO) {
                    val image = load()
                    try { decodeTarget(image) } finally { image.recycle() }
                }
                if (result.relay != null) select(result) else proposal = result
            } catch (e: CancellationException) { throw e }
            catch (_: Exception) { home.notice("无法识别，请拍清完整的 mini-remote 连接码，或从相册选择") }
            finally { loading = false }
        }
    }
    val picture = rememberLauncherForActivityResult(ActivityResultContracts.TakePicturePreview()) {
        if (it != null) recognize { it }
    }
    val gallery = rememberLauncherForActivityResult(ActivityResultContracts.GetContent()) {
        if (it != null) recognize { readPicture(context,it) }
    }
    Box {
        TextButton(onClick = { menu=true },enabled = home.ready && !loading) { Text(if (loading) "识别中" else "扫码") }
        DropdownMenu(expanded=menu,onDismissRequest={ menu=false }) {
            DropdownMenuItem(text={Text("拍摄连接码")},onClick={
                menu=false
                runCatching { picture.launch(null) }.onFailure { home.notice("未找到相机，请从相册选择") }
            })
            DropdownMenuItem(text={Text("从相册识别")},onClick={
                menu=false
                runCatching { gallery.launch("image/*") }.onFailure { home.notice("未找到图片选择器") }
            })
        }
    }
    proposal?.let { code ->
        var address by remember(code) { mutableStateOf(code.ip.ifBlank { home.ip }) }
        val invalid = addressError(address,emptySet())
        AlertDialog(onDismissRequest={ proposal=null },title={ Text("核对电脑") },text={
            Column(verticalArrangement=Arrangement.spacedBy(8.dp)) {
                Text("请与电脑端的完整设备 ID 核对。选择后还需要在连接页发起认证。")
                Text(code.peer,fontSize=13.sp)
                if (code.ip.isBlank()) Text("这是身份码，请确认电脑的 IPv4 地址。")
                OutlinedTextField(address,{ address=it.trim() },readOnly=code.ip.isNotBlank(),
                    singleLine=true,label={Text("电脑 IPv4 地址")},isError=invalid!=null)
                if (invalid!=null) Text(invalid,fontSize=13.sp)
            }
        }, confirmButton={ TextButton(enabled=invalid==null,onClick={
            select(code.copy(ip=address)); proposal=null
        }){ Text("选择电脑") } },dismissButton={TextButton(onClick={proposal=null}){Text("取消")}})
    }
}

internal fun guidance(error: String): String = when {
    "中继" in error -> "请对方在「本机 → 远控服务」检查中继，核对连接码和授权。"
    "拒绝、忙碌或确认超时" in error -> "请确认电脑端能收到请求，且没有在控制另一台设备。"
    "忙" in error || "正在控制" in error -> "请等对方结束当前控制，再重新申请。"
    "网卡" in error || "UDP" in error -> "检查两端是否可双向传输 UDP，切换网络后先刷新设备。"
    "身份" in error -> "请在电脑上核对完整设备 ID，确认选中了正确的电脑。"
    "端口" in error || "超时" in error -> "检查电脑是否在线、地址是否变化，以及服务是否监听这块网卡。"
    "移除" in error || "暂停" in error -> "请联系电脑端确认当前授权状态。"
    else -> ""
}
