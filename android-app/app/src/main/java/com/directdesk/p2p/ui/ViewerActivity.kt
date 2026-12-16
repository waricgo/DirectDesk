package com.directdesk.p2p.ui

import android.annotation.SuppressLint
import android.app.AlertDialog
import android.app.UiModeManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.text.InputType
import android.text.TextUtils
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
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.diag.DiagLog
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.webrtc.FileTransferNotifier
import com.directdesk.p2p.webrtc.ReceivedFile
import com.directdesk.p2p.webrtc.RemoteScreenInfo
import com.directdesk.p2p.webrtc.SessionListener
import com.directdesk.p2p.webrtc.WebRtcSessionManager
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.EglBase
import org.webrtc.VideoTrack
import java.io.File
import java.util.concurrent.Executors
import kotlin.math.abs
import kotlin.math.hypot

class ViewerActivity : AppCompatActivity() {

    enum class InputMode {
        TOUCHPAD,
        DIRECT_TOUCH,
        HAND_PAN,
    }

    private lateinit var configStore: ConfigStore
    private lateinit var lang: String
    private lateinit var eglBase: EglBase
    private var session: WebRtcSessionManager? = null
    private val uiHandler = Handler(Looper.getMainLooper())
    private val fileIoExecutor = Executors.newSingleThreadExecutor()
    private val diagExecutor = Executors.newSingleThreadExecutor()

    private lateinit var connectScroll: ScrollView
    private lateinit var connectForm: LinearLayout
    private lateinit var codeInput: EditText
    private lateinit var labelInput: EditText
    private lateinit var passInput: EditText
    private lateinit var btnPreQuality: Button
    private lateinit var recentContainer: LinearLayout

    private lateinit var viewerLayout: FrameLayout
    private lateinit var videoStage: FrameLayout
    private lateinit var renderer: TextureVideoView
    private lateinit var cursorView: View
    private lateinit var stateLabel: TextView
    private lateinit var toolbarScroll: HorizontalScrollView
    private lateinit var androidNavBar: LinearLayout
    private lateinit var btnShowToolbar: Button
    private lateinit var btnMonitors: Button
    private lateinit var btnQuality: Button
    private lateinit var btnViewportMode: Button
    private lateinit var btnZoomLabel: Button
    private lateinit var btnInputMode: Button
    private lateinit var btnCursorFollow: Button
    private lateinit var btnRightClick: Button
    private lateinit var btnMiddleClick: Button
    private lateinit var btnMute: Button

    private var remotePlatform = "windows"
    private var remoteScreens: List<RemoteScreenInfo> = emptyList()
    private var activeScreenIdx = 0
    private var activeQuality = "auto"
    private var pendingContactLabel = ""

    // Video & viewport transform state
    private var videoW = 1920
    private var videoH = 1080
    private var viewportMode = AndroidViewportMode.FIT
    private var zoomScale = 1.0f
    private var panX = 0f
    private var panY = 0f
    private var landscapeLocked = false
    private var audioMuted = false

    // Input & cursor state (normalized 0.0 .. 1.0 within remote frame)
    private var inputMode = InputMode.TOUCHPAD
    private var cursorFollow = true
    private var cursorNormX = 0.5
    private var cursorNormY = 0.5
    private var isTvDevice = false

    // Gesture tracking
    private lateinit var scaleDetector: ScaleGestureDetector
    private var isScaling = false
    private var ignoreUntilNextDown = false
    private var prevFocusX = 0f
    private var prevFocusY = 0f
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

    private val filePickerLauncher =
        registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri: Uri? ->
            if (uri == null) return@registerForActivityResult
            fileIoExecutor.execute {
                try {
                    val fileName = resolveFileName(uri)
                    val bytes = contentResolver.openInputStream(uri)?.use { it.readBytes() }
                    if (bytes == null || bytes.isEmpty()) return@execute
                    session?.sendFile(fileName, bytes)
                } catch (_: Exception) {
                }
            }
        }

    private fun resolveFileName(uri: Uri): String {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            val idx = c.getColumnIndex(OpenableColumns.DISPLAY_NAME)
            if (idx >= 0 && c.moveToFirst()) {
                val n = c.getString(idx)
                if (!n.isNullOrBlank()) return n
            }
        }
        return uri.lastPathSegment?.substringAfterLast('/')?.takeIf { it.isNotBlank() } ?: "file.bin"
    }

    @SuppressLint("ClickableViewAccessibility")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        DiagLog.init(applicationContext)
        I18n.ensureLoaded(this)
        configStore = ConfigStore(this)
        lang = I18n.resolveLanguage(configStore.language)
        activeQuality = configStore.loadDefaultQuality()
        cursorFollow = configStore.loadCursorFollow()
        window.decorView.layoutDirection =
            if (I18n.isRtl(lang)) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR
        val uiMode = getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        isTvDevice = uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
        eglBase = EglBase.create()

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#0B101B"))
        }

        // --- Connect Form ---
        connectScroll = ScrollView(this).apply {
            isFillViewport = true
        }
        connectForm = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(28), dp(24), dp(24))
        }
        connectScroll.addView(connectForm)

        val title = TextView(this).apply {
            text = tr("androidViewerTitle")
            textSize = 22f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.WHITE)
            setPadding(0, 0, 0, dp(14))
        }

        val codeRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        codeInput = EditText(this).apply {
            hint = tr("androidViewerCodeHint")
            inputType = InputType.TYPE_CLASS_PHONE
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#64748B"))
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(8)
            }
        }
        val btnPasteCode = Button(this).apply {
            text = "📋"
            textSize = 15f
            setTextColor(Color.WHITE)
            setBackgroundResource(R.drawable.focusable_btn_bg)
            minWidth = 0
            minimumWidth = 0
            setPadding(dp(12), dp(8), dp(12), dp(8))
            setOnClickListener {
                val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                val clip = cm?.primaryClip
                val raw = if (clip != null && clip.itemCount > 0) {
                    clip.getItemAt(0).coerceToText(this@ViewerActivity)?.toString().orEmpty()
                } else {
                    ""
                }
                val norm = E2eeCrypto.normalizeDeviceId(raw)
                if (norm.isNotEmpty()) {
                    codeInput.setText(E2eeCrypto.formatDeviceId(norm))
                }
            }
        }
        codeRow.addView(codeInput)
        codeRow.addView(btnPasteCode)

        labelInput = EditText(this).apply {
            hint = tr("contactLabelPlaceholder")
            inputType = InputType.TYPE_CLASS_TEXT
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#64748B"))
        }
        passInput = EditText(this).apply {
            hint = tr("androidViewerPassHint")
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#64748B"))
        }

        val preQualityRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(8), 0, dp(4))
        }
        preQualityRow.addView(
            TextView(this).apply {
                text = "${tr("titleStreamQuality")}: "
                textSize = 14f
                setTextColor(Color.parseColor("#CBD5E1"))
            },
        )
        btnPreQuality = makeToolbarButton(qualityLabel(activeQuality)) {
            showQualityPickerDialog()
        }
        preQualityRow.addView(btnPreQuality)

        stateLabel = TextView(this).apply {
            text = ""
            textSize = 14f
            setTextColor(Color.parseColor("#60A5FA"))
            setPadding(0, dp(8), 0, dp(10))
        }
        val btnConnect = Button(this).apply {
            text = tr("btnConnectP2P")
            isAllCaps = false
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
                hideSoftKeyboard(labelInput)
                startViewerSession(clean, passInput.text.toString(), labelInput.text.toString().trim())
            }
        }
        val btnBack = Button(this).apply {
            text = tr("navBack")
            isAllCaps = false
            setTextColor(Color.WHITE)
            setBackgroundResource(R.drawable.focusable_btn_bg)
            isFocusable = true
            isFocusableInTouchMode = false
            setOnClickListener { finish() }
        }
        val btnConnectSessionLog = Button(this).apply {
            text = "📄 ${tr("btnSessionLog")}"
            isAllCaps = false
            setTextColor(Color.WHITE)
            setBackgroundResource(R.drawable.focusable_btn_bg)
            isFocusable = true
            isFocusableInTouchMode = false
            setOnClickListener { showSessionLogDialog() }
        }

        val recentHeader = TextView(this).apply {
            text = tr("recentDevices")
            textSize = 16f
            setTypeface(null, Typeface.BOLD)
            setTextColor(Color.parseColor("#E2E8F0"))
            setPadding(0, dp(20), 0, dp(8))
        }
        recentContainer = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
        }

        connectForm.addView(title)
        connectForm.addView(codeRow)
        connectForm.addView(labelInput)
        connectForm.addView(passInput)
        connectForm.addView(preQualityRow)
        connectForm.addView(stateLabel)
        connectForm.addView(
            btnConnect,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) },
        )
        connectForm.addView(
            btnConnectSessionLog,
            LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(10) },
        )
        connectForm.addView(btnBack)
        connectForm.addView(recentHeader)
        connectForm.addView(recentContainer)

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

        renderer = TextureVideoView(this).apply {
            init(eglBase.eglBaseContext) { rw, rh ->
                videoW = rw
                videoH = rh
                if (viewportMode != AndroidViewportMode.FIT && videoStage.width > 0 && videoStage.height > 0) {
                    zoomScale = ViewerViewportMath.computeModeZoom(
                        viewportMode,
                        videoStage.width.toFloat(),
                        videoStage.height.toFloat(),
                        videoW,
                        videoH,
                    )
                }
                applyTransformAndCursor()
            }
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
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
                Gravity.CENTER,
            ),
        )
        videoStage.addView(cursorView, FrameLayout.LayoutParams(dp(16), dp(16)))

        videoStage.addOnLayoutChangeListener { _, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
            val newW = right - left
            val newH = bottom - top
            val oldW = oldRight - oldLeft
            val oldH = oldBottom - oldTop
            if (newW > 0 && newH > 0 && (newW != oldW || newH != oldH)) {
                if (viewportMode != AndroidViewportMode.FIT) {
                    zoomScale = ViewerViewportMath.computeModeZoom(
                        viewportMode,
                        newW.toFloat(),
                        newH.toFloat(),
                        videoW,
                        videoH,
                    )
                }
                applyTransformAndCursor()
            }
        }

        renderer.addOnLayoutChangeListener { _, l, t, r, b, ol, ot, or, ob ->
            if ((r - l) != (or - ol) || (b - t) != (ob - ot)) {
                applyTransformAndCursor()
            }
        }

        scaleDetector = ScaleGestureDetector(
            this,
            object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
                override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
                    isScaling = true
                    ignoreUntilNextDown = true
                    cancelLongPress()
                    releaseHeldDragOrTouch()
                    prevFocusX = detector.focusX
                    prevFocusY = detector.focusY
                    return true
                }

                override fun onScale(detector: ScaleGestureDetector): Boolean {
                    val stageW = videoStage.width.coerceAtLeast(1).toFloat()
                    val stageH = videoStage.height.coerceAtLeast(1).toFloat()
                    val dfx = detector.focusX - prevFocusX
                    val dfy = detector.focusY - prevFocusY
                    prevFocusX = detector.focusX
                    prevFocusY = detector.focusY

                    val prevZoom = zoomScale
                    val nextZoom = (zoomScale * detector.scaleFactor).coerceIn(1.0f, ViewerViewportMath.MAX_ZOOM)
                    val zoomChanged = abs(nextZoom - prevZoom) > 0.001f

                    // Always allow 2-finger pan via focus delta even when pinch scale delta is ~0
                    panX += dfx
                    panY += dfy

                    if (zoomChanged) {
                        val focusOffsetX = detector.focusX - stageW * 0.5f
                        val focusOffsetY = detector.focusY - stageH * 0.5f
                        val ratio = nextZoom / prevZoom
                        panX = (panX - focusOffsetX) * ratio + focusOffsetX
                        panY = (panY - focusOffsetY) * ratio + focusOffsetY
                        zoomScale = nextZoom
                    } else if (!isStageScrollable() && !remotePlatform.startsWith("android") && abs(dfy) > 1.5f) {
                        // Two-finger vertical drag when unzoomed sends mouse wheel
                        session?.sendMouseWheel(0.0, (dfy * 0.6).toDouble())
                    }

                    // Suppress followCursor during active 2-finger pinch/pan
                    applyTransformAndCursor()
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
                setColor(Color.argb(220, 15, 23, 42))
                cornerRadius = dp(12).toFloat()
                setStroke(dp(1), Color.argb(120, 71, 85, 105))
            }
        }

        btnMonitors = makeToolbarButton("🖥 1/1") { showMonitorPickerDialog() }.apply {
            visibility = View.GONE
        }
        btnQuality = makeToolbarButton(qualityLabel(activeQuality)) { showQualityPickerDialog() }
        btnViewportMode = makeToolbarButton(tr("viewFit")) { cycleViewportMode() }
        val btnZoomOut = makeToolbarButton("－") { setZoom((zoomScale - 0.5f).coerceAtLeast(1.0f)) }
        btnZoomLabel = makeToolbarButton("100%") { applyViewportMode(AndroidViewportMode.FIT) }
        val btnZoomIn = makeToolbarButton("＋") {
            setZoom((zoomScale + 0.5f).coerceAtMost(ViewerViewportMath.MAX_ZOOM))
        }
        btnInputMode = makeToolbarButton(tr("modeTouchpad")) { cycleInputMode() }
        btnCursorFollow = makeToolbarButton("🎯 ${tr("btnCursorFollow")}") {
            cursorFollow = !cursorFollow
            configStore.saveCursorFollow(cursorFollow)
            if (cursorFollow) {
                panViewportToCursor()
            }
            applyTransformAndCursor()
        }
        btnRightClick = makeToolbarButton(tr("btnRightClickShort")) {
            if (!remotePlatform.startsWith("android")) {
                session?.sendMouseButton("right", true, cursorNormX, cursorNormY)
                session?.sendMouseButton("right", false, cursorNormX, cursorNormY)
            }
        }
        btnMiddleClick = makeToolbarButton(tr("btnMiddleClickShort")) {
            if (!remotePlatform.startsWith("android")) {
                session?.sendMouseButton("middle", true, cursorNormX, cursorNormY)
                session?.sendMouseButton("middle", false, cursorNormX, cursorNormY)
            }
        }
        btnMute = makeToolbarButton("🔊") {
            audioMuted = !audioMuted
            session?.setAudioMuted(audioMuted)
            updateToolbarLabels()
        }
        val btnClipboard = makeToolbarButton("📋") { sendClipboardToRemote() }
        val btnSendFile = makeToolbarButton("📎") {
            filePickerLauncher.launch(arrayOf("*/*"))
        }
        val btnKeyboard = makeToolbarButton("⌨ ${tr("btnKeyboard")}") { showKeyboardDialog() }
        val btnRotate = makeToolbarButton("🔄 ${tr("btnRotateScreen")}") {
            landscapeLocked = !landscapeLocked
            requestedOrientation = if (landscapeLocked) {
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            } else {
                ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            }
        }
        val btnSessionLog = makeToolbarButton("📄 ${tr("btnSessionLog")}") {
            showSessionLogDialog()
        }
        val btnHideBar = makeToolbarButton("▲") { setToolbarVisible(false) }
        val btnDisconnect = makeToolbarButton("✕", "#CCEF4444") {
            session?.close(tr("btnDisconnect"))
            finish()
        }

        listOf(
            btnMonitors,
            btnQuality,
            btnViewportMode,
            btnZoomOut,
            btnZoomLabel,
            btnZoomIn,
            btnInputMode,
            btnCursorFollow,
            btnRightClick,
            btnMiddleClick,
            btnMute,
            btnClipboard,
            btnSendFile,
            btnKeyboard,
            btnRotate,
            btnSessionLog,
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

        // --- Android / TV Remote Bar (shown when controlling Android/TV hosts) ---
        androidNavBar = buildAndroidNavBar()
        val navBarParams = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL,
        ).apply { setMargins(dp(8), 0, dp(8), dp(8)) }

        viewerLayout.addView(
            videoStage,
            FrameLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT,
            ),
        )
        viewerLayout.addView(toolbarScroll, toolbarParams)
        viewerLayout.addView(btnShowToolbar, showBtnParams)
        viewerLayout.addView(androidNavBar, navBarParams)

        root.addView(connectScroll)
        root.addView(viewerLayout)
        setContentView(root)

        refreshRecentDevicesList()
        updateToolbarLabels()
    }

    private fun buildAndroidNavBar(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            visibility = View.GONE
            setPadding(dp(8), dp(6), dp(8), dp(6))
            background = GradientDrawable().apply {
                setColor(Color.argb(225, 15, 23, 42))
                cornerRadius = dp(12).toFloat()
                setStroke(dp(1), Color.argb(120, 71, 85, 105))
            }
        }
        val btnRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        fun addNav(label: String, action: String) {
            btnRow.addView(makeToolbarButton(label) { session?.sendAndroidNav(action) })
        }
        addNav(tr("navBack"), "BACK")
        addNav(tr("navHome"), "HOME")
        addNav(tr("navRecents"), "RECENTS")
        addNav(tr("navNotifications"), "NOTIFICATIONS")
        addNav("◀", "DPAD_LEFT")
        addNav("▲", "DPAD_UP")
        addNav("OK", "DPAD_CENTER")
        addNav("▼", "DPAD_DOWN")
        addNav("▶", "DPAD_RIGHT")
        btnRow.addView(
            makeToolbarButton("⌫") {
                session?.sendKeyEvent("Backspace", "Backspace", true)
                session?.sendKeyEvent("Backspace", "Backspace", false)
            },
        )
        addNav("Vol-", "VOL_DOWN")
        addNav("Vol+", "VOL_UP")

        val navScroll = HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            addView(btnRow)
        }
        val textRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(0, dp(4), 0, 0)
        }
        val navTextInput = EditText(this).apply {
            hint = tr("androidTextPlaceholder")
            textSize = 13f
            setTextColor(Color.WHITE)
            setHintTextColor(Color.parseColor("#94A3B8"))
            inputType = InputType.TYPE_CLASS_TEXT
            layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                marginEnd = dp(6)
            }
        }
        val btnNavSend = makeToolbarButton(tr("btnSend"), "#2563EB") {
            val txt = navTextInput.text?.toString() ?: ""
            if (txt.isNotEmpty()) {
                session?.sendTextInput(txt)
                navTextInput.setText("")
            }
            hideSoftKeyboard(navTextInput)
        }
        textRow.addView(navTextInput)
        textRow.addView(btnNavSend)

        bar.addView(navScroll)
        bar.addView(textRow)
        return bar
    }

    private fun refreshRecentDevicesList() {
        recentContainer.removeAllViews()
        val list = configStore.loadRecentDevices()
        if (list.isEmpty()) {
            recentContainer.addView(
                TextView(this).apply {
                    text = tr("recentEmpty")
                    textSize = 13f
                    setTextColor(Color.parseColor("#64748B"))
                    setPadding(0, dp(4), 0, dp(8))
                },
            )
            return
        }
        for (dev in list) {
            val row = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER_VERTICAL
                setPadding(dp(12), dp(10), dp(12), dp(10))
                setBackgroundResource(R.drawable.focusable_card_bg)
                layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                ).apply { bottomMargin = dp(8) }
            }
            val infoCol = LinearLayout(this).apply {
                orientation = LinearLayout.VERTICAL
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f).apply {
                    marginEnd = dp(8)
                }
            }
            val titleTxt = dev.label.ifBlank { E2eeCrypto.formatDeviceId(dev.id) }
            val subTxt = buildString {
                append(E2eeCrypto.formatDeviceId(dev.id))
                if (dev.platform.isNotBlank()) {
                    append(" • ")
                    append(dev.platform)
                }
            }
            infoCol.addView(
                TextView(this).apply {
                    text = titleTxt
                    textSize = 15f
                    setTypeface(null, Typeface.BOLD)
                    setTextColor(Color.WHITE)
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                },
            )
            infoCol.addView(
                TextView(this).apply {
                    text = subTxt
                    textSize = 12f
                    setTextColor(Color.parseColor("#94A3B8"))
                    maxLines = 1
                    ellipsize = TextUtils.TruncateAt.END
                },
            )
            val btnEnter = makeToolbarButton(tr("btnEnter"), "#2563EB") {
                codeInput.setText(E2eeCrypto.formatDeviceId(dev.id))
                labelInput.setText(dev.label)
                hideSoftKeyboard(codeInput)
                hideSoftKeyboard(passInput)
                hideSoftKeyboard(labelInput)
                startViewerSession(dev.id, passInput.text.toString(), dev.label)
            }
            val btnDel = makeToolbarButton("✕", "#B91C1C") {
                configStore.removeRecentDevice(dev.id)
                refreshRecentDevicesList()
            }
            row.addView(infoCol)
            row.addView(btnEnter)
            row.addView(btnDel)
            recentContainer.addView(row)
        }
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
            val defaultBg = GradientDrawable().apply {
                setColor(Color.parseColor(bgHex))
                cornerRadius = dp(8).toFloat()
            }
            tag = defaultBg
            background = StateListDrawable().apply {
                addState(
                    intArrayOf(android.R.attr.state_focused),
                    GradientDrawable().apply {
                        setColor(Color.parseColor("#2563EB"))
                        cornerRadius = dp(8).toFloat()
                        setStroke(dp(2), Color.parseColor("#93C5FD"))
                    },
                )
                addState(
                    intArrayOf(android.R.attr.state_pressed),
                    GradientDrawable().apply {
                        setColor(Color.parseColor("#1D4ED8"))
                        cornerRadius = dp(8).toFloat()
                    },
                )
                addState(intArrayOf(), defaultBg)
            }
            setPadding(dp(10), dp(5), dp(10), dp(5))
            minWidth = 0
            minimumWidth = 0
            minHeight = 0
            minimumHeight = 0
            isFocusable = true
            isFocusableInTouchMode = false
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { marginEnd = dp(5) }
            setOnClickListener { onClick() }
        }
    }

    private fun qualityLabel(preset: String): String = when (preset) {
        "720p" -> "720p"
        "1080p" -> "1080p"
        "1440p" -> "1440p"
        "original" -> tr("resPresetOriginal")
        else -> tr("resPresetAuto")
    }

    private fun setToolbarVisible(visible: Boolean) {
        toolbarScroll.visibility = if (visible) View.VISIBLE else View.GONE
        btnShowToolbar.visibility = if (visible) View.GONE else View.VISIBLE
        androidNavBar.visibility = if (visible && remotePlatform.startsWith("android")) {
            View.VISIBLE
        } else {
            View.GONE
        }
        if (visible && isTvDevice) {
            btnQuality.requestFocus()
        }
    }

    private fun updateToolbarLabels() {
        btnZoomLabel.text = "${(zoomScale * 100).toInt()}%"
        val qText = qualityLabel(activeQuality)
        btnQuality.text = qText
        if (::btnPreQuality.isInitialized) {
            btnPreQuality.text = qText
        }
        btnViewportMode.text = when (viewportMode) {
            AndroidViewportMode.FIT -> tr("viewFit")
            AndroidViewportMode.FIT_HEIGHT -> tr("viewFitHeight")
            AndroidViewportMode.ACTUAL -> tr("viewActual")
        }
        btnInputMode.text = when (inputMode) {
            InputMode.TOUCHPAD -> tr("modeTouchpad")
            InputMode.DIRECT_TOUCH -> tr("modeDirectTouch")
            InputMode.HAND_PAN -> tr("modeHandPan")
        }
        btnCursorFollow.text = "🎯 ${tr("btnCursorFollow")}"
        (btnCursorFollow.tag as? GradientDrawable)?.setColor(
            Color.parseColor(if (cursorFollow) "#2563EB" else "#334155"),
        )
        btnMute.text = if (audioMuted) "🔇" else "🔊"

        val isAndroidHost = remotePlatform.startsWith("android")
        btnRightClick.visibility = if (isAndroidHost) View.GONE else View.VISIBLE
        btnMiddleClick.visibility = if (isAndroidHost) View.GONE else View.VISIBLE
        btnCursorFollow.visibility = if (isAndroidHost) View.GONE else View.VISIBLE
        androidNavBar.visibility = if (isAndroidHost && toolbarScroll.visibility == View.VISIBLE) {
            View.VISIBLE
        } else {
            View.GONE
        }

        if (remoteScreens.size >= 2) {
            btnMonitors.visibility = View.VISIBLE
            btnMonitors.text = "🖥 ${activeScreenIdx + 1}/${remoteScreens.size}"
        } else {
            btnMonitors.visibility = View.GONE
        }
    }

    private fun cycleViewportMode() {
        val next = when (viewportMode) {
            AndroidViewportMode.FIT -> AndroidViewportMode.FIT_HEIGHT
            AndroidViewportMode.FIT_HEIGHT -> AndroidViewportMode.ACTUAL
            AndroidViewportMode.ACTUAL -> AndroidViewportMode.FIT
        }
        applyViewportMode(next)
    }

    private fun applyViewportMode(mode: AndroidViewportMode) {
        viewportMode = mode
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        zoomScale = ViewerViewportMath.computeModeZoom(mode, sw, sh, videoW, videoH)
        if (mode == AndroidViewportMode.FIT) {
            panX = 0f
            panY = 0f
        } else if (cursorFollow && !remotePlatform.startsWith("android")) {
            panViewportToCursor()
        }
        applyTransformAndCursor()
    }

    private fun cycleInputMode() {
        inputMode = when (inputMode) {
            InputMode.TOUCHPAD -> InputMode.DIRECT_TOUCH
            InputMode.DIRECT_TOUCH -> InputMode.HAND_PAN
            InputMode.HAND_PAN -> InputMode.TOUCHPAD
        }
        updateToolbarLabels()
        applyTransformAndCursor()
    }

    private fun setZoom(next: Float) {
        zoomScale = next.coerceIn(1.0f, ViewerViewportMath.MAX_ZOOM)
        if (zoomScale <= 1.01f) {
            viewportMode = AndroidViewportMode.FIT
            zoomScale = 1.0f
            panX = 0f
            panY = 0f
        } else if (cursorFollow && inputMode != InputMode.HAND_PAN && !remotePlatform.startsWith("android")) {
            panViewportToCursor()
        }
        applyTransformAndCursor()
    }

    private fun currentBaseRect(): VideoRect {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        return ViewerViewportMath.computeBaseVideoRect(sw, sh, videoW, videoH)
    }

    private fun isStageScrollable(): Boolean {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = currentBaseRect()
        val maxPanX = ((rect.width * zoomScale - sw) * 0.5f).coerceAtLeast(0f)
        val maxPanY = ((rect.height * zoomScale - sh) * 0.5f).coerceAtLeast(0f)
        return maxPanX > 2f || maxPanY > 2f
    }

    private fun clampPan() {
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = currentBaseRect()
        val (cx, cy) = ViewerViewportMath.clampPan(panX, panY, sw, sh, rect, zoomScale)
        panX = cx
        panY = cy
    }

    private fun panViewportToCursor() {
        if (!cursorFollow || inputMode == InputMode.HAND_PAN) return
        val sw = videoStage.width.coerceAtLeast(1).toFloat()
        val sh = videoStage.height.coerceAtLeast(1).toFloat()
        val rect = currentBaseRect()
        val (nx, ny) = ViewerViewportMath.followCursor(
            panX = panX,
            panY = panY,
            cursorNormX = cursorNormX,
            cursorNormY = cursorNormY,
            stageW = sw,
            stageH = sh,
            baseRect = rect,
            zoom = zoomScale,
        )
        panX = nx
        panY = ny
    }

    private fun applyTransformAndCursor() {
        clampPan()
        val rw = renderer.width.takeIf { it > 0 }?.toFloat() ?: currentBaseRect().width
        val rh = renderer.height.takeIf { it > 0 }?.toFloat() ?: currentBaseRect().height
        renderer.pivotX = rw * 0.5f
        renderer.pivotY = rh * 0.5f
        renderer.scaleX = zoomScale
        renderer.scaleY = zoomScale
        renderer.translationX = panX
        renderer.translationY = panY

        val showCursor = !remotePlatform.startsWith("android") &&
            (inputMode == InputMode.TOUCHPAD || isTvDevice)
        if (showCursor && videoStage.width > 0 && videoStage.height > 0) {
            val sw = videoStage.width.toFloat()
            val sh = videoStage.height.toFloat()
            val rect = currentBaseRect()
            val unscaledX = rect.left + cursorNormX.toFloat() * rect.width
            val unscaledY = rect.top + cursorNormY.toFloat() * rect.height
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
        val rect = currentBaseRect()
        return ViewerViewportMath.screenToNormalized(sx, sy, panX, panY, sw, sh, rect, zoomScale)
    }

    private fun cancelLongPress() {
        longPressRunnable?.let { uiHandler.removeCallbacks(it) }
        longPressRunnable = null
    }

    private fun releaseHeldDragOrTouch() {
        if (isDraggingLeftBtn) {
            isDraggingLeftBtn = false
            session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
        } else if (inputMode == InputMode.DIRECT_TOUCH &&
            activePointerId != MotionEvent.INVALID_POINTER_ID &&
            !remotePlatform.startsWith("android")
        ) {
            session?.sendMouseButton("left", false, cursorNormX, cursorNormY)
            activePointerId = MotionEvent.INVALID_POINTER_ID
        }
    }

    private fun handleStageTouch(ev: MotionEvent): Boolean {
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                ignoreUntilNextDown = false
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                ignoreUntilNextDown = true
                cancelLongPress()
                releaseHeldDragOrTouch()
            }
        }

        scaleDetector.onTouchEvent(ev)
        if (isScaling) return true

        if (ev.pointerCount >= 2 || ignoreUntilNextDown) {
            if (ev.actionMasked == MotionEvent.ACTION_UP || ev.actionMasked == MotionEvent.ACTION_CANCEL) {
                activePointerId = MotionEvent.INVALID_POINTER_ID
                ignoreUntilNextDown = false
            }
            return true
        }

        // 1-finger Hand Pan mode (free panning without clicking/moving remote cursor)
        if (inputMode == InputMode.HAND_PAN) {
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    activePointerId = ev.getPointerId(0)
                    lastTouchX = ev.x
                    lastTouchY = ev.y
                }
                MotionEvent.ACTION_MOVE -> {
                    val idx = ev.findPointerIndex(activePointerId)
                    if (idx >= 0) {
                        val curX = ev.getX(idx)
                        val curY = ev.getY(idx)
                        panX += curX - lastTouchX
                        panY += curY - lastTouchY
                        lastTouchX = curX
                        lastTouchY = curY
                        // Suppress followCursor during active 1-finger Hand Pan
                        applyTransformAndCursor()
                    }
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    activePointerId = MotionEvent.INVALID_POINTER_ID
                }
            }
            return true
        }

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
        if (inputMode == InputMode.DIRECT_TOUCH) {
            val (nx, ny) = screenToNormalized(ev.x, ev.y)
            cursorNormX = nx
            cursorNormY = ny
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    activePointerId = ev.getPointerId(0)
                    lastTouchX = ev.x
                    lastTouchY = ev.y
                    session?.sendMouseButton("left", true, nx, ny)
                    applyTransformAndCursor()
                }
                MotionEvent.ACTION_MOVE -> {
                    session?.sendMouseMove(nx, ny)
                    applyTransformAndCursor()
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    session?.sendMouseButton("left", false, nx, ny)
                    activePointerId = MotionEvent.INVALID_POINTER_ID
                    applyTransformAndCursor()
                }
            }
            return true
        }

        // Touchpad + Cursor-Follow mode on Desktop host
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

                val rect = currentBaseRect()
                val speed = 1.35 / zoomScale.toDouble()
                cursorNormX = (cursorNormX + (dx / rect.width.coerceAtLeast(1f)) * speed).coerceIn(0.0, 1.0)
                cursorNormY = (cursorNormY + (dy / rect.height.coerceAtLeast(1f)) * speed).coerceIn(0.0, 1.0)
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
                Toast.makeText(this, tr("toastPressBackAgain"), Toast.LENGTH_SHORT).show()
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
        } else if (viewerLayout.visibility == View.VISIBLE && remotePlatform.startsWith("android")) {
            if (currentFocus !is EditText) {
                val code = event.keyCode
                val isDown = event.action == KeyEvent.ACTION_DOWN
                val isUp = event.action == KeyEvent.ACTION_UP
                when (code) {
                    KeyEvent.KEYCODE_MENU -> {
                        if (isDown) {
                            setToolbarVisible(toolbarScroll.visibility != View.VISIBLE)
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_DEL -> {
                        if (isDown || isUp) {
                            session?.sendKeyEvent(
                                "Backspace",
                                "Backspace",
                                isDown,
                                ctrl = event.isCtrlPressed,
                                alt = event.isAltPressed,
                                shift = event.isShiftPressed,
                            )
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_FORWARD_DEL -> {
                        if (isDown || isUp) {
                            session?.sendKeyEvent(
                                "Delete",
                                "Delete",
                                isDown,
                                ctrl = event.isCtrlPressed,
                                alt = event.isAltPressed,
                                shift = event.isShiftPressed,
                            )
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_ESCAPE -> {
                        if (isDown) {
                            session?.sendAndroidNav("BACK")
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_MOVE_HOME -> {
                        if (isDown || isUp) {
                            session?.sendKeyEvent("Home", "Home", isDown)
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_MOVE_END -> {
                        if (isDown || isUp) {
                            session?.sendKeyEvent("End", "End", isDown)
                        }
                        return true
                    }
                    KeyEvent.KEYCODE_BACK -> {
                        if (isDown) {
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
                            session?.sendAndroidNav("BACK")
                            Toast.makeText(this, tr("toastPressBackAgain"), Toast.LENGTH_SHORT).show()
                        }
                        return true
                    }
                }
                if (toolbarScroll.visibility != View.VISIBLE) {
                    when (code) {
                        KeyEvent.KEYCODE_DPAD_LEFT -> {
                            if (isDown) session?.sendAndroidNav("DPAD_LEFT")
                            return true
                        }
                        KeyEvent.KEYCODE_DPAD_RIGHT -> {
                            if (isDown) session?.sendAndroidNav("DPAD_RIGHT")
                            return true
                        }
                        KeyEvent.KEYCODE_DPAD_UP -> {
                            if (isDown) session?.sendAndroidNav("DPAD_UP")
                            return true
                        }
                        KeyEvent.KEYCODE_DPAD_DOWN -> {
                            if (isDown) session?.sendAndroidNav("DPAD_DOWN")
                            return true
                        }
                        KeyEvent.KEYCODE_DPAD_CENTER,
                        KeyEvent.KEYCODE_ENTER,
                        KeyEvent.KEYCODE_NUMPAD_ENTER -> {
                            if (isDown && event.repeatCount == 0) {
                                session?.sendAndroidNav("DPAD_CENTER")
                            }
                            return true
                        }
                    }
                }
                if (isDown && !event.isCtrlPressed && !event.isAltPressed && !event.isMetaPressed) {
                    val ch = event.unicodeChar
                    if (ch != 0 && !Character.isISOControl(ch)) {
                        session?.sendTextInput(String(Character.toChars(ch)))
                        return true
                    }
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    private fun sendClipboardToRemote() {
        val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
        val clip = cm.primaryClip ?: return
        if (clip.itemCount <= 0) return
        val text = clip.getItemAt(0).coerceToText(this)?.toString() ?: ""
        if (text.isNotEmpty()) {
            session?.sendClipboardSync(text)
            Toast.makeText(this, tr("toastClipboardSent"), Toast.LENGTH_SHORT).show()
        }
    }

    private fun showMonitorPickerDialog() {
        if (remoteScreens.isEmpty()) return
        val names = remoteScreens.mapIndexed { idx, s ->
            "${idx + 1}. ${s.name} (${s.width}×${s.height})"
        }.toTypedArray()
        AlertDialog.Builder(this)
            .setTitle(tr("titleMonitors"))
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
        val labels = keys.map { qualityLabel(it) }.toTypedArray()
        val curIdx = keys.indexOf(activeQuality).coerceAtLeast(0)
        AlertDialog.Builder(this)
            .setTitle(tr("titleStreamQuality"))
            .setSingleChoiceItems(labels, curIdx) { dlg, which ->
                activeQuality = keys[which]
                configStore.saveDefaultQuality(activeQuality)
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
            hint = tr("hintKeyboardInput")
            inputType = InputType.TYPE_CLASS_TEXT
        }

        fun makeQuickRow(): LinearLayout = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(0, dp(8), 0, 0)
        }

        fun addQuickKey(row: LinearLayout, label: String, action: () -> Unit) {
            row.addView(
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

        fun sendSimpleKey(code: String, key: String, meta: Boolean = false) {
            session?.sendKeyEvent(code, key, true, meta = meta)
            session?.sendKeyEvent(code, key, false, meta = meta)
        }

        fun sendCtrlCombo(code: String, key: String) {
            session?.sendKeyEvent(code, key, true, ctrl = true)
            session?.sendKeyEvent(code, key, false, ctrl = true)
        }

        val isAndroidHost = remotePlatform.startsWith("android")
        val rowKeys = makeQuickRow()
        addQuickKey(rowKeys, "Enter") {
            if (isAndroidHost) session?.sendAndroidNav("DPAD_CENTER") else sendSimpleKey("Enter", "Enter")
        }
        addQuickKey(rowKeys, "⌫") { sendSimpleKey("Backspace", "Backspace") }
        addQuickKey(rowKeys, "Esc") {
            if (isAndroidHost) session?.sendAndroidNav("BACK") else sendSimpleKey("Escape", "Escape")
        }
        addQuickKey(rowKeys, "Tab") { sendSimpleKey("Tab", "Tab") }
        addQuickKey(rowKeys, "Del") { sendSimpleKey("Delete", "Delete") }
        addQuickKey(rowKeys, "Win") { sendSimpleKey("MetaLeft", "Meta", meta = true) }
        addQuickKey(rowKeys, "←") {
            if (isAndroidHost) session?.sendAndroidNav("DPAD_LEFT") else sendSimpleKey("ArrowLeft", "ArrowLeft")
        }
        addQuickKey(rowKeys, "↑") {
            if (isAndroidHost) session?.sendAndroidNav("DPAD_UP") else sendSimpleKey("ArrowUp", "ArrowUp")
        }
        addQuickKey(rowKeys, "↓") {
            if (isAndroidHost) session?.sendAndroidNav("DPAD_DOWN") else sendSimpleKey("ArrowDown", "ArrowDown")
        }
        addQuickKey(rowKeys, "→") {
            if (isAndroidHost) session?.sendAndroidNav("DPAD_RIGHT") else sendSimpleKey("ArrowRight", "ArrowRight")
        }

        val rowShortcuts = makeQuickRow()
        addQuickKey(rowShortcuts, "Ctrl+C") { sendCtrlCombo("KeyC", "c") }
        addQuickKey(rowShortcuts, "Ctrl+V") { sendCtrlCombo("KeyV", "v") }
        addQuickKey(rowShortcuts, "Ctrl+X") { sendCtrlCombo("KeyX", "x") }
        addQuickKey(rowShortcuts, "Ctrl+A") { sendCtrlCombo("KeyA", "a") }
        addQuickKey(rowShortcuts, "Ctrl+Z") { sendCtrlCombo("KeyZ", "z") }
        addQuickKey(rowShortcuts, "Alt+Tab") {
            session?.sendKeyEvent("Tab", "Tab", true, alt = true)
            session?.sendKeyEvent("Tab", "Tab", false, alt = true)
        }
        addQuickKey(rowShortcuts, "Ctrl+Alt+Del") {
            session?.sendKeyEvent("Delete", "Delete", true, ctrl = true, alt = true)
            session?.sendKeyEvent("Delete", "Delete", false, ctrl = true, alt = true)
        }

        val rowFn = makeQuickRow()
        for (fn in 1..12) {
            val fk = "F$fn"
            addQuickKey(rowFn, fk) { sendSimpleKey(fk, fk) }
        }

        container.addView(input)
        container.addView(HorizontalScrollView(this).apply { isHorizontalScrollBarEnabled = false; addView(rowKeys) })
        container.addView(HorizontalScrollView(this).apply { isHorizontalScrollBarEnabled = false; addView(rowShortcuts) })
        container.addView(HorizontalScrollView(this).apply { isHorizontalScrollBarEnabled = false; addView(rowFn) })

        AlertDialog.Builder(this)
            .setTitle(tr("btnKeyboard"))
            .setView(container)
            .setPositiveButton(tr("btnSend")) { _, _ ->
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

    private fun showSessionLogDialog() {
        val container = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(16), dp(10), dp(16), dp(12))
        }

        val logBg = StateListDrawable().apply {
            addState(
                intArrayOf(android.R.attr.state_focused),
                GradientDrawable().apply {
                    setColor(Color.parseColor("#0B101B"))
                    cornerRadius = dp(10).toFloat()
                    setStroke(dp(2), Color.parseColor("#93C5FD"))
                },
            )
            addState(
                intArrayOf(),
                GradientDrawable().apply {
                    setColor(Color.parseColor("#0B101B"))
                    cornerRadius = dp(10).toFloat()
                    setStroke(dp(1), Color.parseColor("#334155"))
                },
            )
        }

        val logTextView = TextView(this).apply {
            text = DiagLog.readAll(this@ViewerActivity).ifBlank { tr("diagEmpty") }
            typeface = Typeface.MONOSPACE
            textSize = 11.5f
            setTextColor(Color.parseColor("#E2E8F0"))
            setPadding(dp(10), dp(10), dp(10), dp(10))
            isFocusable = false
        }

        val logHeight = (resources.displayMetrics.heightPixels * 0.45f).toInt().coerceIn(dp(180), dp(340))
        val logScroll = ScrollView(this).apply {
            id = View.generateViewId()
            background = logBg
            isFocusable = true
            isFocusableInTouchMode = false
            descendantFocusability = ViewGroup.FOCUS_BLOCK_DESCENDANTS
            isVerticalScrollBarEnabled = true
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                logHeight,
            ).apply { bottomMargin = dp(12) }
            addView(logTextView)
        }

        fun makeDialogBtn(label: String, onClick: () -> Unit): Button {
            return Button(this).apply {
                id = View.generateViewId()
                text = label
                isAllCaps = false
                textSize = 13f
                setTextColor(Color.WHITE)
                gravity = Gravity.CENTER
                maxLines = 2
                ellipsize = TextUtils.TruncateAt.END
                setPadding(dp(10), dp(10), dp(10), dp(10))
                setBackgroundResource(R.drawable.focusable_btn_bg)
                isFocusable = true
                isFocusableInTouchMode = false
                layoutParams = LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f)
                setOnClickListener { onClick() }
            }
        }

        var dialog: AlertDialog? = null

        val btnCopy = makeDialogBtn(tr("btnCopyLog")) {
            val raw = DiagLog.readAll(this).ifBlank { "(empty)" }
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText("DirectDesk Session Log", raw))
            Toast.makeText(this, tr("toastLogCopied"), Toast.LENGTH_SHORT).show()
        }
        val btnExport = makeDialogBtn(tr("btnExportLog")) {
            diagExecutor.execute {
                try {
                    val saved = DiagLog.exportToDownloads(this@ViewerActivity)
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            Toast.makeText(
                                this@ViewerActivity,
                                tr("toastLogExported", "path" to "${saved.locationLabel}/${saved.displayName}"),
                                Toast.LENGTH_LONG,
                            ).show()
                        }
                    }
                } catch (e: Exception) {
                    runOnUiThread {
                        if (!isFinishing && !isDestroyed) {
                            Toast.makeText(
                                this@ViewerActivity,
                                e.message ?: "Export error",
                                Toast.LENGTH_LONG,
                            ).show()
                        }
                    }
                }
            }
        }
        val btnClear = makeDialogBtn(tr("btnClearLog")) {
            DiagLog.clear(this)
            logTextView.text = tr("diagEmpty")
            logScroll.post { logScroll.scrollTo(0, 0) }
        }
        val btnClose = makeDialogBtn(tr("btnCancel")) {
            dialog?.dismiss()
        }

        (btnCopy.layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)
        (btnClear.layoutParams as LinearLayout.LayoutParams).marginEnd = dp(8)

        logScroll.nextFocusRightId = btnCopy.id
        logScroll.nextFocusDownId = btnCopy.id

        val row1 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { bottomMargin = dp(8) }
            addView(btnCopy)
            addView(btnExport)
        }
        val row2 = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            )
            addView(btnClear)
            addView(btnClose)
        }

        container.addView(logScroll)
        container.addView(row1)
        container.addView(row2)

        dialog = AlertDialog.Builder(this)
            .setTitle(tr("diagModalTitle"))
            .setView(container)
            .create()
        dialog.show()
        logScroll.post {
            logScroll.fullScroll(View.FOCUS_DOWN)
            btnCopy.requestFocus()
        }
    }

    private fun hideSoftKeyboard(view: View?) {
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager ?: return
        val target = view ?: currentFocus ?: window.decorView
        imm.hideSoftInputFromWindow(target.windowToken, 0)
    }

    private fun resetViewportState() {
        videoW = 1920
        videoH = 1080
        viewportMode = AndroidViewportMode.FIT
        zoomScale = 1.0f
        panX = 0f
        panY = 0f
        cursorNormX = 0.5
        cursorNormY = 0.5
        remoteScreens = emptyList()
        activeScreenIdx = 0
        audioMuted = false
        isScaling = false
        ignoreUntilNextDown = false
        activePointerId = MotionEvent.INVALID_POINTER_ID
        isDraggingLeftBtn = false
        renderer.resetVideoSize()
    }

    private fun startViewerSession(targetId: String, password: String, contactLabel: String = "") {
        session?.close()
        pendingContactLabel = contactLabel
        lateinit var mgr: WebRtcSessionManager
        mgr = WebRtcSessionManager(
            context = this,
            role = "client",
            configStore = configStore,
            eglBase = eglBase,
            listener = object : SessionListener {
                override fun onStateChanged(state: String) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        stateLabel.text = state
                    }
                }

                override fun onAuthenticated(
                    platform: String,
                    peerName: String,
                    screens: List<RemoteScreenInfo>,
                ) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        remotePlatform = platform
                        remoteScreens = screens
                        activeScreenIdx = screens.indexOfFirst { it.primary }.coerceAtLeast(0)
                        val resolvedLabel = pendingContactLabel.ifBlank { peerName }
                        configStore.upsertRecentDevice(targetId, resolvedLabel, platform)
                        if (activeQuality != "auto") {
                            mgr.sendStreamConfig(activeQuality, 60)
                        }
                        hideSoftKeyboard(currentFocus)
                        connectScroll.visibility = View.GONE
                        viewerLayout.visibility = View.VISIBLE
                        viewportMode = AndroidViewportMode.FIT
                        zoomScale = 1.0f
                        panX = 0f
                        panY = 0f
                        setToolbarVisible(true)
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
                        if (session !== mgr) return@runOnUiThread
                        stateLabel.text = reason
                        Toast.makeText(this@ViewerActivity, reason, Toast.LENGTH_LONG).show()
                    }
                }

                override fun onRemoteVideoTrack(track: VideoTrack) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        track.addSink(renderer)
                    }
                }

                override fun onClipboardReceived(text: String) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        Toast.makeText(this@ViewerActivity, tr("toastClipboardSynced"), Toast.LENGTH_SHORT).show()
                    }
                }

                override fun onFileProgress(name: String, sending: Boolean, progress: Float) {
                    if (sending && progress >= 1.0f) {
                        runOnUiThread {
                            if (session !== mgr) return@runOnUiThread
                            Toast.makeText(this@ViewerActivity, tr("toastFileSent"), Toast.LENGTH_SHORT).show()
                        }
                    }
                }

                override fun onFileReceived(received: ReceivedFile) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        FileTransferNotifier.notifyFileReceived(this@ViewerActivity, lang, received)
                        Toast.makeText(
                            this@ViewerActivity,
                            "${tr("androidToastFileReceived", "name" to received.displayName)} (${received.locationLabel})",
                            Toast.LENGTH_LONG,
                        ).show()
                    }
                }

                override fun onClosed(reason: String?) {
                    runOnUiThread {
                        if (session !== mgr) return@runOnUiThread
                        if (!reason.isNullOrBlank()) {
                            Toast.makeText(this@ViewerActivity, reason, Toast.LENGTH_SHORT).show()
                        }
                        resetViewportState()
                        viewerLayout.visibility = View.GONE
                        connectScroll.visibility = View.VISIBLE
                        refreshRecentDevicesList()
                        updateToolbarLabels()
                    }
                }
            },
        )
        session = mgr
        mgr.startClient(targetId, password)
    }

    override fun onDestroy() {
        cancelLongPress()
        fileIoExecutor.shutdownNow()
        diagExecutor.shutdownNow()
        session?.close()
        renderer.release()
        eglBase.release()
        super.onDestroy()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}
