package org.miniremote

import org.junit.Assert.*
import org.junit.Test

class GeometryTest {
    private fun geometry() = Geometry().apply { width = 1080f; height = 1920f }
    @Test fun rejectBarsAndMapBounds() {
        val g = geometry()
        assertFalse(g.direct(500f, 100f))
        assertTrue(g.direct(0f, g.top))
        assertEquals(0, g.remoteX)
        assertTrue(g.direct(g.left + g.w, g.top + g.h))
        assertEquals(65535, g.remoteX)
        assertEquals(65535, g.remoteY)
        g.move(-3000f, -3000f)
        assertEquals(0, g.remoteY)
    }
    @Test fun pinchKeepsAnchorAndResetRestoresMapping() {
        val g = geometry()
        g.direct(270f, 960f)
        g.resize(3f, 270f, 960f)
        assertEquals(270f, g.cursorX, 0.1f)
        assertEquals(960f, g.cursorY, 0.1f)
        g.pan(5000f, 0f)
        assertEquals(0f, g.left, 0.01f)
        g.reset()
        assertEquals(1080f, g.w, 0.01f)
        g.direct(540f, 960f)
        assertEquals(32768, g.remoteX)
        assertEquals(32768, g.remoteY)
    }
}
