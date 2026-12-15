package com.directdesk.p2p.ui

import android.content.Context
import android.graphics.SurfaceTexture
import android.os.Handler
import android.os.Looper
import android.util.AttributeSet
import android.view.TextureView
import org.webrtc.EglBase
import org.webrtc.EglRenderer
import org.webrtc.GlRectDrawer
import org.webrtc.RendererCommon
import org.webrtc.VideoFrame
import org.webrtc.VideoSink
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class TextureVideoView @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
    defStyleAttr: Int = 0,
) : TextureView(context, attrs, defStyleAttr),
    TextureView.SurfaceTextureListener,
    VideoSink {

    private val eglRenderer = EglRenderer("DirectDeskTexture")
    private val mainHandler = Handler(Looper.getMainLooper())
    private var onVideoSizeChanged: ((Int, Int) -> Unit)? = null

    @Volatile
    private var initialized = false

    @Volatile
    private var videoW = 0

    @Volatile
    private var videoH = 0

    fun init(sharedContext: EglBase.Context, onVideoSize: (Int, Int) -> Unit) {
        if (initialized) return
        initialized = true
        onVideoSizeChanged = onVideoSize
        isOpaque = true
        surfaceTextureListener = this
        eglRenderer.init(sharedContext, EglBase.CONFIG_PLAIN, GlRectDrawer())
        if (isAvailable) {
            surfaceTexture?.let { eglRenderer.createEglSurface(it) }
        }
    }

    fun clearImage() {
        if (!initialized) return
        eglRenderer.clearImage()
    }

    fun resetVideoSize() {
        videoW = 0
        videoH = 0
        clearImage()
        mainHandler.post { requestLayout() }
    }

    fun release() {
        if (!initialized) return
        initialized = false
        onVideoSizeChanged = null
        surfaceTextureListener = null
        eglRenderer.release()
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val maxW = MeasureSpec.getSize(widthMeasureSpec).coerceAtLeast(1)
        val maxH = MeasureSpec.getSize(heightMeasureSpec).coerceAtLeast(1)
        val vw = videoW
        val vh = videoH
        if (vw > 0 && vh > 0) {
            val videoAspect = vw.toFloat() / vh.toFloat()
            val size = RendererCommon.getDisplaySize(
                RendererCommon.ScalingType.SCALE_ASPECT_FIT,
                videoAspect,
                maxW,
                maxH,
            )
            val measuredW = size.x.coerceAtLeast(1)
            val measuredH = size.y.coerceAtLeast(1)
            setMeasuredDimension(measuredW, measuredH)
            if (initialized) {
                eglRenderer.setLayoutAspectRatio(videoAspect)
            }
        } else {
            setMeasuredDimension(maxW, maxH)
        }
    }

    override fun onFrame(frame: VideoFrame) {
        if (!initialized) return
        val rw = frame.rotatedWidth
        val rh = frame.rotatedHeight
        if (rw > 0 && rh > 0 && (rw != videoW || rh != videoH)) {
            videoW = rw
            videoH = rh
            mainHandler.post {
                if (initialized) {
                    requestLayout()
                    onVideoSizeChanged?.invoke(rw, rh)
                }
            }
        }
        eglRenderer.onFrame(frame)
    }

    override fun onSurfaceTextureAvailable(surface: SurfaceTexture, width: Int, height: Int) {
        if (!initialized) return
        eglRenderer.createEglSurface(surface)
    }

    override fun onSurfaceTextureSizeChanged(surface: SurfaceTexture, width: Int, height: Int) {
        // Handled by measured view bounds and EGL surface swapchain
    }

    override fun onSurfaceTextureDestroyed(surface: SurfaceTexture): Boolean {
        val latch = CountDownLatch(1)
        eglRenderer.releaseEglSurface { latch.countDown() }
        try {
            latch.await(500L, TimeUnit.MILLISECONDS)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        return true
    }

    override fun onSurfaceTextureUpdated(surface: SurfaceTexture) {
        // No-op
    }
}
