package org.miniremote

import org.junit.Assert.*
import org.junit.Test

class GeometryTest {
    private fun geometry() = Geometry().apply { width = 1080f; height = 1920f }
    @Test fun nativeScaleDoesNotStretchSmallScreens() {
        val g = geometry()
        g.imageWidth = 320
        g.imageHeight = 180
        g.reset(PictureMode.PIXEL)
        assertEquals(320f,g.w,.001f)
        assertEquals(180f,g.h,.001f)
        assertFalse(g.direct(2f,2f))
        g.viewport(1920,1080)
        assertEquals(320f,g.w,.001f)
        assertTrue(g.direct(960f,540f))
        assertEquals(32768,g.remoteX)
    }
    @Test fun followKeepsPointerInViewAcrossRotationAndPanning() {
        val g = geometry()
        g.imageWidth = 1920
        g.imageHeight = 1080
        g.reset(PictureMode.FOLLOW)
        assertEquals(1920f,g.w,.001f)
        g.move(550f,0f)
        assertEquals(.84f * g.width,g.cursorX,.1f)
        val expected = g.remoteX
        g.viewport(1920,1080)
        assertEquals(expected,g.remoteX)
        assertTrue(g.cursorX in 0f..g.width)
        g.viewport(720,980)
        g.move(5000f,5000f)
        assertEquals(65535,g.remoteX)
        assertEquals(65535,g.remoteY)
        assertEquals(g.width,g.cursorX,.1f)
        assertEquals(g.height,g.cursorY,.1f)
        g.viewport(0,0)
        g.resize(Float.NaN,0f,0f)
        assertTrue(g.w.isFinite() && g.w > 0)
    }
    @Test fun physicalKeyboardMappingDoesNotForwardMediaKeys() {
        assertEquals(30,pcScan(30))
        assertEquals(0x11d,pcScan(97))
        assertEquals(0x14b,pcScan(105))
        assertEquals(0x153,pcScan(111))
        assertEquals(0,pcScan(114))
        assertEquals(0,pcScan(116))
        assertEquals(0,pcScan(-1))
    }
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
    @Test fun dragMayReachAnEdgeButTappingTheBarStillDoesNothing() {
        val g = geometry()
        assertTrue(g.direct(270f,960f))
        g.dragTo(810f, 100f)
        assertEquals(49151,g.remoteX)
        assertEquals(0,g.remoteY)
        assertFalse(g.direct(270f,1800f))
        assertEquals(49151,g.remoteX)
        assertEquals(0,g.remoteY)
        g.dragTo(-5f, 2000f)
        assertEquals(0,g.remoteX)
        assertEquals(65535,g.remoteY)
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
