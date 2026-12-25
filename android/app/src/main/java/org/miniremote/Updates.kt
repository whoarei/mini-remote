package org.miniremote

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.PackageManager
import android.provider.Settings
import androidx.core.content.FileProvider
import androidx.core.net.toUri
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.InputStream
import java.net.URL
import java.security.MessageDigest
import javax.net.ssl.HttpsURLConnection

internal const val RELEASE_ID = "org.miniremote"
internal const val RELEASES_PAGE = "https://github.com/whoarei/mini-remote/releases/latest"
internal data class ApkAsset(val version: String, val code: Int, val url: String, val size: Long, val digest: String)
internal data class UpdateResult(val message: String, val asset: ApkAsset? = null)

internal fun versionCodeFor(name: String): Int? {
    if (!Regex("""(0|[1-9][0-9]{0,3})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})""").matches(name)) return null
    val (major, minor, patch) = name.split('.').map(String::toLong)
    return (major * 1000000 + minor * 1000 + patch).takeIf { it in 1..2100000000L }?.toInt()
}

internal fun updateDue(days: Int, last: Long, lastVersion: Int, now: Long, version: Int): Boolean =
    days in listOf(1,7,30) && (lastVersion != version || last <= 0 || last > now || now-last >= days*86400000L)

internal object AndroidUpdates {
    private const val PROJECT = "whoarei/mini-remote"
    private const val MAX = 160L * 1024 * 1024
    private val hash = Regex("sha256:[0-9a-f]{64}")
    private val mirrors = setOf("release-assets.githubusercontent.com","objects.githubusercontent.com",
        "github-releases.githubusercontent.com")
    fun validMirror(url: URL) = url.protocol == "https" && url.host in mirrors &&
        url.userInfo == null && url.port in listOf(-1,443) && url.ref == null

    fun select(releases: JSONArray, installed: String): UpdateResult {
        val current = checkNotNull(versionCodeFor(installed.substringBefore('-')))
        var best: ApkAsset? = null
        for (entry in releases.rows()) {
            if (entry.opt("draft") != false || entry.opt("prerelease") != false) continue
            val tag = entry.optString("tag_name")
            if (!tag.startsWith("v")) continue
            val version = tag.drop(1)
            val code = versionCodeFor(version) ?: continue
            val filename = "mini-remote-android-$version.apk"
            val file = entry.optJSONArray("assets")?.rows()?.singleOrNull { it.optString("name")==filename } ?: continue
            val url = "https://github.com/$PROJECT/releases/download/$tag/$filename"
            val digest = file.optString("digest")
            val size = file.optLong("size")
            if (file.optString("browser_download_url") != url || file.optString("state") != "uploaded" ||
                size !in 1..MAX || !hash.matches(digest)) continue
            if (code > (best?.code ?: 0)) best=ApkAsset(version,code,url,size,digest.removePrefix("sha256:"))
        }
        val next=best ?: return UpdateResult("未找到匹配的正式 APK，或发布信息不完整")
        if (next.code <= current) return UpdateResult("已是最新正式版本")
        return UpdateResult("可更新至 ${next.version} · ${fileSize(next.size)}",next)
    }

    private fun connect(url: URL) = (url.openConnection() as HttpsURLConnection).apply {
        instanceFollowRedirects = false
        connectTimeout = 10000
        readTimeout = 20000
        setRequestProperty("Accept-Encoding","identity")
        setRequestProperty("User-Agent","mini-remote-android/${BuildConfig.VERSION_NAME}")
    }

    fun check(): UpdateResult {
        val connection = connect(URL("https://api.github.com/repos/$PROJECT/releases/latest"))
        return try {
            check(connection.responseCode == 200)
            val input = connection.inputStream.bufferedReader().use { reader ->
                val buf = CharArray(8192)
                buildString {
                    while (true) {
                        val n = reader.read(buf)
                        if (n < 0) break
                        require(length + n <= 2_097_152)
                        append(buf,0,n)
                    }
                }
            }
            select(JSONArray().put(JSONObject(input)),BuildConfig.VERSION_NAME)
        } finally { connection.disconnect() }
    }

    suspend fun copyVerified(input: InputStream, output: File, asset: ApkAsset, progress: (Int) -> Unit) {
        require(asset.size in 1..MAX)
        val hash=MessageDigest.getInstance("SHA-256")
        val bytes=ByteArray(128*1024)
        var size=0L
        var last=-1
        try {
            output.outputStream().use { stream ->
                while (true) {
                    currentCoroutineContext().ensureActive()
                    val count=input.read(bytes)
                    if (count < 0) break
                    size += count
                    require(size<=asset.size)
                    stream.write(bytes,0,count)
                    hash.update(bytes,0,count)
                    val percent=(100*size/asset.size).toInt()
                    if (percent!=last) { progress(percent); last=percent }
                }
            }
            val digest=hash.digest().joinToString("") { "%02x".format(it) }
            require(size==asset.size && digest==asset.digest)
        } catch (e: Exception) { output.delete(); throw e }
    }

    @Suppress("DEPRECATION")
    fun verifyPackage(context: Context, file: File, asset: ApkAsset) {
        val pm=context.packageManager
        val flags=PackageManager.GET_SIGNING_CERTIFICATES
        val current=pm.getPackageInfo(context.packageName,flags)
        val next=checkNotNull(pm.getPackageArchiveInfo(file.absolutePath,flags))
        require(current.packageName==RELEASE_ID && next.packageName==current.packageName)
        require(next.versionName==asset.version && next.longVersionCode==asset.code.toLong() &&
            next.longVersionCode>current.longVersionCode && file.length()==asset.size)
        require(checkNotNull(next.applicationInfo).flags and ApplicationInfo.FLAG_DEBUGGABLE == 0)
        val before=checkNotNull(current.signingInfo).apkContentsSigners.single()
        val after=checkNotNull(next.signingInfo).apkContentsSigners.single()
        require(before==after)
    }

    suspend fun download(context: Context, asset: ApkAsset, progress: (Int) -> Unit): File {
        check(BuildConfig.BUILD_TYPE=="release" && context.packageName==RELEASE_ID)
        check(check().asset==asset) { "发布信息已经变化，请重新检查" }
        val dir=File(context.cacheDir,"updates").apply { mkdirs() }
        val temp=File.createTempFile("download-", ".part",dir)
        val target=File(dir,"mini-remote-${asset.version}.apk")
        try {
            var url=URL(asset.url)
            for (redirect in 0..3) {
                val connection=connect(url)
                try {
                    when (connection.responseCode) {
                        301,302,303,307,308 -> {
                            val location=checkNotNull(connection.getHeaderField("Location"))
                            url=URL(location)
                            require(validMirror(url))
                        }
                        200 -> {
                            val length=connection.contentLengthLong
                            require(length<0 || length==asset.size)
                            connection.inputStream.use { copyVerified(it,temp,asset,progress) }
                            check(temp.renameTo(target))
                            try { verifyPackage(context,target,asset) }
                            catch(e: Exception) { target.delete(); throw e }
                            return target
                        }
                        else -> error("无法下载更新")
                    }
                } finally { connection.disconnect() }
            }
            error("下载跳转次数过多")
        } finally { temp.delete() }
    }

    fun requestInstall(context: Context,file: File) {
        check(BuildConfig.BUILD_TYPE=="release" && file.isFile)
        if (!context.packageManager.canRequestPackageInstalls()) {
            context.startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, "package:${context.packageName}".toUri()))
            return
        }
        val uri=FileProvider.getUriForFile(context,context.packageName+".received",file)
        context.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(uri,"application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION))
    }
}
