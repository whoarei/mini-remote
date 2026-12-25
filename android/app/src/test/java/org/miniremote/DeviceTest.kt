package org.miniremote

import org.junit.Assert.*
import org.junit.Test

class DeviceTest {
    @Test fun recentAddressesDoNotMergeUnrelatedPeers() {
        var list=emptyList<Recent>()
        for (i in 1..8) list=rememberRecent(list,Recent("192.0.2.$i","PC","id$i"))
        assertEquals(6,list.size)
        list=rememberRecent(list,Recent("192.0.2.4","new","id8"))
        assertEquals(1,list.count { it.peer=="id8" })
        assertFalse(list.any { it.peer=="id4" })
        assertEquals("new",list.first().name)
    }
    @Test fun literalKeysNeverAlterEarlierCharacters() {
        val text="mrtest Remote021".fold("") { old,ch -> editLiteral(old,ch.toString()) }
        assertEquals("mrtest Remote021",text)
        assertEquals("原文",editLiteral("原文😀","删一字"))
        assertEquals("a ",editLiteral("a","空格"))
        assertEquals("",editLiteral("","删一字"))
    }
    @Test fun toolbarAllowsOnlyKnownActionsWithoutDuplicates() {
        assertEquals(listOf("键盘","模式"),orderOf("键盘|no-op|模式|键盘",toolbarItems))
        assertEquals(toolbarItems,orderOf("",toolbarItems))
        assertArrayEquals(intArrayOf(29,42,20),keyActions["Ctrl+Shift+T"])
        assertTrue(keyActions.values.all { keys -> keys.isNotEmpty() && keys.distinct().size == keys.size })
    }
}
