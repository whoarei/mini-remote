package org.miniremote

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

// No generated toString or saveable state containing a reusable credential.
internal class RelayTarget(val code: String, val ip: String, val address: String, val peer: String,
                           val binding: String, val saved: Boolean) {
    companion object {
        fun parse(code: String): RelayTarget {
            val preview = Native.run("inspect_relay", "code" to code)
            return RelayTarget(code, preview.getString("ip"), preview.getString("address"), preview.getString("expected"),
                preview.getString("id"), preview.getBoolean("saved"))
        }
    }
}

@Composable internal fun RelayDialog(home: Home, initial: String, close: () -> Unit) {
    var code by remember { mutableStateOf(initial) }
    var secret by remember { mutableStateOf("") }
    var target by remember { mutableStateOf<RelayTarget?>(null) }
    var invalid by remember { mutableStateOf(false) }
    LaunchedEffect(code) {
        if (code.isBlank()) return@LaunchedEffect
        try {
            target = withContext(Dispatchers.IO) { RelayTarget.parse(code) }
        } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) {
            invalid = true
        }
    }
    val selected = target?.takeIf { it.code == code }
    val trusted = selected?.saved == true && secret.isEmpty()
    AlertDialog(onDismissRequest = close, title = { Text("通过中继连接") }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text("请从电脑端「本机 → 远控服务」复制中继连接码。核对设备 ID 后再连接。", fontSize = 14.sp)
            OutlinedTextField(code, {
                code = it.trim().take(257)
                target = null
                secret = ""
                invalid = false
            }, singleLine = true, label = { Text("中继连接码") },
                visualTransformation = PasswordVisualTransformation(), isError = invalid,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
            if (invalid) Text("连接码无效，请重新复制完整连接码。", color = MaterialTheme.colorScheme.error)
            if (selected != null) {
                Text("中继 ${selected.address}\n${selected.peer}", fontSize = 13.sp)
                OutlinedTextField(secret, { secret = it }, singleLine = true, label = { Text("电脑端长期密码") },
                    visualTransformation = PasswordVisualTransformation(),
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password))
                if (selected.saved) Text("留空使用此手机已有的可信绑定。", fontSize = 13.sp)
            }
        }
    }, confirmButton = {
        TextButton(
            enabled = selected != null && (trusted || passwordValid(secret)) && !home.checkingAddress,
            onClick = { selected?.let { home.connectRelay(it, secret); close() } }
        ) { Text(if (trusted) "免码连接" else "连接") }
    }, dismissButton = { TextButton(onClick = close) { Text("取消") } })
}
