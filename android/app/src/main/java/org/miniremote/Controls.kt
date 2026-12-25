package org.miniremote

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

internal val toolbarItems = listOf("模式","键盘","鼠标","切屏","复位")
internal val keyActions = buildMap {
    for ((name,code) in listOf("Esc" to 1, "Tab" to 15, "退格" to 14, "Enter" to 28,
        "Win" to 0x15b, "←" to 0x14b, "↑" to 0x148, "↓" to 0x150, "→" to 0x14d, "Del" to 0x153)) {
        put(name,intArrayOf(code))
    }
    put("Ctrl+C",intArrayOf(29,46))
    put("Ctrl+V",intArrayOf(29,47))
    put("Alt+Tab",intArrayOf(56,15))
    put("Ctrl+Shift+Esc",intArrayOf(29,42,1))
    for (i in 1..12) put("F$i",intArrayOf(if (i <= 10) 58+i else 76+i))
    for ((letter,sc) in listOf("A" to 30,"X" to 45,"Z" to 44,"Y" to 21,"S" to 31,"F" to 33,
        "W" to 17,"T" to 20,"R" to 19,"L" to 38)) put("Ctrl+$letter",intArrayOf(29,sc))
    put("Win+E",intArrayOf(0x15b,18))
    put("Win+D",intArrayOf(0x15b,32))
    put("Alt+F4",intArrayOf(56,62))
    put("Ctrl+Shift+T",intArrayOf(29,42,20))
}

internal fun orderOf(value: String?, defaults: List<String>): List<String> =
    value?.split('|')?.filter { it in defaults }?.distinct()?.ifEmpty { defaults } ?: defaults

@Composable internal fun Customize(r: Remote) {
    var editing by remember { mutableStateOf<Boolean?>(null) }
    Row {
        TextButton(onClick={ editing=true }) { Text("自定义浮条",color=androidx.compose.ui.graphics.Color.White) }
        TextButton(onClick={ editing=false }) { Text("编辑快捷键",color=androidx.compose.ui.graphics.Color.White) }
    }
    val tools = editing ?: return
    val options = if (tools) toolbarItems else keyActions.keys.toList()
    var order by remember(tools) { mutableStateOf(if (tools) r.toolbar else r.shortcuts) }
    AlertDialog(onDismissRequest={editing=null}, title={Text(if(tools) "自定义浮条" else "编辑快捷键")},text={
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Text("勾选需要的操作，点「置顶」调整顺序。")
            TextButton(onClick={order=options}){Text("恢复默认")}
            for (item in order+(options-order.toSet())) {
                val checked = item in order
                val fixed = tools && item=="键盘"
                Row(Modifier.fillMaxWidth(),verticalAlignment=Alignment.CenterVertically) {
                    Checkbox(checked,onCheckedChange={order=if(it)order+item else order-item},
                        enabled=!fixed && (!checked || order.size>1))
                    Text(item,Modifier.weight(1f))
                    if (checked) TextButton(onClick={ order=listOf(item)+(order-item) },
                        enabled=order.first()!=item){Text("置顶")}
                }
            }
        }
    },confirmButton={TextButton(onClick={r.layout(tools,order); editing=null}){Text("保存")}},
        dismissButton={TextButton(onClick={editing=null}){Text("取消")}})
}
