package com.directdesk.p2p.ui

import android.annotation.SuppressLint
import android.graphics.Color
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AppCompatActivity
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.webrtc.SessionListener
import com.directdesk.p2p.webrtc.WebRtcSessionManager
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.EglBase
import org.webrtc.RendererCommon
import org.webrtc.SurfaceViewRenderer
import org.webrtc.VideoTrack

class ViewerActivity : AppCompatActivity() {

    private lateinit var configStore: ConfigStore
    private lateinit var lang: String
    private lateinit var eglBase: EglBase
    private var session: WebRtcSessionManager? = null

    private lateinit var connectForm: LinearLayout
    private lateinit var viewerLayout: FrameLayout
    private lateinit var renderer: SurfaceViewRenderer
    private lateinit var stateLabel: TextView
    private var remotePlatform = "windows"
    private var downX = 0.0
    private var downY = 0.0
    private var downTime = 0L

    private fun tr(key: String, vararg args: Pair<String, String>): String = I18n.t(lang, key, *args)

    @SuppressLint("ClickableViewAccessibility")
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        I18n.ensureLoaded(this)
        configStore = ConfigStore(this)
        lang = I18n.resolveLanguage(configStore.language)
        window.decorView.layoutDirection =
            if (I18n.isRtl(lang)) View.LAYOUT_DIRECTION_RTL else View.LAYOUT_DIRECTION_LTR
        eglBase = EglBase.create()

        val root = FrameLayout(this).apply {
            setBackgroundColor(Color.parseColor("#0B101B"))
        }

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
        connectForm.addView(btnConnect, LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
        ).apply { bottomMargin = dp(10) })
        connectForm.addView(btnBack)

        viewerLayout = FrameLayout(this).apply {
            visibility = View.GONE
            setBackgroundColor(Color.BLACK)
        }
        renderer = SurfaceViewRenderer(this).apply {
            init(eglBase.eglBaseContext, null)
            setScalingType(RendererCommon.ScalingType.SCALE_ASPECT_FIT)
            setEnableHardwareScaler(true)
        }
        renderer.setOnTouchListener { v, ev ->
            val xNorm = (ev.x / v.width.coerceAtLeast(1)).toDouble().coerceIn(0.0, 1.0)
            val yNorm = (ev.y / v.height.coerceAtLeast(1)).toDouble().coerceIn(0.0, 1.0)
            if (!remotePlatform.startsWith("android")) {
                when (ev.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        session?.sendControl(JSONObject().apply {
                            put("type", "mouse_button")
                            put("button", "left")
                            put("down", true)
                            put("xNorm", xNorm)
                            put("yNorm", yNorm)
                        })
                    }
                    MotionEvent.ACTION_MOVE -> {
                        session?.sendControl(JSONObject().apply {
                            put("type", "mouse_move")
                            put("xNorm", xNorm)
                            put("yNorm", yNorm)
                        })
                    }
                    MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                        session?.sendControl(JSONObject().apply {
                            put("type", "mouse_button")
                            put("button", "left")
                            put("down", false)
                            put("xNorm", xNorm)
                            put("yNorm", yNorm)
                        })
                    }
                }
            } else {
                when (ev.actionMasked) {
                    MotionEvent.ACTION_DOWN -> {
                        downX = xNorm
                        downY = yNorm
                        downTime = System.currentTimeMillis()
                    }
                    MotionEvent.ACTION_UP -> {
                        val dt = (System.currentTimeMillis() - downTime).coerceIn(50L, 900L)
                        val dist = Math.hypot(xNorm - downX, yNorm - downY)
                        val pts = JSONArray().apply {
                            put(JSONObject().apply { put("xNorm", downX); put("yNorm", downY) })
                            if (dist > 0.03) {
                                put(JSONObject().apply { put("xNorm", xNorm); put("yNorm", yNorm) })
                            }
                        }
                        session?.sendControl(JSONObject().apply {
                            put("type", "touch_gesture")
                            put("action", if (dist > 0.03) "swipe" else if (dt > 550) "long_press" else "tap")
                            put("points", pts)
                            put("durationMs", dt)
                        })
                    }
                }
            }
            true
        }

        val btnDisconnect = Button(this).apply {
            text = tr("btnDisconnect")
            setTextColor(Color.WHITE)
            setBackgroundColor(Color.parseColor("#CCEF4444"))
            setOnClickListener {
                session?.close(tr("btnDisconnect"))
                finish()
            }
        }
        val closeParams = FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.WRAP_CONTENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.TOP or Gravity.END,
        ).apply { setMargins(0, dp(16), dp(16), 0) }

        viewerLayout.addView(renderer)
        viewerLayout.addView(btnDisconnect, closeParams)

        root.addView(connectForm)
        root.addView(viewerLayout)
        setContentView(root)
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

                override fun onAuthenticated(platform: String, peerName: String) {
                    remotePlatform = platform
                    runOnUiThread {
                        connectForm.visibility = View.GONE
                        viewerLayout.visibility = View.VISIBLE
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
        session?.close()
        renderer.release()
        eglBase.release()
        super.onDestroy()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()
}
