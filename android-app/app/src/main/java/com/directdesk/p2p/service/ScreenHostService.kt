package com.directdesk.p2p.service

import android.app.Activity
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.widget.Toast
import androidx.core.app.NotificationCompat
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.diag.DiagLog
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.ui.MainActivity
import com.directdesk.p2p.webrtc.FileTransferNotifier
import com.directdesk.p2p.webrtc.IncomingAuthPrompt
import com.directdesk.p2p.webrtc.ReceivedFile
import com.directdesk.p2p.webrtc.RemoteScreenInfo
import com.directdesk.p2p.webrtc.SessionListener
import com.directdesk.p2p.webrtc.SharedScreenCapture
import com.directdesk.p2p.webrtc.WebRtcSessionManager
import org.webrtc.EglBase
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

class ScreenHostService : Service() {

    private var sharedCapture: SharedScreenCapture? = null
    private var sessionManager: WebRtcSessionManager? = null
    private var captureGeneration = 0L
    private var lastCaptureInitAtMs = 0L
    private val mainHandler = Handler(Looper.getMainLooper())

    private fun currentLang(): String {
        I18n.ensureLoaded(this)
        return I18n.resolveLanguage(ConfigStore(this).language)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        DiagLog.init(applicationContext)
        I18n.ensureLoaded(this)
        createNotificationChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            DiagLog.log("HOST_SVC", "action_stop")
            stopHostAndSelf()
            return START_NOT_STICKY
        }

        val projData: Intent? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            intent?.getParcelableExtra(EXTRA_PROJECTION_DATA, Intent::class.java)
        } else {
            @Suppress("DEPRECATION")
            intent?.getParcelableExtra(EXTRA_PROJECTION_DATA)
        }
        val resultCode = intent?.getIntExtra(EXTRA_RESULT_CODE, Activity.RESULT_CANCELED)
            ?: Activity.RESULT_CANCELED

        if (resultCode == Activity.RESULT_OK && projData != null) {
            val lang = currentLang()
            val notif = buildNotification(I18n.t(lang, "androidNotifReady"))
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIF_ID,
                    notif,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                )
            } else {
                startForeground(NOTIF_ID, notif)
            }
            val now = SystemClock.elapsedRealtime()
            val validExisting = sharedCapture != null && isRunning && sessionManager != null
            if (validExisting && (now - lastCaptureInitAtMs) < 1500L) {
                DiagLog.log("HOST_SVC", "debounce_skip_reinit")
                return START_NOT_STICKY
            }
            lastCaptureInitAtMs = now
            initSharedCapture(projData)
            startHostSession()
        } else if (sharedCapture != null && !isRunning) {
            DiagLog.log("HOST_SVC", "reuse_shared_capture")
            startHostSession()
        }
        return START_NOT_STICKY
    }

    private fun initSharedCapture(projData: Intent) {
        val prevMgr = sessionManager
        sessionManager = null
        val prevCapture = sharedCapture
        sharedCapture = null
        if (prevMgr != null) {
            val latch = CountDownLatch(1)
            prevMgr.closeWithCallback(null) {
                latch.countDown()
            }
            try {
                latch.await(400L, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
            }
        }
        prevCapture?.release()

        val gen = ++captureGeneration
        DiagLog.log(
            "HOST_SVC",
            "init_shared_capture gen=$gen prevCapture=${prevCapture != null} prevMgr=${prevMgr != null}",
        )
        val egl = EglBase.create()
        val factory = WebRtcSessionManager.createSharedFactory(this, egl)
        sharedCapture = WebRtcSessionManager.createSharedScreenCapture(
            context = this,
            eglBase = egl,
            factory = factory,
            mediaProjectionIntent = projData,
            onProjectionStopped = {
                mainHandler.post {
                    DiagLog.log(
                        "HOST_SVC",
                        "projection_stopped gen=$gen currentGen=$captureGeneration",
                    )
                    if (gen != captureGeneration) return@post
                    val lang = currentLang()
                    val reason = I18n.t(lang, "captureStopped").takeIf { it != "captureStopped" }
                        ?: "Screen capture stopped"
                    stopHostAndSelf(reason)
                }
            },
        )
    }

    private fun startHostSession() {
        val sc = sharedCapture ?: return
        DiagLog.log("HOST_SVC", "start_host_session")
        val prevMgr = sessionManager
        sessionManager = null
        prevMgr?.close()
        isRunning = true

        lateinit var mgr: WebRtcSessionManager
        mgr = WebRtcSessionManager(
            context = this,
            role = "host",
            configStore = ConfigStore(this),
            eglBase = sc.eglBase,
            sharedCapture = sc,
            listener = object : SessionListener {
                override fun onStateChanged(state: String) {
                    if (sessionManager !== mgr) return
                    currentStatus = state
                    updateNotification(state)
                    mainHandler.post { statusCallback?.invoke(state) }
                }

                override fun onAuthPrompt(prompt: IncomingAuthPrompt) {
                    mainHandler.post {
                        if (sessionManager !== mgr) return@post
                        pendingPrompt = prompt
                        if (promptCallback != null) {
                            promptCallback?.invoke(prompt)
                        } else {
                            val bringUp = Intent(this@ScreenHostService, MainActivity::class.java).apply {
                                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                            }
                            startActivity(bringUp)
                        }
                    }
                }

                override fun onAuthenticated(
                    platform: String,
                    peerName: String,
                    screens: List<RemoteScreenInfo>,
                ) {
                    if (sessionManager !== mgr) return
                    val lang = currentLang()
                    val msg = I18n.t(lang, "hostActiveSession", "peer" to peerName)
                    currentStatus = msg
                    updateNotification(msg)
                    mainHandler.post { statusCallback?.invoke(msg) }
                }

                override fun onFileReceived(received: ReceivedFile) {
                    if (sessionManager !== mgr) return
                    val lang = currentLang()
                    FileTransferNotifier.notifyFileReceived(this@ScreenHostService, lang, received)
                    mainHandler.post {
                        Toast.makeText(
                            this@ScreenHostService,
                            "${I18n.t(lang, "androidToastFileReceived", "name" to received.displayName)} (${received.locationLabel})",
                            Toast.LENGTH_LONG,
                        ).show()
                    }
                }

                override fun onClosed(reason: String?) {
                    mainHandler.post {
                        if (sessionManager !== mgr) return@post
                        pendingPrompt = null
                        val willRestart = isRunning && sharedCapture != null
                        DiagLog.log(
                            "HOST_SVC",
                            "session_closed reason=${reason ?: "none"} restart=$willRestart",
                        )
                        if (willRestart) {
                            currentStatus = I18n.t(currentLang(), "androidNotifReady")
                            statusCallback?.invoke(currentStatus)
                            mainHandler.postDelayed({
                                if (isRunning && sharedCapture != null && sessionManager === mgr) {
                                    startHostSession()
                                }
                            }, 900)
                        }
                    }
                }
            },
        )
        sessionManager = mgr
        mgr.startHost()
    }

    private fun stopHostAndSelf(closeReason: String? = null) {
        DiagLog.log("HOST_SVC", "stop_host_and_self reason=${closeReason ?: "user"}")
        val lang = currentLang()
        val reason = closeReason ?: I18n.t(lang, "btnEndSession")
        captureGeneration++
        isRunning = false
        pendingPrompt = null
        val mgr = sessionManager
        sessionManager = null
        val sc = sharedCapture
        sharedCapture = null
        currentStatus = if (closeReason != null) closeReason else I18n.t(lang, "androidStatusIdle")
        mainHandler.post { statusCallback?.invoke(currentStatus) }
        if (mgr != null) {
            val finished = AtomicBoolean(false)
            val finishShutdown = {
                if (finished.compareAndSet(false, true)) {
                    sc?.release()
                    stopForeground(STOP_FOREGROUND_REMOVE)
                    stopSelf()
                }
            }
            mainHandler.postDelayed({ finishShutdown() }, 600L)
            mgr.closeWithCallback(reason) {
                mainHandler.post { finishShutdown() }
            }
        } else {
            sc?.release()
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onDestroy() {
        DiagLog.log("HOST_SVC", "service_destroy")
        captureGeneration++
        isRunning = false
        val mgr = sessionManager
        sessionManager = null
        mgr?.close()
        sharedCapture?.release()
        sharedCapture = null
        super.onDestroy()
    }

    private fun createNotificationChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val ch = NotificationChannel(
            CHANNEL_ID,
            "DirectDesk P2P",
            NotificationManager.IMPORTANCE_LOW,
        )
        nm.createNotificationChannel(ch)
    }

    private fun updateNotification(text: String) {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.notify(NOTIF_ID, buildNotification(text))
    }

    private fun buildNotification(text: String): Notification {
        val lang = currentLang()
        val openIntent = PendingIntent.getActivity(
            this,
            1,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val stopIntent = PendingIntent.getService(
            this,
            2,
            Intent(this, ScreenHostService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_directdesk)
            .setContentTitle(I18n.t(lang, "androidNotifTitle"))
            .setContentText(text)
            .setOngoing(true)
            .setContentIntent(openIntent)
            .addAction(
                android.R.drawable.ic_menu_close_clear_cancel,
                I18n.t(lang, "androidNotifStop"),
                stopIntent,
            )
            .build()
    }

    companion object {
        const val CHANNEL_ID = "directdesk_host_channel"
        const val NOTIF_ID = 7001
        const val EXTRA_RESULT_CODE = "result_code"
        const val EXTRA_PROJECTION_DATA = "projection_data"
        const val ACTION_STOP = "com.directdesk.p2p.ACTION_STOP"

        @Volatile
        var isRunning = false
        @Volatile
        var currentStatus = ""
        @Volatile
        var pendingPrompt: IncomingAuthPrompt? = null

        var statusCallback: ((String) -> Unit)? = null
        var promptCallback: ((IncomingAuthPrompt) -> Unit)? = null
    }
}
