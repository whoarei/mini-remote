package org.miniremote

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/** The buttons edit the local draft. Only the existing explicit Send action can leave the phone. */
internal fun editLiteral(value: String, key: String) = when (key) {
    "删一字" -> if (value.isEmpty()) value else value.substring(0,value.offsetByCodePoints(value.length,-1))
    "空格" -> value + " "
    else -> value + key
}

@Composable internal fun LiteralKeys(draft: Draft, landscape: Boolean) {
    var upper by remember { mutableStateOf(false) }
    var symbols by remember { mutableStateOf(false) }
    val lines = if (symbols) listOf("!@#\$%^&*()", "-_=+[]{}<>", ":;\u0022'\u0060~|?\\/", ",.0123456789")
        else listOf("1234567890","qwertyuiop","asdfghjkl","zxcvbnm-_.")
    Column(Modifier.fillMaxWidth().background(Color(0xff182b40)).padding(3.dp),
        verticalArrangement=Arrangement.spacedBy(3.dp)) {
        val rows=lines.map { line -> line.map { if(upper)it.uppercase() else it.toString() } } +
            listOf(listOf(if(symbols)"ABC" else "符号",if(upper)"小写" else "大写","空格","/","\\","删一字"))
        for ((i,keys) in rows.withIndex()) {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(3.dp)) {
                for (label in keys) {
                    Box(Modifier.weight(if (label=="空格") 1.5f else 1f).height(if (landscape) 32.dp else 46.dp)
                        .background(if (i==4) Color(0xff355578) else Color(0xff28425e),RoundedCornerShape(6.dp))
                        .clickable {
                            when(label) {
                                "符号","ABC" -> symbols=!symbols
                                "大写","小写" -> upper=!upper
                                else -> draft.text=editLiteral(draft.text,label)
                            }
                        },contentAlignment=Alignment.Center) {
                        Text(label,fontSize=if(i==4) 12.sp else 16.sp,color=Color.White,maxLines=1)
                    }
                }
            }
        }
    }
}
