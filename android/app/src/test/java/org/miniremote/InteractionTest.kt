package org.miniremote

import org.junit.Assert.*
import org.junit.Test

class InteractionTest {
    @Test fun clipboardChordsDoNotDuplicateKeysOrOverrideOtherShortcuts() {
        val keys = mutableListOf<Int>()
        val commands = mutableListOf<String>()
        val k = ControllerKeys({ scan, down -> keys.add(if (down) scan else -scan) }, commands::add)
        for (code in listOf(29, 30, -30, 46, 46, -46, 47, -47, -29)) {
            k.key(kotlin.math.abs(code), code > 0, true, true)
        }
        assertEquals(listOf(29, 30, -30, -29), keys)
        assertEquals(listOf("copy", "paste"), commands)
        for (shared in listOf(true, false)) {
            keys.clear()
            for (code in listOf(29, 46, -46, -29)) {
                k.key(kotlin.math.abs(code), code > 0, shared, !shared)
            }
            assertEquals(listOf(29, 46, -46, -29), keys)
        }
        assertTrue(validClipboardText("好".repeat(512)))
        assertFalse(validClipboardText("好".repeat(513)))
        assertFalse(validClipboardText("a\u0000b"))
    }

    @Test fun failedCopyCannotFallBackToUnchangedPhoneText() {
        val route = ClipboardRoute()
        route.copy(41)
        assertEquals(PasteSource.WAIT, route.source)
        route.cancel()
        route.localChanged(41)
        assertEquals(PasteSource.CHOOSE, route.source)
        route.localChanged(42)
        assertEquals(PasteSource.LOCAL, route.source)
        route.remote(42)
        route.cancel()
        assertEquals(PasteSource.REMOTE, route.source)
        route.localChanged(43)
        assertEquals(PasteSource.LOCAL, route.source)
        route.copy(44)
        route.remote(45)
        route.localChanged(45)
        assertEquals(PasteSource.REMOTE, route.source)
        route.clear()
        assertEquals(PasteSource.LOCAL, route.source)
    }

    @Test fun cutRemainsPhysicalAndRemembersTheComputerEvenWithOverlap() {
        val events = mutableListOf<String>()
        val keys = ControllerKeys({ scan, down -> events.add((if (down) scan else -scan).toString()) }, events::add)
        for (code in listOf(29,30,45,-30,-45,-29,29,47,-47,-29)) {
            keys.key(kotlin.math.abs(code), code > 0, true, true)
        }
        assertEquals(listOf("29","30","cut","45","-30","-45","-29","paste"), events)
        for (enabled in listOf(true, false)) {
            events.clear()
            for (code in listOf(29,45,-45,-29)) keys.key(kotlin.math.abs(code),code>0,enabled,!enabled)
            assertEquals(listOf("29","45","-45","-29"), events)
        }
    }

    @Test fun continuousHoverRequiresTimeAndDistance() {
        val gate = MouseGate()
        assertFalse(gate.move(0, 0, 0, 300))
        assertFalse(gate.move(200, 0, 100, 300))
        assertFalse(gate.move(200, 0, 500, 300))
        assertFalse(gate.move(201, 0, 501, 300))
        assertFalse(gate.move(205, 0, 601, 300))
        assertFalse(gate.move(211, 0, 701, 300))
        assertFalse(gate.move(212, 0, 801, 300))
        assertTrue(gate.move(213, 0, 802, 300))
        assertTrue(gate.move(102, 0, 9000, 300))
        gate.leave()
        assertFalse(gate.move(100, 0, 9210, -1))
        assertTrue(gate.move(100, 0, 9210, 0))
    }
    private fun picture() = Geometry().apply {
        imageWidth = 1920
        imageHeight = 1080
        viewport(720,1440)
    }

    @Test fun directWheelAnchorsToNewMidpointAndIgnoresPointerEcho() {
        val map = picture()
        val gesture = TwoFingers(2f)
        map.direct(180f,720f)
        gesture.begin(map,true,498f,780f,582f,780f)
        assertEquals(-3,gesture.move(map,498f,670f,582f,670f))
        val x=map.remoteX
        val y=map.remoteY
        assertEquals(49151,x)
        map.x = 0f
        assertEquals(-1,gesture.move(map,498f,628f,582f,628f))
        assertEquals(x,map.remoteX)
        assertEquals(y,map.remoteY)
        gesture.cancel()
        assertEquals(0,gesture.move(map,500f,432f,580f,432f))
    }
    @Test fun trackpadWheelStaysAtPointerAndDirectBarsDoNothing() {
        val map = picture()
        val gesture = TwoFingers(2f)
        map.direct(180f,720f)
        gesture.begin(map,false,498f,780f,582f,780f)
        assertEquals(-3,gesture.move(map,498f,670f,582f,670f))
        assertEquals(16384,map.remoteX)
        gesture.begin(map,true,240f,140f,330f,140f)
        assertEquals(0,gesture.move(map,240f,330f,330f,330f))
        assertEquals(16384,map.remoteX)
    }
    @Test fun pinchAndTiltCannotSendWheelSteps() {
        val g=picture()
        val fingers=TwoFingers(2f)
        fingers.begin(g,true,210f,700f,390f,700f)
        assertEquals(0,fingers.move(g,140f,760f,460f,760f))
        assertTrue(g.w>720f)
        assertEquals(0,fingers.move(g,140f,910f,460f,910f))
        fingers.begin(g,true,210f,700f,390f,700f)
        assertEquals(0,fingers.move(g,210f,600f,390f,700f))
    }
    @Test fun focusFollowsCursorAndRestoresPreKeyboardTransform() {
        val g=picture()
        g.viewport(1260,720)
        g.resize(1.6f,740f,340f)
        val left=g.left
        val top=g.top
        val w=g.w
        g.x=.76f
        g.y=.85f
        g.typingFocus(true)
        g.viewport(1260,107)
        assertTrue(g.w>=1920f && g.h>=1080f)
        assertTrue(g.cursorX in 0f..1260f && g.cursorY in 0f..107f)
        g.viewport(1260,720)
        g.typingFocus(false)
        assertEquals(w,g.w,.01f)
        assertEquals(left,g.left,.01f)
        assertEquals(top,g.top,.01f)
    }
    @Test fun draftsSurviveFailureAndLateAckCannotClearAnEdit() {
        val d=Draft()
        d.text="一段文字"
        assertTrue(d.submit(1))
        assertFalse(d.submit(2))
        assertFalse(d.resolve(2,true))
        assertTrue(d.resolve(1,false))
        assertEquals("一段文字",d.text)
        assertTrue(d.submit(3))
        d.text="一段文字，加上新内容"
        d.resolve(3,true)
        assertEquals("一段文字，加上新内容",d.text)
        d.submit(4)
        d.cancel(false)
        assertFalse(d.resolve(4,true))
        assertTrue(d.text.isNotBlank())
        d.submit(5)
        d.resolve(5,true)
        assertTrue(d.text.isEmpty())
        d.text="仅本屏"
        d.cancel(true)
        assertTrue(d.text.isEmpty())
    }
    @Test fun addressAndPasswordRulesRejectAmbiguousInput() {
        val local=setOf("10.0.2.15")
        for (ip in listOf("10.0.2.15","127.0.0.1","01.2.3.4","1.2.3.256","192.168.100.100:47321",
            "224.0.0.1","0.0.0.0","1.2.3.4.5","10.1.0.","10.2.3.-1")) {
            assertNotNull(ip,addressError(ip,local))
        }
        assertNull(addressError("192.168.0.1",local))
        assertFalse(passwordValid(""))
        assertFalse(passwordValid("      "))
        assertFalse(passwordValid("abcde"))
        assertFalse(passwordValid("abcde\t"))
        assertTrue(passwordValid("汉字a123"))
        assertTrue(passwordValid("😀".repeat(128)))
        assertFalse(passwordValid("a".repeat(129)))
    }
}
