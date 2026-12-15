package com.directdesk.p2p

import com.directdesk.p2p.ui.AndroidViewportMode
import com.directdesk.p2p.ui.ViewerViewportMath
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class ViewerViewportMathTest {

    @Test
    fun portraitPhoneSingleMonitorModesAndFullHorizontalPanning() {
        val stageW = 1080f
        val stageH = 2400f
        val videoW = 1920
        val videoH = 1080

        val baseRect = ViewerViewportMath.computeBaseVideoRect(stageW, stageH, videoW, videoH)
        assertEquals(0f, baseRect.left, 0.01f)
        assertEquals(1080f, baseRect.width, 0.01f)
        assertEquals(607.5f, baseRect.height, 0.01f)

        val fitZoom = ViewerViewportMath.computeModeZoom(AndroidViewportMode.FIT, stageW, stageH, videoW, videoH)
        assertEquals(1.0f, fitZoom, 0.001f)

        val fitHeightZoom = ViewerViewportMath.computeModeZoom(
            AndroidViewportMode.FIT_HEIGHT,
            stageW,
            stageH,
            videoW,
            videoH,
        )
        assertEquals(2400f / 607.5f, fitHeightZoom, 0.01f)

        val actualZoom = ViewerViewportMath.computeModeZoom(
            AndroidViewportMode.ACTUAL,
            stageW,
            stageH,
            videoW,
            videoH,
        )
        assertEquals(1920f / 1080f, actualZoom, 0.01f)

        // Verify FIT_HEIGHT reaches both left edge (0.0) and right edge (1.0)
        val (maxPanX, maxPanY) = ViewerViewportMath.clampPan(
            100_000f,
            100_000f,
            stageW,
            stageH,
            baseRect,
            fitHeightZoom,
        )
        assertTrue("Expected positive horizontal pan range", maxPanX > 1000f)
        assertEquals(0f, maxPanY, 0.5f)

        val (leftNormX, _) = ViewerViewportMath.screenToNormalized(
            0f,
            stageH * 0.5f,
            maxPanX,
            0f,
            stageW,
            stageH,
            baseRect,
            fitHeightZoom,
        )
        val (rightNormX, _) = ViewerViewportMath.screenToNormalized(
            stageW,
            stageH * 0.5f,
            -maxPanX,
            0f,
            stageW,
            stageH,
            baseRect,
            fitHeightZoom,
        )
        assertEquals(0.0, leftNormX, 0.001)
        assertEquals(1.0, rightNormX, 0.001)
    }

    @Test
    fun portraitPhoneDualAndTripleMonitorFitHeightWithoutClippingAt5x() {
        val stageW = 1080f
        val stageH = 2400f

        // Dual monitor 3840x1080: ~7.90x zoom, NOT capped at 5.0f
        val dualBase = ViewerViewportMath.computeBaseVideoRect(stageW, stageH, 3840, 1080)
        val dualFitHeight = ViewerViewportMath.computeModeZoom(
            AndroidViewportMode.FIT_HEIGHT,
            stageW,
            stageH,
            3840,
            1080,
        )
        assertEquals(7.9012f, dualFitHeight, 0.02f)
        assertTrue("Dual-monitor FIT_HEIGHT must exceed 5.0f", dualFitHeight > 7.5f)

        val (dualMaxPanX, _) = ViewerViewportMath.clampPan(
            1_000_000f,
            0f,
            stageW,
            stageH,
            dualBase,
            dualFitHeight,
        )
        val (dualLeftX, _) = ViewerViewportMath.screenToNormalized(
            0f,
            stageH * 0.5f,
            dualMaxPanX,
            0f,
            stageW,
            stageH,
            dualBase,
            dualFitHeight,
        )
        val (dualRightX, _) = ViewerViewportMath.screenToNormalized(
            stageW,
            stageH * 0.5f,
            -dualMaxPanX,
            0f,
            stageW,
            stageH,
            dualBase,
            dualFitHeight,
        )
        assertEquals(0.0, dualLeftX, 0.001)
        assertEquals(1.0, dualRightX, 0.001)

        // Triple monitor 5760x1080: ~11.85x <= MAX_ZOOM (12.0f)
        val tripleFitHeight = ViewerViewportMath.computeModeZoom(
            AndroidViewportMode.FIT_HEIGHT,
            stageW,
            stageH,
            5760,
            1080,
        )
        assertEquals(11.8518f, tripleFitHeight, 0.02f)
        assertTrue(tripleFitHeight <= ViewerViewportMath.MAX_ZOOM)
    }

    @Test
    fun landscapeZoomed3xReachesAllFourCorners() {
        val stageW = 1920f
        val stageH = 1080f
        val zoom = 3.0f
        val baseRect = ViewerViewportMath.computeBaseVideoRect(stageW, stageH, 1920, 1080)

        val (maxPanX, maxPanY) = ViewerViewportMath.clampPan(
            999_999f,
            999_999f,
            stageW,
            stageH,
            baseRect,
            zoom,
        )
        val (minPanX, minPanY) = ViewerViewportMath.clampPan(
            -999_999f,
            -999_999f,
            stageW,
            stageH,
            baseRect,
            zoom,
        )
        assertEquals(1920f, maxPanX, 0.01f)
        assertEquals(1080f, maxPanY, 0.01f)
        assertEquals(-1920f, minPanX, 0.01f)
        assertEquals(-1080f, minPanY, 0.01f)

        val topLeft = ViewerViewportMath.screenToNormalized(0f, 0f, maxPanX, maxPanY, stageW, stageH, baseRect, zoom)
        val topRight = ViewerViewportMath.screenToNormalized(stageW, 0f, minPanX, maxPanY, stageW, stageH, baseRect, zoom)
        val bottomLeft = ViewerViewportMath.screenToNormalized(0f, stageH, maxPanX, minPanY, stageW, stageH, baseRect, zoom)
        val bottomRight = ViewerViewportMath.screenToNormalized(stageW, stageH, minPanX, minPanY, stageW, stageH, baseRect, zoom)

        assertEquals(0.0, topLeft.first, 0.001)
        assertEquals(0.0, topLeft.second, 0.001)
        assertEquals(1.0, topRight.first, 0.001)
        assertEquals(0.0, topRight.second, 0.001)
        assertEquals(0.0, bottomLeft.first, 0.001)
        assertEquals(1.0, bottomLeft.second, 0.001)
        assertEquals(1.0, bottomRight.first, 0.001)
        assertEquals(1.0, bottomRight.second, 0.001)
    }

    @Test
    fun followCursorSmoothlyTracksAcrossFullMultiMonitorFrameWithinBounds() {
        val stageW = 1080f
        val stageH = 2400f
        val baseRect = ViewerViewportMath.computeBaseVideoRect(stageW, stageH, 3840, 1080)
        val zoom = ViewerViewportMath.computeModeZoom(AndroidViewportMode.FIT_HEIGHT, stageW, stageH, 3840, 1080)
        val (maxPanX, maxPanY) = ViewerViewportMath.clampPan(1e6f, 1e6f, stageW, stageH, baseRect, zoom)

        var panX = 0f
        var panY = 0f
        val steps = listOf(0.50, 0.65, 0.80, 0.95, 1.00, 0.70, 0.35, 0.05, 0.00)
        for (cx in steps) {
            val next = ViewerViewportMath.followCursor(
                panX = panX,
                panY = panY,
                cursorNormX = cx,
                cursorNormY = 0.5,
                stageW = stageW,
                stageH = stageH,
                baseRect = baseRect,
                zoom = zoom,
            )
            panX = next.first
            panY = next.second
            assertTrue("panX out of [-maxPanX, maxPanX]: $panX", panX in -maxPanX..maxPanX)
            assertTrue("panY out of [-maxPanY, maxPanY]: $panY", panY in -maxPanY..maxPanY)

            // Cursor must now be visible within the stage (including inside safe margin)
            val unscaledX = baseRect.left + cx.toFloat() * baseRect.width
            val screenX = stageW * 0.5f + (unscaledX - stageW * 0.5f) * zoom + panX
            assertTrue("Cursor screenX=$screenX outside stage [0, $stageW] for cx=$cx", screenX in -0.5f..(stageW + 0.5f))
        }
    }

    @Test
    fun screenToNormalizedIsExactInverseOfCursorProjectionAndClampsEdges() {
        val stageW = 1280f
        val stageH = 720f
        val baseRect = ViewerViewportMath.computeBaseVideoRect(stageW, stageH, 2560, 1440)
        val zoom = 2.75f
        val (panX, panY) = ViewerViewportMath.clampPan(-410f, 195f, stageW, stageH, baseRect, zoom)

        val testPoints = listOf(
            0.12 to 0.25,
            0.50 to 0.50,
            0.88 to 0.76,
            0.3333 to 0.6667,
        )
        for ((nx, ny) in testPoints) {
            val unscaledX = baseRect.left + nx.toFloat() * baseRect.width
            val unscaledY = baseRect.top + ny.toFloat() * baseRect.height
            val sx = stageW * 0.5f + (unscaledX - stageW * 0.5f) * zoom + panX
            val sy = stageH * 0.5f + (unscaledY - stageH * 0.5f) * zoom + panY

            val (roundX, roundY) = ViewerViewportMath.screenToNormalized(
                sx,
                sy,
                panX,
                panY,
                stageW,
                stageH,
                baseRect,
                zoom,
            )
            assertEquals(nx, roundX, 1e-4)
            assertEquals(ny, roundY, 1e-4)
        }

        // Out-of-bounds screen coordinates clamp cleanly to [0.0, 1.0]
        val (negX, negY) = ViewerViewportMath.screenToNormalized(-5000f, -5000f, 0f, 0f, stageW, stageH, baseRect, 1.0f)
        assertEquals(0.0, negX, 0.0)
        assertEquals(0.0, negY, 0.0)

        val (overX, overY) = ViewerViewportMath.screenToNormalized(9000f, 9000f, 0f, 0f, stageW, stageH, baseRect, 1.0f)
        assertEquals(1.0, overX, 0.0)
        assertEquals(1.0, overY, 0.0)
    }
}
