package com.directdesk.p2p.ui

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.UiModeManager
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.text.InputType
import android.view.Gravity
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.view.ViewConfiguration
import android.view.ViewGroup
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.webrtc.RemoteScreenInfo
import com.directdesk.p2p.webrtc.SessionListener
import com.directdesk.p2p.webrtc.WebRtcSessionManager
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.EglBase
import org.webrtc.RendererCommon
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoTrack
import kotlin.math.abs
import kotlin.math.hypot

class ViewerActivity : AppCompatActivity() {

    private lateinit var configStore: ConfigStore
    private lateinit var lang: String
    private lateinit var eglBase: EglBase
    private var session: WebRtcSessionManager? = null
    private val uiHandler = Handler(Looper.getMainLooper())

    private lateinit var connectForm: LinearLayout
    private lateinit var viewerLayout: FrameLayout
    private lateinit var videoStage: FrameLayout
    private lateinit var renderer: SurfaceViewRenderer
    private lateinit var cursorView: View
    private lateinit var stateLabel: TextView
    private lateinit var toolbarScroll: HorizontalScrollView
    private lateinit var btnShowToolbar: Button
    private lateinit var btnMonitors: Button
    private lateinit var btnQuality: Button
    private lateinit var btnZoomLabel: Button
    private lateinit var btnInputMode: Button

    private var remotePlatform = "windows"
    private var remoteScreens: List<RemoteScreenInfo> = emptyList()
    private var activeScreenIdx = 0
    private var activeQuality = "auto"

    // Video & viewport transform state
    private var videoW = 1920
    private var videoH = 1080
    private var zoomScale = 1.0f
    private var panX = 0f
    private var panY = 0f
    private var landscapeLocked = false

    // Touchpad / virtual cursor state (normalized 0.0 .. 1.0 within remote frame)
    private var touchpadMode = true
    private var cursorNormX = 0.5
    private var cursorNormY = 0.5
    private var isTvDevice = false

    // Gesture tracking
    private lateinit var scaleDetector: ScaleGestureDetector
    private var isScaling = false
    private var activePointerId = MotionEvent.INVALID_POINTER_ID
    private var touchDownX = 0f
    private var touchDownY = 0f
    private var lastTouchX = 0f
    private var lastTouchY = 0f
    private var touchDownAt = 0L
    private var touchMovedDist = 0f
    private var isDraggingLeftBtn = false
    private var lastTapAt = 0L
    private var longPressTriggered = false
    private var longPressRunnable: Runnable? = null

    // Android host gesture tracking
    private var androidDownX = 0.0
    private var androidDownY = 0.0
    private var androidDownTime = 0L

    // D-pad tracking
    private var dpadCenterLongHandled = false
    private var lastBackAt = 0L

    private fun tr(key: String, vararg args: Pair<String, String>): String = I18n.t(lang, key, *args)

    @SuppressLint("ClickableViewAccessibility")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        I18n.ensureLoaded(this)
        configStore = ConfigStore(this)
        lang = I18n.resolveLanguage(configStore.language)
        window.decorView.layoutDirection =
            if (I18n.isRtl(lang)) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        isTvDevice = uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
        eglBase = EglBase.create()

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#0B101B"))
        }

        // --- Connect Form ---
        connectForm = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(32), dp(24), dp(24))
        }
        val title = TextView(this).apply {
            text = tr("androidViewerTitle")
            textSize = 22f
            setTextColor(Color.WHITE)
            setPadding(0, 0, 0, dp(16))
        }
        val codeInput = EditText(this).apply {
            hint = tr("androidViewerCodeHint")
            inputType = InputType.TYPE_CLASS_PHONE
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#64748B"))
        }
        val passInput = EditText(this).apply {
            hint = tr("androidViewerPassHint")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#64748B"))
        }
        stateLabel = TextView(this).apply {
            text = ""
            textSize = 14f
            setTextColor(Color.parseColor("#60A5FA"))
            setPadding(0, dp(8), 0, dp(12))
        }
        val btnConnect = Button(this).apply {
            text = tr("btnConnectP2P")
            setTextColor(Color.WHITE)
            setBackgroundResource(R.drawable.focusable_btn_bg)
            setOnClickListener {
                val clean = E2eeCrypto.normalizeDeviceId(codeInput.text.toString())
                if (!E2eeCrypto.isValidDeviceId(clean)) {
                    Toast.makeText(this@ViewerActivity, tr("toastInvalidCode"), Toast.LENGTH_SHORT).show()
                    return@setOnClickListener
                }
                hideSoftKeyboard(codeInput)
                hideSoftKeyboard(passInput)
                startViewerSession(clean, passInput.text.toString())
            }
        }
        val btnBack = Button(this).apply {
            text = tr("navBack")
            setTextColor(Color.WHITE)
            setBackgroundResource(R.drawable.focusable_btn_bg)
            setOnClickListener { finish() }
        }
        connectForm.addView(title)
        connectForm.addView(codeInput)
        connectForm.addView(passInput)
        connectForm.addView(stateLabel)
        connectForm.addView(
            btnConnect,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) },
        )
        connectForm.addView(btnBack)

        // --- Viewer Layout ---
        viewerLayout = FrameLayout(this).apply {
            visibility = View.GONE
            setBackgroundColor(Color.BLACK)
        }

        videoStage = FrameLayout(this).apply {
            clipChildren = true
            clipToPadding = true
            setBackgroundColor(Color.BLACK)
        }

        renderer = SurfaceViewRenderer(this).apply {
            init(
                eglBase.eglBaseContext,
                object : RendererCommon.RendererEvents {
                    override fun onFirstFrameRendered() {}
                    override fun onFrameResolutionChanged(w: Int, h: Int, rotation: Int) {
                        val effW = if (rotation == 90 || rotation == 270) h else w
                        val effH = if (rotation == 90 || rotation == 270) w else h
                        if (effW > 0 && effH > 0) {
                            uiHandler.post {
                                videoW = effW
                                videoH = effH
                                applyTransformAndCursor()
                            }
                        }
                    }
                },
            )
            setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FIT)
            setEnableHardwareScaler(true)
        }

        cursorView = View(this).apply {
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(Color.argb(220, 59, 130, 246))
                setStroke(dp(2), Color.WHITE)
            }
            visibility = View.GONE
        }

        videoStage.addView(
            renderer,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        videoStage.addView(cursorView, FrameLayout.LayoutParams(dp(16), dp(16)))

        scaleDetector = ScaleGestureDetector(
            this,
            object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
                override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
                    isScaling = true
                    cancelLongPress()
                    return true
                }

                override fun onScale(detector: ScaleGestureDetector): Boolean {
                    val prevZoom = zoomScale
                    val nextZoom = (zoomScale * detector.scaleFactor).coerceIn(1.0f, 5.0f)
                    if (abs(nextZoom - prevZoom) > 0.001f) {
                        val stageW = videoStage.width.coerceAtLeast(1).toFloat()
                        val stageH = videoStage.height.coerceAtLeast(1).toFloat()
                        val focusOffsetX = detector.focusX - stageW / 2f
                        val focusOffsetY = detector.focusY - stageH / 2f
                        val ratio = nextZoom / prevZoom
                        panX = (panX - focusOffsetX) * ratio + focusOffsetX
                        panY = (panY - focusOffsetY) * ratio + focusOffsetY
                        zoomScale = nextZoom
                        applyTransformAndCursor()
                    }
                    return true
                }

                override fun onScaleEnd(detector: ScaleGestureDetector) {
                    isScaling = false
                }
            },
        )

        videoStage.setOnTouchListener { _, ev ->
            handleStageTouch(ev)
        }

        // --- Pro Collapsible Toolbar ---
        val toolbarRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(8), dp(6), dp(8), dp(6))
            background = GradientDrawable().apply {
                setColor(Color.argb(215, 15, 23, 42))
                cornerRadius = dp(12).toFloat()
                setStroke(dp(1), Color.argb(120, 71, 85, 105))
            }
        }

        btnMonitors = makeToolbarButton("🖥 1/1") { showMonitorPickerDialog() }.apply {
            visibility = View.GONE
        }
        btnQuality = makeToolbarButton("720p/Авто") { showQualityPickerDialog() }
        val btnZoomOut = makeToolbarButton("－") { setZoom((zoomScale - 0.5f).coerceAtLeast(1.0f)) }
        btnZoomLabel = makeToolbarButton("100%") { setZoom(1.0f) }
        val btnZoomIn = makeToolbarButton("＋") { setZoom((zoomScale + 0.5f).coerceAtMost(5.0f)) }
        btnInputMode = makeToolbarButton("Тачпад") {
            touchpadMode = !touchpadMode
            updateToolbarLabels()
            applyTransformAndCursor()
        }
        val btnRightClick = makeToolbarButton("ПКМ") {
            if (!remotePlatform.startsWith("android")) {
                session?.sendMouseButton("right", true, cursorNormX, cursorNormY)
                session?.sendMouseButton("right", false, cursorNormX, cursorNormY)
            }
        }
        val btnKeyboard = makeToolbarButton("⌨") { showKeyboardDialog() }
        val btnRotate = makeToolbarButton("🔄") {
            landscapeLocked = !landscapeLocked
            requestedOrientation = if (landscapeLocked) {
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            } else {
                ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            }
        }
        val btnHideBar = makeToolbarButton("▲") { setToolbarVisible(false) }
        val btnDisconnect = makeToolbarButton("✕", "#CCEF4444") {
            session?.close(tr("btnDisconnect"))
            finish()
        }

        listOf(
            btnMonitors,
            btnQuality,
            btnZoomOut,
            btnZoomLabel,
            btnZoomIn,
            btnInputMode,
            btnRightClick,
            btnKeyboard,
            btnRotate,
            btnHideBar,
            btnDisconnect,
        ).forEach { toolbarRow.addView(it) }

        toolbarScroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(toolbarRow)
        }
        val toolbarParams = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.TOP or Gravity.CENTER_HORIZONTAL,
        ).apply { setMargins(dp(8), dp(8), dp(8), 0) }

        btnShowToolbar = Button(this).apply {
            text = "☰"
            textSize = 14f
            setTextColor(Color.WHITE)
            background = GradientDrawable().apply {
                setColor(Color.argb(190, 15, 23, 42))
                cornerRadius = dp(18).toFloat()
                setStroke(dp(1), Color.argb(130, 100, 116, 139))
            }
            setPadding(dp(12), dp(4), dp(12), dp(4))
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            visibility = View.GONE
            setOnClickListener { setToolbarVisible(true) }
        }
        val showBtnParams = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.TOP or Gravity.END,
        ).apply { setMargins(0, dp(10), dp(10), 0) }

        viewerLayout.addView(
            videoStage,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        viewerLayout.addView(toolbarScroll, toolbarParams)
        viewerLayout.addView(btnShowToolbar, showBtnParams)

        root.addView(connectForm)
        root.addView(viewerLayout)
        setContentView(root)
        updateToolbarLabels()
    }

    private fun makeToolbarButton(
        label: String,
        bgHex: String = "#334155",
        onClick: () -> Unit,
    ): Button {
        return Button(this).apply {
            text = label
            textSize = 12f
            isAllCaps = false
            setTextColor(Color.WHITE)
            background = GradientDrawable().apply {
                setColor(Color.parseColor(bgHex))
                cornerRadius = dp(8).toFloat()
            }
            setPadding(dp(10), dp(5), dp(10), dp(5))
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(5) }
            setOnClickListener { onClick() }
        }
    }

    private fun setToolbarVisible(visible: Boolean) {
        toolbarScroll.visibility = if (visible) View.VISIBLE else View.GONE
        btnShowToolbar.visibility = if (visible) View.GONE else View.VISIBLE
        if (visible && isTvDevice) {
            btnQuality.requestFocus()
        }
    }

    private fun updateToolbarLabels() {
        btnZoomLabel.text = "${(zoomScale * 100).toInt()}%"
        btnInputMode.text = if (touchpadMode) "Тачпад" else "Клик"
        btnQuality.text = when (activeQuality) {
            "720p" -> "720p"
            "1080p" -> "1080p"
            "1440p" -> "1440p"
            "original" -> "Оригинал"
            else -> "Авто"
        }
        if (remoteScreens.size >= 2) {
            btnMonitors.visibility = View.VISIBLE
            btnMonitors.text = "🖥 ${activeScreenIdx + 1}/${remoteScreens.size}"
        } else {
            btnMonitors.visibility = View.GONE
        }
    }

    private fun setZoom(next: Float) {
        zoomScale = next.coerceIn(1.0f, 5.0f)
        if (zoomScale <= 1.01f) {
            zoomScale = 1.0f
            panX = 0f
            panY = 0f
        } else {
            panViewportToCursor()
        }
        applyTransformAndCursor()
    }

    /**
     * Returns (left, top, width, height) of the fitted video frame inside videoStage
     * BEFORE zoom/pan transforms.
     */
    private fun baseVideoRect(): FloatArray {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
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
        return floatArrayOf(left, top, drawW, drawH)
    }

    private fun clampPan() {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = baseVideoRect()
        val maxPanX = ((rect[2] * zoomScale - sw) * 0.5f).coerceAtLeast(0f)
        val maxPanY = ((rect[3] * zoomScale - sh) * 0.5f).coerceAtLeast(0f)
        panX = panX.coerceIn(-maxPanX, maxPanX)
        panY = panY.coerceIn(-maxPanY, maxPanY)
    }

    private fun panViewportToCursor() {
        if (zoomScale <= 1.01f) return
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = baseVideoRect()
        val unscaledX = rect[0] + cursorNormX.toFloat() * rect[2]
        val unscaledY = rect[1] + cursorNormY.toFloat() * rect[3]
        val screenX = sw * 0.5f + (unscaledX - sw * 0.5f) * zoomScale + panX
        val screenY = sh * 0.5f + (unscaledY - sh * 0.5f) * zoomScale + panY
        val marginX = sw * 0.18f
        val marginY = sh * 0.18f
        if (screenX < marginX) panX += (marginX - screenX)
        else if (screenX > sw - marginX) panX -= (screenX - (sw - marginX))
        if (screenY < marginY) panY += (marginY - screenY)
        else if (screenY > sh - marginY) panY -= (screenY - (sh - marginY))
        clampPan()
    }

    private fun applyTransformAndCursor() {
        clampPan()
        renderer.pivotX = videoStage.width * 0.5f
        renderer.pivotY = videoStage.height * 0.5f
        renderer.scaleX = zoomScale
        renderer.scaleY = zoomScale
        renderer.translationX = panX
        renderer.translationY = panY

        val showCursor = !remotePlatform.startsWith("android") && (touchpadMode || isTvDevice)
        if (showCursor && videoStage.width > 0 && videoStage.height > 0) {
            val sw = videoStage.width.toFloat()
            val sh = videoStage.height.toFloat()
            val rect = baseVideoRect()
            val unscaledX = rect[0] + cursorNormX.toFloat() * rect[2]
            val unscaledY = rect[1] + cursorNormY.toFloat() * rect[3]
            val screenX = sw * 0.5f + (unscaledX - sw * 0.5f) * zoomScale + panX
            val screenY = sh * 0.5f + (unscaledY - sh * 0.5f) * zoomScale + panY
            cursorView.visibility = View.VISIBLE
            cursorView.translationX = screenX - cursorView.width * 0.5f
            cursorView.translationY = screenY - cursorView.height * 0.5f
        } else {
            cursorView.visibility = View.GONE
        }
        updateToolbarLabels()
    }

    private fun screenToNormalized(sx: Float, sy: Float): Pair<Double, Double> {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = baseVideoRect()
        val unscaledX = (sx - panX - sw * 0.5f) / zoomScale + sw * 0.5f
        val unscaledY = (sy - panY - sh * 0.5f) / zoomScale + sh * 0.5f
        val nx = ((unscaledX - rect[0]) / rect[2].coerceAtLeast(1f)).toDouble().coerceIn(0.0, 1.0)
        val ny = ((unscaledY - rect[1]) / rect[3].coerceAtLeast(1f)).toDouble().coerceIn(0.0, 1.0)
        return nx to ny
    }

    private fun cancelLongPress() {
        longPressRunnable?.let { uiHandler.removeCallbacks(it) }
        longPressRunnable = null
    }

    private fun handleStageTouch(ev: MotionEvent): Boolean {
        scaleDetector.onTouchEvent(ev)
        if (isScaling) return true

        // Android-to-Android touch forwarding (uses zoom/pan-aware coords)
        if (remotePlatform.startsWith("android")) {
            val (nx, ny) = screenToNormalized(ev.x, ev.y)
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    androidDownX = nx
                    androidDownY = ny
                    androidDownTime = System.currentTimeMillis()
                }
                MotionEvent.ACTION_UP -> {
                    val dt = (System.currentTimeMillis() - androidDownTime).coerceIn(50L, 900L)
                    val dist = hypot(nx - androidDownX, ny - androidDownY)
                    val pts = JSONArray().apply {
                        put(JSONObject().apply { put("xNorm", androidDownX); put("yNorm", androidDownY) })
                        if (dist > 0.03) {
                            put(JSONObject().apply { put("xNorm", nx); put("yNorm", ny) })
                        }
                    }
                    session?.sendControl(
                        JSONObject().apply {
                            put("type", "touch_gesture")
                            put("action", if (dist > 0.03) "swipe" else if (dt > 550) "long_press" else "tap")
                            put("points", pts)
                            put("durationMs", dt)
                        },
                    )
                }
            }
            return true
        }

        // Direct touch mode on Desktop host
        if (!touchpadMode) {
            if (ev.pointerCount >= 2) {
                if (ev.actionMasked == MotionEvent.ACTION_MOVE && activePointerId != MotionEvent.INVALID_POINTER_ID) {
                    val idx = ev.findPointerIndex(activePointerId)
                    if (idx >= 0) {
                        panX += ev.getX(idx) - lastTouchX
                        panY += ev.getY(idx) - lastTouchY
                        lastTouchX = ev.getX(idx)
                        lastTouchY = ev.getY(idx)
                        applyTransformAndCursor()
                    }
                }
                return true
            }
            val (nx, ny) = screenToNormalized(ev.x, ev.y)
            cursorNormX = nx
            cursorNormY = ny
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    activePointerId = ev.getPointerId(0)
                    lastTouchX = ev.x
                    lastTouchY = ev.y
                    session?.sendMouseButton("left", true, nx, ny)
                }
                MotionEvent.ACTION_MOVE -> {
                    session?.sendMouseMove(nx, ny)
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    session?.sendMouseButton("left", false, nx, ny)
                    activePointerId = MotionEvent.INVALID_POINTER_ID
                }
            }
            return true
        }

        // Touchpad + Smart Follow mode on Desktop host
        val touchSlop = ViewConfiguration.get(this).scaledTouchSlop.toFloat()
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                activePointerId = ev.getPointerId(0)
                touchDownX = ev.x
                touchDownY = ev.y
                lastTouchX = ev.x
                lastTouchY = ev.y
                touchDownAt = System.currentTimeMillis()
                touchMovedDist = 0f
                longPressTriggered = false

                val now = System.currentTimeMillis()
                if (now - lastTapAt < 260L) {
                    // Double-tap-and-hold starts left mouse drag
                    isDraggingLeftBtn = true
                    session?.sendMouseButton("left", true, cursorNormX, cursorNormY)
                } else {
                    cancelLongPress()
                    val r = Runnable {
                        if (!longPressTriggered && touchMovedDist < touchSlop && !isDraggingLeftBtn) {
                            longPressTriggered = true
                            session?.sendMouseButton("right", true, cursorNormX, cursorNormY)
                            session?.sendMouseButton("right", false, cursorNormX, cursorNormY)
                        }
                    }
                    longPressRunnable = r
                    uiHandler.postDelayed(r, 480L)
                }
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                cancelLongPress()
                if (isDraggingLeftBtn) {
                    isDraggingLeftBtn = false
                    session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
                }
            }

            MotionEvent.ACTION_MOVE -> {
                val idx = ev.findPointerIndex(activePointerId)
                if (idx < 0) return true
                val curX = ev.getX(idx)
                val curY = ev.getY(idx)
                val dx = curX - lastTouchX
                val dy = curY - lastTouchY
                lastTouchX = curX
                lastTouchY = curY
                touchMovedDist += hypot(dx, dy)
                if (touchMovedDist > touchSlop) {
                    cancelLongPress()
                }

                if (ev.pointerCount >= 2) {
                    // Two-finger drag pans when zoomed, or scrolls wheel
                    if (zoomScale > 1.01f) {
                        panX += dx
                        panY += dy
                        applyTransformAndCursor()
                    } else if (abs(dy) > 1.5f) {
                        session?.sendMouseWheel(0.0, (dy * 0.6).toDouble())
                    }
                    return true
                }

                val rect = baseVideoRect()
                val speed = 1.35 / zoomScale.toDouble()
                cursorNormX = (cursorNormX + (dx / rect[2].coerceAtLeast(1f)) * speed).coerceIn(0.0, 1.0)
                cursorNormY = (cursorNormY + (dy / rect[3].coerceAtLeast(1f)) * speed).coerceIn(0.0, 1.0)
                session?.sendMouseMove(cursorNormX, cursorNormY)
                panViewportToCursor()
                applyTransformAndCursor()
            }

            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                cancelLongPress()
                val dt = System.currentTimeMillis() - touchDownAt
                if (isDraggingLeftBtn) {
                    isDraggingLeftBtn = false
                    session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
                } else if (!longPressTriggered && touchMovedDist < touchSlop && dt < 280L) {
                    lastTapAt = System.currentTimeMillis()
                    session?.sendMouseButton("left", true, cursorNormX, cursorNormY)
                    session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
                }
                activePointerId = MotionEvent.INVALID_POINTER_ID
            }
        }
        return true
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (viewerLayout.visibility == View.VISIBLE && !remotePlatform.startsWith("android")) {
            val code = event.keyCode
            // When toolbar is focused, let D-pad navigate toolbar normally; MENU toggles toolbar
            if (code == KeyEvent.KEYCODE_MENU && event.action == KeyEvent.ACTION_DOWN) {
                setToolbarVisible(toolbarScroll.visibility != View.VISIBLE)
                return true
            }
            if (code == KeyEvent.KEYCODE_BACK && event.action == KeyEvent.ACTION_DOWN) {
                if (toolbarScroll.visibility == View.VISIBLE && isTvDevice) {
                    setToolbarVisible(false)
                    return true
                }
                val now = System.currentTimeMillis()
                if (now - lastBackAt < 1500L) {
                    session?.close(tr("btnDisconnect"))
                    finish()
                    return true
                }
                lastBackAt = now
                session?.sendKeyEvent("Escape", "Escape", true)
                session?.sendKeyEvent("Escape", "Escape", false)
                Toast.makeText(this, "Нажмите Назад ещё раз для выхода", Toast.LENGTH_SHORT).show()
                return true
            }

            // Virtual D-pad mouse on Android TV when toolbar is hidden
            if (toolbarScroll.visibility != View.VISIBLE && isTvDevice) {
                val step = (0.012 + (event.repeatCount.coerceAtMost(12) * 0.004)) / zoomScale
                when (code) {
                    KeyEvent.KEYCODE_DPAD_LEFT,
                    KeyEvent.KEYCODE_DPAD_RIGHT,
                    KeyEvent.KEYCODE_DPAD_UP,
                    KeyEvent.KEYCODE_DPAD_DOWN -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            when (code) {
                                KeyEvent.KEYCODE_DPAD_LEFT -> cursorNormX = (cursorNormX - step).coerceIn(0.0, 1.0)
                                KeyEvent.KEYCODE_DPAD_RIGHT -> cursorNormX = (cursorNormX + step).coerceIn(0.0, 1.0)
                                KeyEvent.KEYCODE_DPAD_UP -> cursorNormY = (cursorNormY - step).coerceIn(0.0, 1.0)
                                KeyEvent.KEYCODE_DPAD_DOWN -> cursorNormY = (cursorNormY + step).coerceIn(0.0, 1.0)
                            }
                            session?.sendMouseMove(cursorNormX, cursorNormY)
                            panViewportToCursor()
                            applyTransformAndCursor()
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_DPAD_CENTER, KeyEvent.KEYCODE_ENTER -> {
                        if (event.action == KeyEvent.ACTION_DOWN) {
                            if (event.repeatCount == 0) {
                                dpadCenterLongHandled = false
                            } else if (event.repeatCount >= 8 && !dpadCenterLongHandled) {
                                dpadCenterLongHandled = true
                                session?.sendMouseButton("right", true, cursorNormX, cursorNormY)
                                session?.sendMouseButton("right", false, cursorNormX, cursorNormY)
                            }
                        } else if (event.action == KeyEvent.ACTION_UP) {
                            if (!dpadCenterLongHandled) {
                                session?.sendMouseButton("left", true, cursorNormX, cursorNormY)
                                session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
                            }
                        }
                        return true
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    private fun showMonitorPickerDialog() {
        if (remoteScreens.isEmpty()) return
        val names = remoteScreens.mapIndexed { idx, s ->
            "${idx + 1}. ${s.name} (${s.width}×${s.height})"
        }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle("Мониторы")
            .setSingleChoiceItems(names, activeScreenIdx) { dlg, which ->
                activeScreenIdx = which
                session?.sendSelectScreen(remoteScreens[which].id)
                updateToolbarLabels()
                dlg.dismiss()
            }
            .setNegativeButton(tr("btnCancel"), null)
            .show()
    }

    private fun showQualityPickerDialog() {
        val keys = arrayOf("auto", "720p", "1080p", "1440p", "original")
        val labels = arrayOf("Авто", "720p", "1080p", "1440p", "Оригинал")
        val curIdx = keys.indexOf(activeQuality).coerceAtLeast(0)
        AlertDialog.Builder(this)
            .setTitle("Качество потока")
            .setSingleChoiceItems(labels, curIdx) { dlg, which ->
                activeQuality = keys[which]
                session?.sendStreamConfig(activeQuality, 60)
                updateToolbarLabels()
                dlg.dismiss()
            }
            .setNegativeButton(tr("btnCancel"), null)
            .show()
    }

    private fun showKeyboardDialog() {
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18), dp(12), dp(18), dp(8))
        }
        val input = EditText(this).apply {
            hint = "Введите текст для отправки..."
            inputType = InputType.TYPE_CLASS_TEXT
        }
        val quickRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, dp(10), 0, 0)
        }
        fun addQuickKey(label: String, action: () -> Unit) {
            quickRow.addView(
                Button(this).apply {
                    text = label
                    textSize = 11f
                    isAllCaps = false
                    minWidth = 0
                    minimumWidth = 0
                    setPadding(dp(8), dp(4), dp(8), dp(4))
                    setOnClickListener { action() }
                },
            )
        }
        addQuickKey("Enter") {
            session?.sendKeyEvent("Enter", "Enter", true)
            session?.sendKeyEvent("Enter", "Enter", false)
        }
        addQuickKey("⌫") {
            session?.sendKeyEvent("Backspace", "Backspace", true)
            session?.sendKeyEvent("Backspace", "Backspace", false)
        }
        addQuickKey("Esc") {
            session?.sendKeyEvent("Escape", "Escape", true)
            session?.sendKeyEvent("Escape", "Escape", false)
        }
        addQuickKey("Tab") {
            session?.sendKeyEvent("Tab", "Tab", true)
            session?.sendKeyEvent("Tab", "Tab", false)
        }
        addQuickKey("Win") {
            session?.sendKeyEvent("MetaLeft", "Meta", true, meta = true)
            session?.sendKeyEvent("MetaLeft", "Meta", false, meta = false)
        }
        addQuickKey("Ctrl+C") {
            session?.sendKeyEvent("KeyC", "c", true, ctrl = true)
            session?.sendKeyEvent("KeyC", "c", false, ctrl = false)
        }
        addQuickKey("Ctrl+V") {
            session?.sendKeyEvent("KeyV", "v", true, ctrl = true)
            session?.sendKeyEvent("KeyV", "v", false, ctrl = false)
        }

        val quickScroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(quickRow)
        }
        container.addView(input)
        container.addView(quickScroll)

        AlertDialog.Builder(this)
            .setTitle("Клавиатура")
            .setView(container)
            .setPositiveButton("Отправить") { _, _ ->
                val txt = input.text?.toString() ?: ""
                if (txt.isNotEmpty()) {
                    session?.sendTextInput(txt)
                }
                hideSoftKeyboard(input)
            }
            .setNegativeButton(tr("btnCancel")) { _, _ ->
                hideSoftKeyboard(input)
            }
            .show()
    }

    private fun hideSoftKeyboard(view: View?) {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        val target = view ?: currentFocus ?: window.decorView
        imm.hideSoftInputFromWindow(target.windowToken, 0)
    }

    private fun startViewerSession(targetId: String, password: String) {
        session?.close()
        val mgr = WebRtcSessionManager(
            context = this,
            role = "client",
            configStore = configStore,
            eglBase = eglBase,
            listener = object : SessionListener {
                override fun onStateChanged(state: String) {
                    runOnUiThread { stateLabel.text = state }
                }

                override fun onAuthenticated(
                    platform: String,
                    peerName: String,
                    screens: List<RemoteScreenInfo>,
                ) {
                    remotePlatform = platform
                    remoteScreens = screens
                    activeScreenIdx = screens.indexOfFirst { it.primary }.coerceAtLeast(0)
                    runOnUiThread {
                        hideSoftKeyboard(currentFocus)
                        connectForm.visibility = View.GONE
                        viewerLayout.visibility = View.VISIBLE
                        updateToolbarLabels()
                        applyTransformAndCursor()
                        Toast.makeText(
                            this@ViewerActivity,
                            tr("androidViewerConnected", "name" to peerName),
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }

                override fun onAuthFailed(reason: String) {
                    runOnUiThread {
                        stateLabel.text = reason
                        Toast.makeText(this@ViewerActivity, reason, Toast.LENGTH_LONG).show()
                    }
                }

                override fun onRemoteVideoTrack(track: VideoTrack) {
                    runOnUiThread {
                        track.addSink(renderer)
                    }
                }

                override fun onClosed(reason: String?) {
                    runOnUiThread {
                        if (!reason.isNullOrBlank()) {
                            Toast.makeText(this@ViewerActivity, reason, Toast.LENGTH_SHORT).show()
                        }
                        viewerLayout.visibility = View.GONE
                        connectForm.visibility = View.VISIBLE
                    }
                }
            },
        )
        session = mgr
        mgr.startClient(targetId, password)
    }

    override fun onDestroy() {
        cancelLongPress()
        session?.close()
        renderer.release()
        eglBase.release()
        super.onDestroy()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}
