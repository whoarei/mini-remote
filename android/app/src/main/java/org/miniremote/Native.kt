package org.miniremote

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import org.json.JSONObject
import java.io.File
import java.nio.ByteBuffer
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal fun fields(vararg items: Pair<String, Any?>) = JSONObject().apply {
    items.forEach { (key, value) -> put(key, value) }
}
internal fun command(op: String, vararg items: Pair<String, Any?>) =
    fields("op" to op, *items)

internal object Native {
    init { System.loadLibrary("mini") }
    private external fun init(path: String, key: ByteArray)
    private external fun call(request: String): String
    external fun poll(frame: ByteBuffer): Int

    fun run(data: JSONObject): JSONObject = JSONObject(call(data.toString()))
    fun run(op: String, vararg items: Pair<String, Any?>) = run(command(op, *items))

    private const val ALIAS = "mini-remote-storage-1"
    private var initialized = false

    @Synchronized fun prepare(context: Context) {
        if (initialized) return
        val dir = context.noBackupFilesDir
        val key = dataKey(dir)
        try {
            init(dir.absolutePath, key)
            initialized = true
        } finally {
            key.fill(0)
        }
    }

    private fun dataKey(dir: File): ByteArray {
        val wrapped = AtomicFile(File(dir, "storage.key"))
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        if (wrapped.baseFile.exists()) {
            val bytes = wrapped.readFully()
            require(bytes.size == 60) { "本机密钥文件损坏" }
            val key = store.getKey(ALIAS, null) as? SecretKey ?: error("本机凭据不可用")
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 0, 12))
            return cipher.doFinal(bytes, 12, bytes.size - 12)
        }
        check(!File(dir, "mini-remote/identity/device.bin").exists()) { "本机密钥丢失" }
        val generator = KeyGenerator.getInstance("AES", "AndroidKeyStore")
        generator.init(KeyGenParameterSpec.Builder(ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build())
        cipher.init(Cipher.ENCRYPT_MODE, generator.generateKey())
        val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val bytes = cipher.iv + cipher.doFinal(key)
        val out = wrapped.startWrite()
        try {
            out.write(bytes)
            wrapped.finishWrite(out)
        } catch (e: Exception) {
            wrapped.failWrite(out)
            throw e
        }
        return key
    }
}
