package com.directdesk.p2p.ui

import kotlin.math.max

enum class AndroidViewportMode {
    FIT,
    FIT_HEIGHT,
    ACTUAL,
}

data class VideoRect(
    val left: Float,
    val top: Float,
    val width: Float,
    val height: Float,
)

object ViewerViewportMath {
    const val MAX_ZOOM: Float = 12.0f

    fun computeBaseVideoRect(
        stageW: Float,
        stageH: Float,
        videoW: Int,
        videoH: Int,
    ): VideoRect {
        val sw = stageW.coerceAtLeast(1f)
        val sh = stageH.coerceAtLeast(1f)
        val vw = videoW.coerceAtLeast(1).toFloat()
        val vh = videoH.coerceAtLeast(1).toFloat()
        val videoAspect = vw / vh
        val stageAspect = sw / sh
        val drawW: Float
        val drawH: Float
        if (stageAspect > videoAspect) {
            drawH = sh
            drawW = sh * videoAspect
        } else {
            drawW = sw
            drawH = sw / videoAspect
        }
        val left = (sw - drawW) * 0.5f
        val top = (sh - drawH) * 0.5f
        return VideoRect(left = left, top = top, width = drawW, height = drawH)
    }

    fun computeModeZoom(
        mode: AndroidViewportMode,
        stageW: Float,
        stageH: Float,
        videoW: Int,
        videoH: Int,
    ): Float {
        val sw = stageW.coerceAtLeast(1f)
        val sh = stageH.coerceAtLeast(1f)
        val baseRect = computeBaseVideoRect(sw, sh, videoW, videoH)
        return when (mode) {
            AndroidViewportMode.FIT -> 1.0f
            AndroidViewportMode.FIT_HEIGHT -> {
                (sh / baseRect.height.coerceAtLeast(1f)).coerceIn(1.0f, MAX_ZOOM)
            }
            AndroidViewportMode.ACTUAL -> {
                (videoW.coerceAtLeast(1).toFloat() / baseRect.width.coerceAtLeast(1f))
                    .coerceIn(1.0f, MAX_ZOOM)
            }
        }
    }

    fun clampPan(
        panX: Float,
        panY: Float,
        stageW: Float,
        stageH: Float,
        baseRect: VideoRect,
        zoom: Float,
    ): Pair<Float, Float> {
        val sw = stageW.coerceAtLeast(1f)
        val sh = stageH.coerceAtLeast(1f)
        val z = zoom.coerceIn(1.0f, MAX_ZOOM)
        val maxPanX = max(0f, (baseRect.width * z - sw) * 0.5f)
        val maxPanY = max(0f, (baseRect.height * z - sh) * 0.5f)
        return panX.coerceIn(-maxPanX, maxPanX) to panY.coerceIn(-maxPanY, maxPanY)
    }

    fun followCursor(
        panX: Float,
        panY: Float,
        cursorNormX: Double,
        cursorNormY: Double,
        stageW: Float,
        stageH: Float,
        baseRect: VideoRect,
        zoom: Float,
        marginFrac: Float = 0.18f,
    ): Pair<Float, Float> {
        val sw = stageW.coerceAtLeast(1f)
        val sh = stageH.coerceAtLeast(1f)
        val z = zoom.coerceIn(1.0f, MAX_ZOOM)
        val (clampedX, clampedY) = clampPan(panX, panY, sw, sh, baseRect, z)
        if (baseRect.width * z <= sw + 1f && baseRect.height * z <= sh + 1f) {
            return clampedX to clampedY
        }

        val cx = cursorNormX.coerceIn(0.0, 1.0).toFloat()
        val cy = cursorNormY.coerceIn(0.0, 1.0).toFloat()
        val unscaledX = baseRect.left + cx * baseRect.width
        val unscaledY = baseRect.top + cy * baseRect.height
        val screenX = sw * 0.5f + (unscaledX - sw * 0.5f) * z + clampedX
        val screenY = sh * 0.5f + (unscaledY - sh * 0.5f) * z + clampedY

        val safeFrac = marginFrac.coerceIn(0.0f, 0.45f)
        val marginX = sw * safeFrac
        val marginY = sh * safeFrac

        var nextPanX = clampedX
        var nextPanY = clampedY
        if (screenX < marginX) {
            nextPanX += (marginX - screenX)
        } else if (screenX > sw - marginX) {
            nextPanX -= (screenX - (sw - marginX))
        }
        if (screenY < marginY) {
            nextPanY += (marginY - screenY)
        } else if (screenY > sh - marginY) {
            nextPanY -= (screenY - (sh - marginY))
        }

        return clampPan(nextPanX, nextPanY, sw, sh, baseRect, z)
    }

    fun screenToNormalized(
        sx: Float,
        sy: Float,
        panX: Float,
        panY: Float,
        stageW: Float,
        stageH: Float,
        baseRect: VideoRect,
        zoom: Float,
    ): Pair<Double, Double> {
        val sw = stageW.coerceAtLeast(1f)
        val sh = stageH.coerceAtLeast(1f)
        val z = zoom.coerceIn(1.0f, MAX_ZOOM)
        val unscaledX = (sx - panX - sw * 0.5f) / z + sw * 0.5f
        val unscaledY = (sy - panY - sh * 0.5f) / z + sh * 0.5f
        val nx = ((unscaledX - baseRect.left) / baseRect.width.coerceAtLeast(1f))
            .toDouble()
            .coerceIn(0.0, 1.0)
        val ny = ((unscaledY - baseRect.top) / baseRect.height.coerceAtLeast(1f))
            .toDouble()
            .coerceIn(0.0, 1.0)
        return nx to ny
    }
}
