package com.directdesk.p2p.webrtc

import android.app.UiModeManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.media.AudioManager
import android.media.projection.MediaProjection
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.DisplayMetrics
import android.view.WindowManager
import com.directdesk.p2p.crypto.AuthRateLimiter
import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.crypto.TrustedPeer
import com.directdesk.p2p.diag.DiagLog
import com.directdesk.p2p.i18n.I18n
import com.directdesk.p2p.service.RemoteAssistService
import com.directdesk.p2p.signaling.NostrSignalingClient
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.AudioTrack
import org.webrtc.CapturerObserver
import org.webrtc.DataChannel
import org.webrtc.EglBase
import org.webrtc.IceCandidate
import org.webrtc.MediaConstraints
import org.webrtc.MediaStream
import org.webrtc.MediaStreamTrack
import org.webrtc.PeerConnection
import org.webrtc.PeerConnectionFactory
import org.webrtc.RtpParameters
import org.webrtc.RtpReceiver
import org.webrtc.RtpSender
import org.webrtc.RtpTransceiver
import org.webrtc.ScreenCapturerAndroid
import org.webrtc.SdpObserver
import org.webrtc.SessionDescription
import org.webrtc.SurfaceTextureHelper
import org.webrtc.VideoCapturer
import org.webrtc.VideoFrame
import org.webrtc.VideoSource
import org.webrtc.VideoTrack
import org.webrtc.audio.JavaAudioDeviceModule
import org.webrtc.createUniversalVideoDecoderFactory
import org.webrtc.createUniversalVideoEncoderFactory
import org.webrtc.describeAvailableVideoCodecs
import java.nio.ByteBuffer
import java.security.SecureRandom
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import kotlin.math.roundToInt

data class RemoteScreenInfo(
    val id: String,
    val name: String,
    val width: Int,
    val height: Int,
    val primary: Boolean,
)

data class IncomingAuthPrompt(
    val deviceId: String,
    val deviceName: String,
    val pubKeySpkiB64: String,
    val fingerprint: String,
    val pairingCode: String,
    val onDecision: (decision: String) -> Unit, // "allow" | "allow_trust" | "deny"
)

interface SessionListener {
    fun onStateChanged(state: String)
    fun onAuthPrompt(prompt: IncomingAuthPrompt) {}
    fun onAuthenticated(
        platform: String,
        peerName: String,
        screens: List<RemoteScreenInfo> = emptyList(),
    ) {}
    fun onAuthFailed(reason: String) {}
    fun onRemoteVideoTrack(track: VideoTrack) {}
    fun onRemoteAudioStateChanged(hasAudio: Boolean) {}
    fun onClipboardReceived(text: String) {}
    fun onFileReceived(received: ReceivedFile) {}
    fun onFileProgress(name: String, sending: Boolean, progress: Float) {}
    fun onStats(fps: Int, bitrateKbps: Int) {}
    fun onClosed(reason: String?) {}
}

class KeepaliveCapturerObserver(
    private val delegate: CapturerObserver,
    private val sth: SurfaceTextureHelper,
) : CapturerObserver {
    private val scheduleLock = Any()

    @Volatile
    private var streamingActive = false

    @Volatile
    private var disposed = false

    private var lastRawSurfaceTsNs = Long.MIN_VALUE
    private var lastDeliveredTsNs = 0L

    private val tailDelaysMs = longArrayOf(25L, 55L, 95L, 160L, 260L)
    private val tailRunnables: Array<Runnable> = Array(tailDelaysMs.size) {
        Runnable { triggerForceFrameIfActive() }
    }
    private val idleHeartbeatRunnable = object : Runnable {
        override fun run() {
            if (disposed || !streamingActive) return
            triggerForceFrameIfActive()
            synchronized(scheduleLock) {
                if (!disposed && streamingActive) {
                    try {
                        sth.handler.postDelayed(this, IDLE_HEARTBEAT_MS)
                    } catch (_: Exception) {
                    }
                }
            }
        }
    }

    fun setStreamingActive(active: Boolean) {
        var forceImmediate = false
        synchronized(scheduleLock) {
            if (disposed) return
            val wasActive = streamingActive
            streamingActive = active
            cancelPendingLocked()
            if (active) {
                scheduleTailAndHeartbeatLocked()
                forceImmediate = !wasActive
            }
        }
        if (forceImmediate) {
            triggerForceFrameIfActive()
        }
    }

    fun triggerImmediateFrame() {
        triggerForceFrameIfActive()
    }

    fun dispose() {
        synchronized(scheduleLock) {
            if (disposed) return
            disposed = true
            streamingActive = false
            cancelPendingLocked()
        }
    }

    override fun onCapturerStarted(success: Boolean) {
        delegate.onCapturerStarted(success)
    }

    override fun onCapturerStopped() {
        synchronized(scheduleLock) {
            cancelPendingLocked()
        }
        delegate.onCapturerStopped()
    }

    override fun onFrameCaptured(frame: VideoFrame) {
        val rawTs = frame.timestampNs
        val isRealNewFrame = (rawTs != lastRawSurfaceTsNs)
        lastRawSurfaceTsNs = rawTs

        val safeTs = if (rawTs > lastDeliveredTsNs) {
            rawTs
        } else {
            maxOf(System.nanoTime(), lastDeliveredTsNs + MIN_FRAME_STEP_NS)
        }
        lastDeliveredTsNs = safeTs

        if (safeTs != rawTs) {
            frame.buffer.retain()
            val adjusted = VideoFrame(frame.buffer, frame.rotation, safeTs)
            try {
                delegate.onFrameCaptured(adjusted)
            } finally {
                adjusted.release()
            }
        } else {
            delegate.onFrameCaptured(frame)
        }

        if (isRealNewFrame && streamingActive && !disposed) {
            synchronized(scheduleLock) {
                if (streamingActive && !disposed) {
                    cancelPendingLocked()
                    scheduleTailAndHeartbeatLocked()
                }
            }
        }
    }

    private fun triggerForceFrameIfActive() {
        if (disposed || !streamingActive) return
        try {
            sth.forceFrame()
        } catch (_: Exception) {
        }
    }

    private fun cancelPendingLocked() {
        try {
            val h = sth.handler
            for (r in tailRunnables) {
                h.removeCallbacks(r)
            }
            h.removeCallbacks(idleHeartbeatRunnable)
        } catch (_: Exception) {
        }
    }

    private fun scheduleTailAndHeartbeatLocked() {
        try {
            val h = sth.handler
            for (i in tailDelaysMs.indices) {
                h.postDelayed(tailRunnables[i], tailDelaysMs[i])
            }
            h.postDelayed(idleHeartbeatRunnable, IDLE_HEARTBEAT_MS)
        } catch (_: Exception) {
        }
    }

    companion object {
        private const val MIN_FRAME_STEP_NS = 16_666_667L
        private const val IDLE_HEARTBEAT_MS = 450L
    }
}

class SharedScreenCapture(
    val eglBase: EglBase,
    val factory: PeerConnectionFactory,
    val capturer: ScreenCapturerAndroid,
    val surfaceTextureHelper: SurfaceTextureHelper,
    val videoSource: VideoSource,
    val keepaliveObserver: KeepaliveCapturerObserver,
    val nativeScreenW: Int,
    val nativeScreenH: Int,
) {
    @Volatile
    private var released = false

    fun release() {
        if (released) return
        released = true
        DiagLog.log("HOST", "SharedScreenCapture release")
        try {
            keepaliveObserver.dispose()
        } catch (_: Exception) {
        }
        try {
            capturer.stopCapture()
        } catch (_: Exception) {
        }
        try {
            capturer.dispose()
        } catch (_: Exception) {
        }
        try {
            videoSource.dispose()
        } catch (_: Exception) {
        }
        try {
            surfaceTextureHelper.dispose()
        } catch (_: Exception) {
        }
        try {
            factory.dispose()
        } catch (_: Exception) {
        }
        try {
            eglBase.release()
        } catch (_: Exception) {
        }
    }
}

class WebRtcSessionManager(
    private val context: Context,
    private val role: String, // "host" | "client"
    private val configStore: ConfigStore,
    private val eglBase: EglBase,
    private val listener: SessionListener,
    private val mediaProjectionIntent: Intent? = null,
    private val sharedCapture: SharedScreenCapture? = null,
) {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val executor = Executors.newSingleThreadExecutor()
    private val random = SecureRandom()
    private val identity = configStore.getOrCreateIdentity()

    private var factory: PeerConnectionFactory? = null
    private var peerConnection: PeerConnection? = null
    private var signaling: NostrSignalingClient? = null
    private var controlChannel: DataChannel? = null
    private var fileChannel: DataChannel? = null

    private var screenCapturer: VideoCapturer? = null
    private var surfaceTextureHelper: SurfaceTextureHelper? = null
    private var videoSource: VideoSource? = null
    private var localKeepaliveObserver: KeepaliveCapturerObserver? = null
    @Volatile
    private var hostStreamingStarted = false
    private var localVideoTrack: VideoTrack? = null
    private var localVideoSender: RtpSender? = null
    private var nativeScreenW: Int = 1280
    private var nativeScreenH: Int = 720
    private var wifiLock: WifiManager.WifiLock? = null
    private var wakeLock: PowerManager.WakeLock? = null

    private var remotePeerSessionId: String? = null
    private val pendingIce = mutableListOf<IceCandidate>()
    private val pendingOutgoingIce = mutableListOf<IceCandidate>()
    private val activeIncomingFiles = ConcurrentHashMap<String, IncomingFileTransfer>()
    private val outgoingFiles = ConcurrentHashMap<String, Pair<String, ByteArray>>()
    private val fileSendExecutor = Executors.newSingleThreadExecutor()

    private var remoteAudioTrack: AudioTrack? = null
    @Volatile
    private var audioMuted = false
    @Volatile
    private var initialSdpSent = false

    // Stats polling
    private var statsRunnable: Runnable? = null
    private var lastStatsTimeMs = 0L
    private var lastStatsBytes = 0L
    private var lastStatsFrames = 0L
    private var statsTickCount = 0
    private var loggedFirstVideoStats = false
    private var lastLoggedRelaysOpen = -1
    private var lastRelaysOpen = 0
    private var lastRelaysTotal = 0
    private var unauthWatchdogRunnable: Runnable? = null

    // Privacy-safe ICE trickle counters (type counts only; zero IPs/ports)
    private var txHostCands = 0
    private var txSrflxCands = 0
    private var txPrflxCands = 0
    private var txRelayCands = 0
    private var rxHostCands = 0
    private var rxSrflxCands = 0
    private var rxPrflxCands = 0
    private var rxRelayCands = 0

    // Auth state
    private var hostChallengeNonceB64: String? = null
    private var hostPeerHello: JSONObject? = null
    @Volatile
    private var hostPromptOpen = false
    @Volatile
    private var hostAuthenticated = false
    @Volatile
    private var clientAuthenticated = false
    private var clientPassword: String = ""
    private var clientAuthMode: String = "prompt"
    @Volatile
    private var gotAuthChallenge = false
    @Volatile
    private var closed = false

    enum class AuthHelloAction {
        IGNORE,
        RESEND_SAME_CHALLENGE,
        NEW_CHALLENGE,
    }

    companion object {
        @Volatile
        private var factoryInitialized = false
        private val rateLimiter = AuthRateLimiter(5, 5 * 60 * 1000L)

        fun optStringOrNull(obj: JSONObject, key: String): String? {
            if (!obj.has(key) || obj.isNull(key)) return null
            val value = obj.optString(key, "")
            return value.takeIf { it.isNotEmpty() && !it.equals("null", ignoreCase = true) }
        }

        fun parseAuthResultScreens(arr: JSONArray?): List<RemoteScreenInfo> {
            val screens = mutableListOf<RemoteScreenInfo>()
            if (arr != null) {
                for (i in 0 until arr.length()) {
                    val o = arr.optJSONObject(i) ?: continue
                    screens.add(
                        RemoteScreenInfo(
                            id = optStringOrNull(o, "id") ?: "",
                            name = optStringOrNull(o, "name") ?: "Monitor ${i + 1}",
                            width = o.optInt("width", 1920),
                            height = o.optInt("height", 1080),
                            primary = o.optBoolean("isPrimary", o.optBoolean("primary", i == 0)),
                        ),
                    )
                }
            }
            return screens
        }

        fun evaluateAuthHello(
            authenticated: Boolean,
            promptOpen: Boolean,
            existingNonceB64: String?,
            existingPubKey: String?,
            incomingPubKey: String,
        ): AuthHelloAction {
            if (authenticated || promptOpen) return AuthHelloAction.IGNORE
            if (existingNonceB64 != null && existingPubKey == incomingPubKey) {
                return AuthHelloAction.RESEND_SAME_CHALLENGE
            }
            return AuthHelloAction.NEW_CHALLENGE
        }

        fun shouldIgnoreSignalingBye(
            isHost: Boolean,
            currentPeerId: String?,
            incomingPeerId: String,
        ): Boolean {
            if (currentPeerId == null) return true
            if (currentPeerId != incomingPeerId) return true
            return false
        }

        fun rewriteVideoDirectionInSdp(sdp: String, direction: String): String {
            if (sdp.isEmpty()) return sdp
            val normalized = direction.trim().removePrefix("a=")
            if (normalized.isEmpty()) return sdp
            val lineSep = if (sdp.contains("\r\n")) "\r\n" else "\n"
            val lines = sdp.split(lineSep).toMutableList()

            val mIndices = lines.indices.filter { lines[it].startsWith("m=") }
            val videoSectionBounds = mutableListOf<Pair<Int, Int>>()
            for ((idxPos, secStart) in mIndices.withIndex()) {
                if (!lines[secStart].startsWith("m=video ")) continue
                val secEnd = if (idxPos + 1 < mIndices.size) mIndices[idxPos + 1] else lines.size
                videoSectionBounds.add(secStart to secEnd)
            }
            if (videoSectionBounds.isEmpty()) return sdp

            val targetAttr = "a=$normalized"
            var modifiedAny = false
            for ((secStart, initialEnd) in videoSectionBounds.asReversed()) {
                val mParts = lines[secStart].split(" ")
                val port = mParts.getOrNull(1)?.toIntOrNull()
                if (port == 0) continue

                var foundDir = false
                for (i in (secStart + 1) until initialEnd) {
                    val trimmed = lines[i].trim()
                    if (
                        trimmed == "a=sendrecv" ||
                        trimmed == "a=recvonly" ||
                        trimmed == "a=inactive" ||
                        trimmed == "a=sendonly"
                    ) {
                        foundDir = true
                        if (trimmed != targetAttr) {
                            lines[i] = targetAttr
                            modifiedAny = true
                        }
                    }
                }
                if (!foundDir) {
                    var insertPos = initialEnd
                    while (insertPos > secStart + 1 && lines[insertPos - 1].isEmpty()) {
                        insertPos--
                    }
                    lines.add(insertPos, targetAttr)
                    modifiedAny = true
                }
            }
            return if (modifiedAny) lines.joinToString(lineSep) else sdp
        }

        fun preferH264InSdp(
            sdp: String,
            maxBitrateKbps: Int,
            forceVideoDirection: String? = null,
        ): String {
            if (sdp.isEmpty()) return sdp
            val baseSdp = if (forceVideoDirection != null) {
                rewriteVideoDirectionInSdp(sdp, forceVideoDirection)
            } else {
                sdp
            }
            val lineSep = if (baseSdp.contains("\r\n")) "\r\n" else "\n"
            val lines = baseSdp.split(lineSep).toMutableList()

            val mIndices = lines.indices.filter { lines[it].startsWith("m=") }
            val videoSectionBounds = mutableListOf<Pair<Int, Int>>()
            for ((idxPos, secStart) in mIndices.withIndex()) {
                if (!lines[secStart].startsWith("m=video ")) continue
                val secEnd = if (idxPos + 1 < mIndices.size) mIndices[idxPos + 1] else lines.size
                videoSectionBounds.add(secStart to secEnd)
            }
            if (videoSectionBounds.isEmpty()) return baseSdp

            val ptRegex = Regex("^a=rtpmap:(\\d+) H264/", RegexOption.IGNORE_CASE)
            val minKbps = (maxBitrateKbps / 4).coerceIn(600, 2000)
            val startKbps = maxBitrateKbps.coerceAtMost(8000)
            val bweParams =
                "x-google-min-bitrate=$minKbps;x-google-start-bitrate=$startKbps;x-google-max-bitrate=$maxBitrateKbps"
            var modifiedAny = false

            // Iterate bottom-to-top so insertions/deletions do not shift earlier section indices
            for ((secStart, initialEnd) in videoSectionBounds.asReversed()) {
                val mParts = lines[secStart].split(" ")
                val port = mParts.getOrNull(1)?.toIntOrNull()
                if (port == 0) continue

                var isInactive = false
                for (i in (secStart + 1) until initialEnd) {
                    if (lines[i].trim() == "a=inactive") {
                        isInactive = true
                        break
                    }
                }
                if (isInactive) continue

                val h264Pts = mutableListOf<String>()
                for (i in secStart until initialEnd) {
                    val m = ptRegex.find(lines[i])
                    if (m != null) h264Pts.add(m.groupValues[1])
                }
                if (h264Pts.isEmpty()) continue

                modifiedAny = true
                if (mParts.size > 3) {
                    val header = mParts.take(3)
                    val payloads = mParts.drop(3)
                    val reordered = h264Pts.filter { it in payloads } + payloads.filter { it !in h264Pts }
                    lines[secStart] = (header + reordered).joinToString(" ")
                }

                for (i in secStart until initialEnd) {
                    val line = lines[i]
                    if (line.startsWith("a=fmtp:")) {
                        val pt = line.substringAfter("a=fmtp:").substringBefore(" ")
                        if (pt in h264Pts && !line.contains("x-google-start-bitrate")) {
                            lines[i] = "$line;$bweParams"
                        }
                    }
                }

                var removedCount = 0
                for (i in (initialEnd - 1) downTo (secStart + 1)) {
                    if (lines[i].startsWith("b=AS:")) {
                        lines.removeAt(i)
                        removedCount++
                    }
                }
                val adjustedEnd = initialEnd - removedCount
                val cLineIdx = ((secStart + 1) until adjustedEnd).firstOrNull { lines[it].startsWith("c=") }
                val insertAt = if (cLineIdx != null) cLineIdx + 1 else secStart + 1
                lines.add(insertAt, "b=AS:$maxBitrateKbps")
            }

            return if (modifiedAny) lines.joinToString(lineSep) else baseSdp
        }

        fun ensureFactoryInit(context: Context) {
            if (!factoryInitialized) {
                PeerConnectionFactory.initialize(
                    PeerConnectionFactory.InitializationOptions.builder(context.applicationContext)
                        .setEnableInternalTracer(false)
                        .setFieldTrials(
                            "WebRTC-Bwe-IgnoreDelayBasedBwe/Enabled/WebRTC-Pacer-DynamicPadding/Disabled/",
                        )
                        .createInitializationOptions(),
                )
                factoryInitialized = true
            }
        }

        fun createSharedFactory(context: Context, eglBase: EglBase): PeerConnectionFactory {
            ensureFactoryInit(context)
            val audioModule = JavaAudioDeviceModule.builder(context)
                .setUseHardwareAcousticEchoCanceler(true)
                .setUseHardwareNoiseSuppressor(true)
                .createAudioDeviceModule()
            val encoderFactory = createUniversalVideoEncoderFactory(eglBase.eglBaseContext)
            val decoderFactory = createUniversalVideoDecoderFactory(eglBase.eglBaseContext)
            return PeerConnectionFactory.builder()
                .setAudioDeviceModule(audioModule)
                .setVideoEncoderFactory(encoderFactory)
                .setVideoDecoderFactory(decoderFactory)
                .createPeerConnectionFactory()
        }

        fun createSharedScreenCapture(
            context: Context,
            eglBase: EglBase,
            factory: PeerConnectionFactory,
            mediaProjectionIntent: Intent,
            onProjectionStopped: () -> Unit,
        ): SharedScreenCapture {
            val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager
            val dm = DisplayMetrics()
            @Suppress("DEPRECATION")
            wm.defaultDisplay.getRealMetrics(dm)
            val w = dm.widthPixels.coerceAtLeast(320)
            val h = dm.heightPixels.coerceAtLeast(320)
            val uiMode = context.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
            val isTv = uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
            val longEdge = maxOf(w, h)
            val shortEdge = minOf(w, h)
            // Initialize VirtualDisplay up to 1080p on TV when display supports >= 1080p so
            // adaptOutputFormat can switch cleanly between 720p ("auto") and 1080p without
            // ever calling changeCaptureFormat().
            val captureScale = if (isTv) {
                minOf(1.0, 1080.0 / shortEdge, 1920.0 / longEdge)
            } else {
                minOf(1.0, 1080.0 / shortEdge, 2400.0 / longEdge)
            }
            val capW = (((w * captureScale).toInt() / 16) * 16).coerceAtLeast(320)
            val capH = (((h * captureScale).toInt() / 16) * 16).coerceAtLeast(320)

            val autoScale = if (isTv) {
                minOf(1.0, 720.0 / shortEdge, 1280.0 / longEdge)
            } else {
                captureScale
            }
            val autoW = (((w * autoScale).toInt() / 16) * 16).coerceAtLeast(320)
            val autoH = (((h * autoScale).toInt() / 16) * 16).coerceAtLeast(320)

            val targetFps = if (isTv) 30 else 60
            DiagLog.init(context.applicationContext)
            DiagLog.log(
                "HOST",
                "SharedScreenCapture start native=${w}x${h} cap=${capW}x${capH} auto=${autoW}x${autoH} fps=$targetFps tv=$isTv",
            )
            val capturer = ScreenCapturerAndroid(mediaProjectionIntent, object : MediaProjection.Callback() {
                override fun onStop() {
                    DiagLog.log("HOST", "SharedScreenCapture onStop")
                    onProjectionStopped()
                }
            })
            val sth = SurfaceTextureHelper.create("DirectDeskCapture", eglBase.eglBaseContext)
            val vs = factory.createVideoSource(capturer.isScreencast)
            val keepalive = KeepaliveCapturerObserver(vs.capturerObserver, sth)
            capturer.initialize(sth, context, keepalive)
            vs.adaptOutputFormat(
                maxOf(autoW, autoH),
                minOf(autoW, autoH),
                minOf(autoW, autoH),
                maxOf(autoW, autoH),
                targetFps,
            )
            capturer.startCapture(capW, capH, targetFps)
            return SharedScreenCapture(
                eglBase = eglBase,
                factory = factory,
                capturer = capturer,
                surfaceTextureHelper = sth,
                videoSource = vs,
                keepaliveObserver = keepalive,
                nativeScreenW = w,
                nativeScreenH = h,
            )
        }
    }

    private fun roleTag(): String = role.uppercase()

    private fun isAndroidTv(): Boolean {
        val uiMode = context.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    private fun platformName(): String = if (isAndroidTv()) "android_tv" else "android"

    private fun buildFactory(): PeerConnectionFactory {
        sharedCapture?.let { return it.factory }
        return createSharedFactory(context, eglBase)
    }

    private fun resetIceCounters() {
        txHostCands = 0
        txSrflxCands = 0
        txPrflxCands = 0
        txRelayCands = 0
        rxHostCands = 0
        rxSrflxCands = 0
        rxPrflxCands = 0
        rxRelayCands = 0
    }

    private fun recordIceCandidate(isTx: Boolean, candidateSdp: String) {
        when (DiagLog.classifyCandidate(candidateSdp)) {
            "host" -> if (isTx) txHostCands++ else rxHostCands++
            "srflx" -> if (isTx) txSrflxCands++ else rxSrflxCands++
            "prflx" -> if (isTx) txPrflxCands++ else rxPrflxCands++
            "relay" -> if (isTx) txRelayCands++ else rxRelayCands++
        }
    }

    private fun iceTrickleSummary(): String =
        "ice_trickle tx(h=$txHostCands,s=$txSrflxCands,p=$txPrflxCands,r=$txRelayCands) " +
            "rx(h=$rxHostCands,s=$rxSrflxCands,p=$rxPrflxCands,r=$rxRelayCands)"

    private fun logSelectedCandidatePair(pc: PeerConnection) {
        try {
            pc.getStats { report ->
                if (closed) return@getStats
                var localId: String? = null
                var remoteId: String? = null
                for (stats in report.statsMap.values) {
                    if (stats.type == "candidate-pair") {
                        val state = stats.members["state"]?.toString()
                        val nominated = stats.members["nominated"] as? Boolean ?: false
                        if (state == "succeeded" && nominated) {
                            localId = stats.members["localCandidateId"]?.toString()
                            remoteId = stats.members["remoteCandidateId"]?.toString()
                            break
                        }
                    }
                }
                if (localId != null && remoteId != null) {
                    val lStat = report.statsMap[localId]
                    val rStat = report.statsMap[remoteId]
                    val lTyp = lStat?.members?.get("candidateType")?.toString() ?: "?"
                    val lProto = lStat?.members?.get("protocol")?.toString() ?: "?"
                    val rTyp = rStat?.members?.get("candidateType")?.toString() ?: "?"
                    val rProto = rStat?.members?.get("protocol")?.toString() ?: "?"
                    DiagLog.log(roleTag(), "ice_selected_pair local=$lTyp/$lProto remote=$rTyp/$rProto")
                }
            }
        } catch (_: Exception) {
        }
    }

    private fun cancelUnauthWatchdog() {
        unauthWatchdogRunnable?.let { mainHandler.removeCallbacks(it) }
        unauthWatchdogRunnable = null
    }

    private fun restoreHostReadyState() {
        if (closed) return
        if (lastRelaysOpen > 0) {
            listener.onStateChanged("Готов к приёму (релеи: $lastRelaysOpen/$lastRelaysTotal)")
        } else {
            listener.onStateChanged("Ожидание подключения (Nostr P2P)...")
        }
    }

    private fun buildIceServers(): List<PeerConnection.IceServer> {
        val list = mutableListOf(
            PeerConnection.IceServer.builder("stun:stun.l.google.com:19302").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun1.l.google.com:19302").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun.cloudflare.com:3478").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun.cloudflare.com:443").createIceServer(),
        )
        var turnCount = 0
        var hasCustomTurn = false
        configStore.getTurnConfig()?.let { (rawUrl, user, pass) ->
            if (TurnCredentialsFetcher.isHttpsEndpoint(rawUrl)) {
                val dynamicServers = TurnCredentialsFetcher.getTurnIceServersFromEndpoint(rawUrl, pass)
                if (dynamicServers.isNotEmpty()) {
                    turnCount += dynamicServers.size
                    hasCustomTurn = true
                    list.addAll(dynamicServers)
                }
            } else {
                val urls = TurnCredentialsFetcher.parseCustomTurnUrls(rawUrl)
                if (urls.isNotEmpty()) {
                    val builder = PeerConnection.IceServer.builder(urls)
                    if (user.isNotBlank()) builder.setUsername(user.trim())
                    if (pass.isNotBlank()) builder.setPassword(pass.trim())
                    list.add(builder.createIceServer())
                    if (urls.any { it.startsWith("turn:") || it.startsWith("turns:") }) {
                        turnCount++
                        hasCustomTurn = true
                    }
                }
            }
        }
        DiagLog.log(roleTag(), "ice_cfg servers=${list.size} turn=$turnCount custom=$hasCustomTurn")
        return list
    }

    private fun resetStaleUnauthenticatedHostPc() {
        cancelUnauthWatchdog()
        DiagLog.log(roleTag(), "reset_stale_unauth_pc")
        try {
            controlChannel?.close()
        } catch (_: Exception) {
        }
        controlChannel = null
        try {
            fileChannel?.close()
        } catch (_: Exception) {
        }
        fileChannel = null
        try {
            peerConnection?.close()
        } catch (_: Exception) {
        }
        peerConnection = null
        pendingIce.clear()
        pendingOutgoingIce.clear()
        initialSdpSent = false
        hostChallengeNonceB64 = null
        hostPeerHello = null
        hostPromptOpen = false
        resetIceCounters()
    }

    private fun prepareHostPeer(peerId: String): Boolean {
        if (hostAuthenticated) {
            return remotePeerSessionId == null || remotePeerSessionId == peerId
        }
        if (remotePeerSessionId != null && remotePeerSessionId != peerId) {
            resetStaleUnauthenticatedHostPc()
        }
        remotePeerSessionId = peerId
        return true
    }

    fun startHost() {
        DiagLog.init(context.applicationContext)
        DiagLog.startSession(context, roleTag())
        DiagLog.log(
            roleTag(),
            "start_host sharedCapture=${sharedCapture != null} codecs=${describeAvailableVideoCodecs()}",
        )
        configStore.getTurnConfig()?.let { (rawUrl, _, pass) ->
            if (TurnCredentialsFetcher.isHttpsEndpoint(rawUrl)) {
                TurnCredentialsFetcher.prefetchEndpointAsync(rawUrl, pass)
            }
        }
        listener.onStateChanged("Ожидание подключения (Nostr P2P)...")
        signaling = NostrSignalingClient(
            role = "host",
            targetRoomDeviceId = configStore.deviceId,
            relays = configStore.getRelays(),
            onRelayStatus = { open, total ->
                lastRelaysOpen = open
                lastRelaysTotal = total
                if (open != lastLoggedRelaysOpen) {
                    lastLoggedRelaysOpen = open
                    DiagLog.log(roleTag(), "relays open=$open/$total")
                }
                if (remotePeerSessionId == null && !closed) {
                    listener.onStateChanged("Готов к приёму (релеи: $open/$total)")
                }
            },
            onPeerReady = { peerId ->
                runOnExecutor {
                    DiagLog.log(roleTag(), "peer_ready peer=${peerId.take(6)} auth=$hostAuthenticated")
                    if (!prepareHostPeer(peerId)) return@runOnExecutor
                    listener.onStateChanged("Входящий P2P-запрос...")
                    ensurePeerConnection()
                }
            },
            onPayload = { peerId, payload ->
                runOnExecutor { handleSignalingPayload(peerId, payload) }
            },
        )
        signaling?.start()
    }

    fun startClient(targetDeviceId: String, password: String) {
        clientPassword = password
        clientAuthMode = if (password.trim().isNotEmpty()) "password" else "prompt"
        DiagLog.init(context.applicationContext)
        DiagLog.startSession(context, roleTag())
        DiagLog.log(
            roleTag(),
            "start_client authMode=$clientAuthMode codecs=${describeAvailableVideoCodecs()}",
        )
        listener.onStateChanged("Поиск устройства по коду...")
        signaling = NostrSignalingClient(
            role = "client",
            targetRoomDeviceId = targetDeviceId,
            relays = configStore.getRelays(),
            onRelayStatus = { open, total ->
                if (open != lastLoggedRelaysOpen) {
                    lastLoggedRelaysOpen = open
                    DiagLog.log(roleTag(), "relays open=$open/$total")
                }
            },
            onPeerReady = { peerId ->
                runOnExecutor {
                    if (remotePeerSessionId != null && remotePeerSessionId != peerId) return@runOnExecutor
                    remotePeerSessionId = peerId
                    DiagLog.log(roleTag(), "peer_ready peer=${peerId.take(6)}")
                    listener.onStateChanged("Устройство найдено, настройка P2P...")
                    ensurePeerConnection()
                    setupClientChannelsAndOffer()
                }
            },
            onPayload = { peerId, payload ->
                runOnExecutor { handleSignalingPayload(peerId, payload) }
            },
        )
        signaling?.start()
    }

    private fun ensurePeerConnection(): PeerConnection {
        peerConnection?.let { return it }
        resetIceCounters()
        val f = factory ?: buildFactory().also { factory = it }
        val rtcConfig = PeerConnection.RTCConfiguration(buildIceServers()).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
            iceCandidatePoolSize = 4
        }

        val pc = f.createPeerConnection(rtcConfig, object : PeerConnection.Observer {
            override fun onIceCandidate(candidate: IceCandidate) {
                runOnExecutor {
                    if (peerConnection == null) return@runOnExecutor
                    if (candidate.sdp.isNotBlank()) {
                        recordIceCandidate(isTx = true, candidate.sdp)
                    }
                    if (!initialSdpSent) {
                        pendingOutgoingIce.add(candidate)
                        return@runOnExecutor
                    }
                    val peerId = remotePeerSessionId ?: return@runOnExecutor
                    sendIceCandidate(peerId, candidate)
                }
            }

            override fun onConnectionChange(newState: PeerConnection.PeerConnectionState) {
                DiagLog.log(roleTag(), "pc_state=$newState")
                if (closed) return
                when (newState) {
                    PeerConnection.PeerConnectionState.CONNECTED -> {
                        cancelUnauthWatchdog()
                        runOnExecutor {
                            val activePc = peerConnection ?: return@runOnExecutor
                            DiagLog.log(roleTag(), iceTrickleSummary())
                            logSelectedCandidatePair(activePc)
                        }
                        listener.onStateChanged("Прямое P2P-соединение активно")
                        signaling?.close()
                        mainHandler.post { startStatsPolling() }
                    }
                    PeerConnection.PeerConnectionState.FAILED -> {
                        runOnExecutor {
                            DiagLog.log(roleTag(), iceTrickleSummary())
                            if (role == "host" && !hostAuthenticated) {
                                DiagLog.log(roleTag(), "unauth_pc_failed_reset")
                                resetStaleUnauthenticatedHostPc()
                                remotePeerSessionId = null
                                restoreHostReadyState()
                            } else {
                                close("Соединение потеряно")
                            }
                        }
                    }
                    PeerConnection.PeerConnectionState.DISCONNECTED -> {
                        mainHandler.postDelayed({
                            runOnExecutor {
                                val cur = peerConnection?.connectionState()
                                if (cur == PeerConnection.PeerConnectionState.DISCONNECTED ||
                                    cur == PeerConnection.PeerConnectionState.FAILED
                                ) {
                                    if (role == "host" && !hostAuthenticated) {
                                        resetStaleUnauthenticatedHostPc()
                                        remotePeerSessionId = null
                                        restoreHostReadyState()
                                    } else {
                                        close("Соединение потеряно")
                                    }
                                }
                            }
                        }, 8000L)
                    }
                    else -> {}
                }
            }

            override fun onDataChannel(dc: DataChannel) {
                DiagLog.log(roleTag(), "dc_rx label=${dc.label()} state=${dc.state()}")
                attachDataChannel(dc)
            }

            override fun onTrack(transceiver: RtpTransceiver) {
                val track = transceiver.receiver.track()
                DiagLog.log(
                    roleTag(),
                    "onTrack mid=${transceiver.mid} kind=${track?.kind()} id=${track?.id()} dir=${transceiver.direction}",
                )
                if (track is VideoTrack) {
                    listener.onRemoteVideoTrack(track)
                } else if (track is AudioTrack) {
                    remoteAudioTrack = track
                    track.setEnabled(!audioMuted)
                    listener.onRemoteAudioStateChanged(true)
                }
            }

            override fun onSignalingChange(s: PeerConnection.SignalingState) {
                DiagLog.log(roleTag(), "sig_state=$s")
            }

            override fun onIceConnectionChange(s: PeerConnection.IceConnectionState) {
                DiagLog.log(roleTag(), "ice_state=$s")
            }

            override fun onIceConnectionReceivingChange(b: Boolean) {}

            override fun onIceGatheringChange(s: PeerConnection.IceGatheringState) {
                DiagLog.log(roleTag(), "ice_gathering=$s")
            }
            override fun onIceCandidatesRemoved(candidates: Array<out IceCandidate>) {}
            override fun onAddStream(stream: MediaStream) {}
            override fun onRemoveStream(stream: MediaStream) {}
            override fun onRenegotiationNeeded() {}
            override fun onAddTrack(receiver: RtpReceiver, streams: Array<out MediaStream>) {}
        }) ?: error("Failed to create PeerConnection")

        if (role == "client") {
            pc.addTransceiver(
                MediaStreamTrack.MediaType.MEDIA_TYPE_VIDEO,
                RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
            )
            pc.addTransceiver(
                MediaStreamTrack.MediaType.MEDIA_TYPE_AUDIO,
                RtpTransceiver.RtpTransceiverInit(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY),
            )
        }

        peerConnection = pc
        if (role == "host" && !hostAuthenticated) {
            cancelUnauthWatchdog()
            val expectedPc = pc
            val wd = Runnable {
                runOnExecutor {
                    if (closed || peerConnection !== expectedPc) return@runOnExecutor
                    if (!hostAuthenticated && !hostPromptOpen &&
                        expectedPc.connectionState() != PeerConnection.PeerConnectionState.CONNECTED
                    ) {
                        DiagLog.log(roleTag(), "unauth_handshake_timeout ${iceTrickleSummary()}")
                        resetStaleUnauthenticatedHostPc()
                        remotePeerSessionId = null
                        restoreHostReadyState()
                    }
                }
            }
            unauthWatchdogRunnable = wd
            mainHandler.postDelayed(wd, 25_000L)
        }
        return pc
    }

    private fun setLocalDescriptionWithFallback(
        pc: PeerConnection,
        primary: SessionDescription,
        fallback: SessionDescription,
        label: String = "sdp",
        errorPrefix: String = "SDP local error",
        onSuccess: (SessionDescription) -> Unit,
    ) {
        pc.setLocalDescription(object : SimpleSdpObserver() {
            override fun onSetSuccess() {
                runOnExecutor {
                    if (peerConnection !== pc) return@runOnExecutor
                    DiagLog.log(
                        roleTag(),
                        "set_local_ok($label) ${DiagLog.summarizeSdp(primary.description)}",
                    )
                    onSuccess(primary)
                }
            }

            override fun onSetFailure(error: String) {
                runOnExecutor {
                    if (peerConnection !== pc) return@runOnExecutor
                    if (primary.description == fallback.description) {
                        DiagLog.log(roleTag(), "set_local_err($label) $error")
                        listener.onStateChanged("$errorPrefix: $error")
                        return@runOnExecutor
                    }
                    DiagLog.log(roleTag(), "set_local_err($label) primary=$error -> fallback")
                    pc.setLocalDescription(object : SimpleSdpObserver() {
                        override fun onSetSuccess() {
                            runOnExecutor {
                                if (peerConnection !== pc) return@runOnExecutor
                                DiagLog.log(
                                    roleTag(),
                                    "set_local_ok($label/fallback) ${DiagLog.summarizeSdp(fallback.description)}",
                                )
                                onSuccess(fallback)
                            }
                        }

                        override fun onSetFailure(fallbackError: String) {
                            runOnExecutor {
                                DiagLog.log(roleTag(), "set_local_err($label/fallback) $fallbackError")
                                listener.onStateChanged("$errorPrefix: $fallbackError")
                            }
                        }
                    }, fallback)
                }
            }
        }, primary)
    }

    private fun sendIceCandidate(peerId: String, candidate: IceCandidate) {
        if (candidate.sdp.isBlank()) return
        val msg = JSONObject().apply {
            put("type", "ice")
            put("candidate", candidate.sdp)
            if (candidate.sdpMid.isNotEmpty()) put("sdpMid", candidate.sdpMid)
            put("sdpMLineIndex", candidate.sdpMLineIndex)
        }
        signaling?.sendEncrypted(peerId, msg)
    }

    private fun flushPendingOutgoingIce(peerId: String) {
        if (pendingOutgoingIce.isEmpty()) return
        for (cand in pendingOutgoingIce) {
            sendIceCandidate(peerId, cand)
        }
        pendingOutgoingIce.clear()
    }

    private fun setupClientChannelsAndOffer() {
        val pc = peerConnection ?: return
        val ctrl = pc.createDataChannel("control", DataChannel.Init().apply { ordered = true })
        val file = pc.createDataChannel("file", DataChannel.Init().apply { ordered = true })
        attachDataChannel(ctrl)
        attachDataChannel(file)

        pc.createOffer(object : SimpleSdpObserver() {
            override fun onCreateSuccess(sdp: SessionDescription) {
                runOnExecutor {
                    if (peerConnection !== pc) return@runOnExecutor
                    val tuned = SessionDescription(sdp.type, preferH264InSdp(sdp.description, 8000))
                    setLocalDescriptionWithFallback(pc, tuned, sdp, label = "offer") { applied ->
                        val peerId = remotePeerSessionId ?: return@setLocalDescriptionWithFallback
                        DiagLog.log(roleTag(), "offer_tx ${DiagLog.summarizeSdp(applied.description)}")
                        signaling?.sendEncrypted(
                            peerId,
                            JSONObject().apply {
                                put("type", "offer")
                                put("sdp", applied.description)
                            },
                        )
                        initialSdpSent = true
                        flushPendingOutgoingIce(peerId)
                    }
                }
            }

            override fun onCreateFailure(error: String) {
                runOnExecutor {
                    DiagLog.log(roleTag(), "create_offer_err=$error")
                    listener.onStateChanged("SDP offer error: $error")
                }
            }
        }, MediaConstraints())
    }

    private fun attachDataChannel(dc: DataChannel) {
        if (dc.label() == "control") {
            controlChannel = dc
            dc.registerObserver(object : DataChannel.Observer {
                override fun onBufferedAmountChange(prev: Long) {}
                override fun onStateChange() {
                    val state = dc.state()
                    if (state == DataChannel.State.OPEN) {
                        DiagLog.log(roleTag(), "control_dc_open")
                        if (role == "client") {
                            sendAuthHello()
                            scheduleAuthHelloRetry(1)
                        }
                    } else if (state == DataChannel.State.CLOSED) {
                        DiagLog.log(roleTag(), "control_dc_closed")
                    }
                }

                override fun onMessage(buffer: DataChannel.Buffer) {
                    if (buffer.binary) return
                    val bytes = ByteArray(buffer.data.remaining())
                    buffer.data.get(bytes)
                    val pkt = try {
                        JSONObject(String(bytes, Charsets.UTF_8))
                    } catch (_: Exception) {
                        return
                    }
                    runOnExecutor {
                        if (role == "client") handleClientControl(pkt) else handleHostControl(pkt)
                    }
                }
            })
        } else if (dc.label() == "file") {
            fileChannel = dc
            dc.registerObserver(object : DataChannel.Observer {
                override fun onBufferedAmountChange(prev: Long) {}
                override fun onStateChange() {}
                override fun onMessage(buffer: DataChannel.Buffer) {
                    if (!buffer.binary) return
                    val frame = try {
                        FileFrameCodec.decode(buffer.data)
                    } catch (_: Exception) {
                        return
                    }
                    val active = activeIncomingFiles[frame.transferId] ?: return
                    val progress = active.addChunk(frame)
                    listener.onFileProgress(active.fileName, false, progress.toFloat())
                    if (frame.eof) {
                        activeIncomingFiles.remove(frame.transferId)
                        try {
                            val saved = active.finalizeFile()
                            listener.onFileProgress(active.fileName, false, 1.0f)
                            listener.onFileReceived(saved)
                        } catch (_: Exception) {
                            active.abort()
                        }
                    }
                }
            })
        }
    }

    private fun runOnExecutor(block: () -> Unit) {
        if (closed || executor.isShutdown) return
        try {
            executor.execute {
                if (!closed) block()
            }
        } catch (_: Exception) {
        }
    }

    private fun handleSignalingPayload(peerId: String, payload: JSONObject) {
        if (closed) return
        if (payload.optString("type") == "bye") {
            val ignored = shouldIgnoreSignalingBye(role == "host", remotePeerSessionId, peerId)
            DiagLog.log(roleTag(), "signaling_bye peer=${peerId.take(6)} ignored=$ignored")
            if (!ignored) {
                if (role == "host" && !hostAuthenticated) {
                    DiagLog.log(roleTag(), "unauth_bye_reset")
                    resetStaleUnauthenticatedHostPc()
                    remotePeerSessionId = null
                    restoreHostReadyState()
                } else {
                    close(optStringOrNull(payload, "reason") ?: "Сеанс завершён")
                }
            }
            return
        }
        if (role == "host") {
            if (!prepareHostPeer(peerId)) return
        } else {
            if (remotePeerSessionId != null && remotePeerSessionId != peerId) return
            remotePeerSessionId = peerId
        }
        val pc = ensurePeerConnection()
        when (payload.optString("type")) {
            "offer" -> if (role == "host") {
                val sdpStr = optStringOrNull(payload, "sdp") ?: return
                DiagLog.log(roleTag(), "offer_rx ${DiagLog.summarizeSdp(sdpStr)}")
                val sdp = SessionDescription(SessionDescription.Type.OFFER, sdpStr)
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        runOnExecutor {
                            if (peerConnection !== pc) return@runOnExecutor
                            DiagLog.log(roleTag(), "set_remote_ok(offer)")
                            drainPendingIce(pc)
                            pc.createAnswer(object : SimpleSdpObserver() {
                                override fun onCreateSuccess(ans: SessionDescription) {
                                    runOnExecutor {
                                        if (peerConnection !== pc) return@runOnExecutor
                                        val tuned = SessionDescription(
                                            ans.type,
                                            preferH264InSdp(ans.description, 10_000),
                                        )
                                        setLocalDescriptionWithFallback(pc, tuned, ans, label = "answer") { applied ->
                                            DiagLog.log(
                                                roleTag(),
                                                "answer_tx ${DiagLog.summarizeSdp(applied.description)}",
                                            )
                                            signaling?.sendEncrypted(
                                                peerId,
                                                JSONObject().apply {
                                                    put("type", "answer")
                                                    put("sdp", applied.description)
                                                },
                                            )
                                            initialSdpSent = true
                                            flushPendingOutgoingIce(peerId)
                                        }
                                    }
                                }

                                override fun onCreateFailure(error: String) {
                                    runOnExecutor {
                                        DiagLog.log(roleTag(), "create_answer_err=$error")
                                        listener.onStateChanged("SDP answer error: $error")
                                    }
                                }
                            }, MediaConstraints())
                        }
                    }

                    override fun onSetFailure(error: String) {
                        runOnExecutor {
                            DiagLog.log(roleTag(), "set_remote_err(offer) $error")
                            listener.onStateChanged("Remote offer error: $error")
                        }
                    }
                }, sdp)
            }
            "answer" -> if (role == "client") {
                val sdpStr = optStringOrNull(payload, "sdp") ?: return
                DiagLog.log(roleTag(), "answer_rx ${DiagLog.summarizeSdp(sdpStr)}")
                val sdp = SessionDescription(SessionDescription.Type.ANSWER, sdpStr)
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        runOnExecutor {
                            if (peerConnection !== pc) return@runOnExecutor
                            DiagLog.log(roleTag(), "set_remote_ok(answer)")
                            drainPendingIce(pc)
                        }
                    }

                    override fun onSetFailure(error: String) {
                        runOnExecutor {
                            DiagLog.log(roleTag(), "set_remote_err(answer) $error")
                            listener.onStateChanged("Remote answer error: $error")
                        }
                    }
                }, sdp)
            }
            "ice" -> {
                val candidateStr = optStringOrNull(payload, "candidate") ?: return
                recordIceCandidate(isTx = false, candidateStr)
                val sdpMid = optStringOrNull(payload, "sdpMid") ?: ""
                val sdpMLineIndex = if (payload.has("sdpMLineIndex") && !payload.isNull("sdpMLineIndex")) {
                    payload.optInt("sdpMLineIndex", 0)
                } else {
                    0
                }
                val cand = IceCandidate(sdpMid, sdpMLineIndex, candidateStr)
                if (pc.remoteDescription != null) {
                    pc.addIceCandidate(cand)
                } else {
                    pendingIce.add(cand)
                }
            }
        }
    }

    private fun drainPendingIce(pc: PeerConnection) {
        for (c in pendingIce) pc.addIceCandidate(c)
        pendingIce.clear()
    }

    private fun sendAuthHello() {
        DiagLog.log(roleTag(), "auth_hello tx mode=$clientAuthMode")
        sendControl(
            JSONObject().apply {
                put("type", "auth_hello")
                put("deviceId", configStore.deviceId)
                put("deviceName", configStore.deviceName)
                put("pubKeySpkiB64", identity.pubKeySpkiB64)
                put("authMode", clientAuthMode)
            },
        )
    }

    private fun scheduleAuthHelloRetry(attempt: Int) {
        if (attempt > 8 || closed || gotAuthChallenge) return
        mainHandler.postDelayed({
            runOnExecutor {
                if (!gotAuthChallenge) {
                    sendAuthHello()
                    scheduleAuthHelloRetry(attempt + 1)
                }
            }
        }, 1000L)
    }

    fun sendSelectScreen(screenId: String) {
        sendControl(
            JSONObject().apply {
                put("type", "select_screen")
                put("screenId", screenId)
            },
        )
    }

    fun sendStreamConfig(preset: String, maxFps: Int = 60) {
        sendControl(
            JSONObject().apply {
                put("type", "set_stream_config")
                put("preset", preset)
                put("maxFps", maxFps)
            },
        )
    }

    fun sendMouseMove(xNorm: Double, yNorm: Double) {
        sendControl(
            JSONObject().apply {
                put("type", "mouse_move")
                put("xNorm", xNorm)
                put("yNorm", yNorm)
            },
        )
    }

    fun sendMouseButton(button: String, down: Boolean, xNorm: Double, yNorm: Double) {
        sendControl(
            JSONObject().apply {
                put("type", "mouse_button")
                put("button", button)
                put("down", down)
                put("xNorm", xNorm)
                put("yNorm", yNorm)
            },
        )
    }

    fun sendMouseWheel(deltaX: Double, deltaY: Double) {
        sendControl(
            JSONObject().apply {
                put("type", "mouse_wheel")
                put("deltaX", deltaX)
                put("deltaY", deltaY)
            },
        )
    }

    fun sendKeyEvent(
        code: String,
        key: String,
        down: Boolean,
        ctrl: Boolean = false,
        alt: Boolean = false,
        shift: Boolean = false,
        meta: Boolean = false,
    ) {
        sendControl(
            JSONObject().apply {
                put("type", "key_event")
                put("code", code)
                put("key", key)
                put("down", down)
                put("ctrl", ctrl)
                put("alt", alt)
                put("shift", shift)
                put("meta", meta)
            },
        )
    }

    fun sendTextInput(text: String) {
        if (text.isEmpty()) return
        sendControl(
            JSONObject().apply {
                put("type", "text_input")
                put("text", text)
            },
        )
    }

    fun setAudioMuted(muted: Boolean) {
        audioMuted = muted
        remoteAudioTrack?.setEnabled(!muted)
    }

    fun sendClipboardSync(text: String) {
        if (text.isEmpty()) return
        sendControl(
            JSONObject().apply {
                put("type", "clipboard_sync")
                put("text", text)
            },
        )
    }

    fun sendAndroidNav(action: String) {
        sendControl(
            JSONObject().apply {
                put("type", "android_nav")
                put("action", action)
            },
        )
    }

    fun sendFile(fileName: String, bytes: ByteArray) {
        if (closed) return
        val cleanName = IncomingFileTransfer.sanitizeFileName(fileName)
        val transferId = UUID.randomUUID().toString()
        val sha256 = Bip340Schnorr.toHex(E2eeCrypto.sha256(bytes))
        outgoingFiles[transferId] = cleanName to bytes
        sendControl(
            JSONObject().apply {
                put("type", "file_offer")
                put("transferId", transferId)
                put("name", cleanName)
                put("size", bytes.size.toLong())
                put("sha256", sha256)
            },
        )
    }

    fun sendControl(pkt: JSONObject) {
        val dc = controlChannel ?: return
        if (dc.state() != DataChannel.State.OPEN) return
        val bytes = pkt.toString().toByteArray(Charsets.UTF_8)
        dc.send(DataChannel.Buffer(ByteBuffer.wrap(bytes), false))
    }

    private fun handleIncomingFileOffer(pkt: JSONObject) {
        val tid = optStringOrNull(pkt, "transferId") ?: return
        val name = optStringOrNull(pkt, "name") ?: "file.bin"
        val size = pkt.optLong("size", 0L)
        val sha256 = optStringOrNull(pkt, "sha256") ?: return
        activeIncomingFiles[tid] = IncomingFileTransfer(
            transferId = tid,
            fileName = name,
            expectedSize = size,
            expectedSha256 = sha256,
            context = context,
        )
        sendControl(
            JSONObject().apply {
                put("type", "file_accept")
                put("transferId", tid)
                put("accepted", true)
            },
        )
    }

    private fun handleIncomingFileAccept(pkt: JSONObject) {
        val tid = optStringOrNull(pkt, "transferId") ?: return
        val accepted = pkt.optBoolean("accepted", false)
        val pending = outgoingFiles.remove(tid) ?: return
        if (!accepted) return
        val (fileName, bytes) = pending
        val sha256 = Bip340Schnorr.toHex(E2eeCrypto.sha256(bytes))
        if (closed || fileSendExecutor.isShutdown) return
        try {
            fileSendExecutor.execute {
                val dc = fileChannel ?: return@execute
                val frames = FileFrameCodec.chunkBytesForTransfer(tid, bytes, sha256)
                for ((frame, offset, total) in frames) {
                    if (closed || dc.state() != DataChannel.State.OPEN) break
                    while (!closed && dc.state() == DataChannel.State.OPEN && dc.bufferedAmount() > 1024L * 1024L) {
                        try {
                            Thread.sleep(10L)
                        } catch (_: InterruptedException) {
                            return@execute
                        }
                    }
                    if (closed || dc.state() != DataChannel.State.OPEN) break
                    dc.send(DataChannel.Buffer(ByteBuffer.wrap(frame), true))
                    val progress = if (total > 0L) (offset.toFloat() / total.toFloat()).coerceIn(0f, 1f) else 1f
                    listener.onFileProgress(fileName, true, progress)
                }
            }
        } catch (_: Exception) {
        }
    }

    private fun handleClientControl(pkt: JSONObject) {
        when (pkt.optString("type")) {
            "auth_challenge" -> {
                gotAuthChallenge = true
                DiagLog.log(
                    roleTag(),
                    "auth_challenge rx requirePassword=${pkt.optBoolean("requirePassword", false)}",
                )
                val nonceB64 = pkt.getString("nonceB64")
                val nonceBytes = E2eeCrypto.b64Decode(nonceB64)
                val sigB64 = E2eeCrypto.signWithIdentity(identity.privKeyPkcs8B64, nonceBytes)
                var hmacB64: String? = null
                val saltB64 = optStringOrNull(pkt, "saltB64")
                if (clientPassword.isNotEmpty() && saltB64 != null && pkt.has("iterations") && !pkt.isNull("iterations")) {
                    val salt = E2eeCrypto.b64Decode(saltB64)
                    val iters = pkt.optInt("iterations", 0)
                    if (iters > 0) {
                        val verifier = E2eeCrypto.derivePasswordVerifier(clientPassword, salt, iters)
                        hmacB64 = E2eeCrypto.computeChallengeHmac(verifier, nonceBytes)
                    }
                }
                sendControl(
                    JSONObject().apply {
                        put("type", "auth_response")
                        if (hmacB64 != null) put("hmacB64", hmacB64)
                        put("signatureB64", sigB64)
                    },
                )
            }
            "auth_result" -> {
                if (pkt.optBoolean("ok")) {
                    clientAuthenticated = true
                    val screens = parseAuthResultScreens(pkt.optJSONArray("screens"))
                    val platform = optStringOrNull(pkt, "platform") ?: "windows"
                    DiagLog.log(
                        roleTag(),
                        "auth_result rx ok=true platform=$platform screens=${screens.size}",
                    )
                    listener.onAuthenticated(
                        platform,
                        optStringOrNull(pkt, "deviceName") ?: "Удалённое устройство",
                        screens,
                    )
                } else {
                    val reason = optStringOrNull(pkt, "reason") ?: "Доступ отклонён"
                    DiagLog.log(roleTag(), "auth_result rx ok=false reason=$reason")
                    listener.onAuthFailed(reason)
                    close(reason)
                }
            }
            "renegotiate_offer" -> {
                val pc = peerConnection ?: return
                val sdpStr = optStringOrNull(pkt, "sdp") ?: return
                DiagLog.log(
                    roleTag(),
                    "reneg_offer_rx sigState=${pc.signalingState()} ${DiagLog.summarizeSdp(sdpStr)}",
                )
                val sdp = SessionDescription(SessionDescription.Type.OFFER, sdpStr)
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        runOnExecutor {
                            if (peerConnection !== pc) return@runOnExecutor
                            DiagLog.log(roleTag(), "set_remote_ok(reneg_offer)")
                            for (tr in pc.transceivers) {
                                if (!tr.isStopped && tr.direction == RtpTransceiver.RtpTransceiverDirection.SEND_RECV) {
                                    tr.setDirection(RtpTransceiver.RtpTransceiverDirection.RECV_ONLY)
                                }
                            }
                            pc.createAnswer(object : SimpleSdpObserver() {
                                override fun onCreateSuccess(ans: SessionDescription) {
                                    runOnExecutor {
                                        if (peerConnection !== pc) return@runOnExecutor
                                        val tuned = SessionDescription(
                                            ans.type,
                                            preferH264InSdp(ans.description, 10_000),
                                        )
                                        setLocalDescriptionWithFallback(
                                            pc,
                                            tuned,
                                            ans,
                                            label = "reneg_answer",
                                            errorPrefix = "Renegotiate local answer error",
                                        ) { applied ->
                                            DiagLog.log(
                                                roleTag(),
                                                "reneg_answer_tx ${DiagLog.summarizeSdp(applied.description)}",
                                            )
                                            sendControl(
                                                JSONObject().apply {
                                                    put("type", "renegotiate_answer")
                                                    put("sdp", applied.description)
                                                },
                                            )
                                        }
                                    }
                                }

                                override fun onCreateFailure(error: String) {
                                    runOnExecutor {
                                        DiagLog.log(roleTag(), "reneg_create_answer_err=$error")
                                        listener.onStateChanged("Renegotiate answer error: $error")
                                    }
                                }
                            }, MediaConstraints())
                        }
                    }

                    override fun onSetFailure(error: String) {
                        runOnExecutor {
                            DiagLog.log(roleTag(), "set_remote_err(reneg_offer) $error")
                            listener.onStateChanged("Renegotiate remote offer error: $error")
                        }
                    }
                }, sdp)
            }
            "clipboard_sync" -> {
                val text = pkt.optString("text", "")
                if (text.isNotEmpty()) {
                    writeClipboard(text)
                    listener.onClipboardReceived(text)
                }
            }
            "file_offer" -> if (clientAuthenticated) handleIncomingFileOffer(pkt)
            "file_accept" -> if (clientAuthenticated) handleIncomingFileAccept(pkt)
            "session_bye" -> close(optStringOrNull(pkt, "reason") ?: "Сеанс завершён")
        }
    }

    private fun sendAuthChallenge(nonceB64: String) {
        val pw = configStore.getPasswordRecord()
        DiagLog.log(roleTag(), "auth_challenge tx requirePassword=${pw != null}")
        sendControl(
            JSONObject().apply {
                put("type", "auth_challenge")
                put("nonceB64", nonceB64)
                put("requirePassword", pw != null)
                if (pw != null) {
                    put("saltB64", pw.saltB64)
                    put("iterations", pw.iterations)
                }
            },
        )
    }

    private fun handleHostControl(pkt: JSONObject) {
        when (pkt.optString("type")) {
            "auth_hello" -> {
                val pubKey = optStringOrNull(pkt, "pubKeySpkiB64") ?: return
                val action = evaluateAuthHello(
                    authenticated = hostAuthenticated,
                    promptOpen = hostPromptOpen,
                    existingNonceB64 = hostChallengeNonceB64,
                    existingPubKey = hostPeerHello?.let { optStringOrNull(it, "pubKeySpkiB64") },
                    incomingPubKey = pubKey,
                )
                DiagLog.log(
                    roleTag(),
                    "auth_hello rx action=$action mode=${optStringOrNull(pkt, "authMode") ?: "prompt"}",
                )
                when (action) {
                    AuthHelloAction.IGNORE -> return
                    AuthHelloAction.RESEND_SAME_CHALLENGE -> {
                        hostChallengeNonceB64?.let { sendAuthChallenge(it) }
                        return
                    }
                    AuthHelloAction.NEW_CHALLENGE -> {}
                }
                val (blocked, remSec) = rateLimiter.isBlocked(pubKey)
                if (blocked) {
                    DiagLog.log(roleTag(), "auth_result tx ok=false rate_limited remSec=$remSec")
                    sendControl(
                        JSONObject().apply {
                            put("type", "auth_result")
                            put("ok", false)
                            put("platform", platformName())
                            put("reason", "Блокировка перебора. Подождите $remSec сек.")
                        },
                    )
                    return
                }
                hostPeerHello = pkt
                val nonce = ByteArray(32).also { random.nextBytes(it) }
                val nonceB64 = E2eeCrypto.b64Encode(nonce)
                hostChallengeNonceB64 = nonceB64
                sendAuthChallenge(nonceB64)
            }
            "auth_response" -> {
                if (hostAuthenticated || hostPromptOpen) return
                val hello = hostPeerHello ?: return
                val nonceB64 = hostChallengeNonceB64 ?: return
                val pubKey = hello.getString("pubKeySpkiB64")
                val sigOk = E2eeCrypto.verifyIdentitySignature(
                    pubKey,
                    E2eeCrypto.b64Decode(nonceB64),
                    pkt.getString("signatureB64"),
                )
                if (!sigOk) {
                    DiagLog.log(roleTag(), "auth_result tx ok=false invalid_signature")
                    sendControl(
                        JSONObject().apply {
                            put("type", "auth_result")
                            put("ok", false)
                            put("platform", platformName())
                            put("reason", "Недействительная подпись ключа устройства")
                        },
                    )
                    return
                }

                val isTrusted = configStore.getTrustedPeers().any { it.pubKeySpkiB64 == pubKey }
                val pwRecord = configStore.getPasswordRecord()
                val hmac = optStringOrNull(pkt, "hmacB64") ?: ""
                val passwordOk = pwRecord != null && hmac.isNotEmpty() &&
                    E2eeCrypto.verifyChallengeResponse(pwRecord, nonceB64, hmac)
                val authMode = optStringOrNull(hello, "authMode") ?: "prompt"

                if (isTrusted && (pwRecord == null || passwordOk || authMode == "prompt")) {
                    DiagLog.log(roleTag(), "auth_approved via=trusted")
                    completeHostAuth(hello)
                } else if (pwRecord != null && passwordOk) {
                    DiagLog.log(roleTag(), "auth_approved via=password")
                    completeHostAuth(hello)
                } else if (pwRecord != null && authMode == "password") {
                    val (blocked, left) = rateLimiter.recordFailure(pubKey)
                    DiagLog.log(roleTag(), "auth_result tx ok=false bad_password blocked=$blocked left=$left")
                    sendControl(
                        JSONObject().apply {
                            put("type", "auth_result")
                            put("ok", false)
                            put("platform", platformName())
                            put(
                                "reason",
                                if (blocked) "Слишком много ошибок. Блокировка на 5 мин."
                                else "Неверный пароль (осталось попыток: $left)",
                            )
                        },
                    )
                } else {
                    val fp = E2eeCrypto.computeKeyFingerprint(pubKey)
                    val pairing = E2eeCrypto.computePairingCode(identity.pubKeySpkiB64, pubKey)
                    hostPromptOpen = true
                    DiagLog.log(roleTag(), "auth_prompt shown")
                    listener.onAuthPrompt(
                        IncomingAuthPrompt(
                            deviceId = hello.optString("deviceId"),
                            deviceName = hello.optString("deviceName", "ПК"),
                            pubKeySpkiB64 = pubKey,
                            fingerprint = fp,
                            pairingCode = pairing,
                            onDecision = { decision ->
                                runOnExecutor {
                                    hostPromptOpen = false
                                    DiagLog.log(roleTag(), "auth_prompt decision=$decision")
                                    if (decision == "deny") {
                                        DiagLog.log(roleTag(), "auth_result tx ok=false user_denied")
                                        sendControl(
                                            JSONObject().apply {
                                                put("type", "auth_result")
                                                put("ok", false)
                                                put("platform", platformName())
                                                put("reason", "Владелец отклонил запрос")
                                            },
                                        )
                                        close("Отклонено")
                                    } else {
                                        if (decision == "allow_trust") {
                                            configStore.addTrustedPeer(
                                                TrustedPeer(
                                                    pubKeySpkiB64 = pubKey,
                                                    fingerprint = fp,
                                                    deviceName = hello.optString("deviceName", "ПК"),
                                                    deviceId = hello.optString("deviceId", ""),
                                                    addedAt = System.currentTimeMillis(),
                                                ),
                                            )
                                        }
                                        completeHostAuth(hello)
                                    }
                                }
                            },
                        ),
                    )
                }
            }
            "renegotiate_answer" -> {
                val pc = peerConnection ?: return
                val sdpStr = optStringOrNull(pkt, "sdp") ?: return
                DiagLog.log(roleTag(), "reneg_answer_rx ${DiagLog.summarizeSdp(sdpStr)}")
                val sdp = SessionDescription(SessionDescription.Type.ANSWER, sdpStr)
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        runOnExecutor {
                            if (peerConnection !== pc) return@runOnExecutor
                            DiagLog.log(roleTag(), "set_remote_ok(reneg_answer)")
                            if (hostStreamingStarted) {
                                (sharedCapture?.keepaliveObserver ?: localKeepaliveObserver)?.triggerImmediateFrame()
                            }
                        }
                    }

                    override fun onSetFailure(error: String) {
                        runOnExecutor {
                            DiagLog.log(roleTag(), "set_remote_err(reneg_answer) $error")
                            listener.onStateChanged("Renegotiate remote answer error: $error")
                        }
                    }
                }, sdp)
            }
            "touch_gesture" -> {
                if (!hostAuthenticated) return
                val assist = RemoteAssistService.instance ?: return
                val action = pkt.optString("action")
                val pts = pkt.optJSONArray("points") ?: JSONArray()
                val dur = pkt.optLong("durationMs", 80L)
                if ((action == "tap" || action == "long_press") && pts.length() >= 1) {
                    val p0 = pts.getJSONObject(0)
                    assist.performTap(p0.getDouble("xNorm"), p0.getDouble("yNorm"), dur)
                } else if (action == "swipe" && pts.length() >= 2) {
                    val p0 = pts.getJSONObject(0)
                    val p1 = pts.getJSONObject(1)
                    assist.performSwipe(
                        p0.getDouble("xNorm"),
                        p0.getDouble("yNorm"),
                        p1.getDouble("xNorm"),
                        p1.getDouble("yNorm"),
                        dur,
                    )
                }
            }
            "android_nav" -> {
                if (!hostAuthenticated) return
                val action = pkt.optString("action")
                when (action) {
                    "VOL_UP" -> adjustVolume(AudioManager.ADJUST_RAISE)
                    "VOL_DOWN" -> adjustVolume(AudioManager.ADJUST_LOWER)
                    else -> RemoteAssistService.instance?.performNavAction(action)
                }
            }
            "text_input" -> {
                if (!hostAuthenticated) return
                RemoteAssistService.instance?.insertText(pkt.optString("text", ""))
            }
            "key_event" -> {
                if (!hostAuthenticated) return
                if (pkt.optBoolean("down", false)) {
                    RemoteAssistService.instance?.handleKeyEvent(
                        code = pkt.optString("code", ""),
                        ctrl = pkt.optBoolean("ctrl", false),
                        alt = pkt.optBoolean("alt", false),
                        shift = pkt.optBoolean("shift", false),
                    )
                }
            }
            "clipboard_sync" -> {
                if (!hostAuthenticated) return
                val text = pkt.optString("text", "")
                if (text.isNotEmpty()) {
                    writeClipboard(text)
                    listener.onClipboardReceived(text)
                }
            }
            "set_stream_config" -> {
                if (!hostAuthenticated) return
                val preset = pkt.optString("preset", "auto")
                val maxFps = pkt.optInt("maxFps", 60).coerceIn(15, 60)
                applyStreamConfig(preset, maxFps)
            }
            "file_offer" -> {
                if (!hostAuthenticated) return
                handleIncomingFileOffer(pkt)
            }
            "file_accept" -> {
                if (!hostAuthenticated) return
                handleIncomingFileAccept(pkt)
            }
            "session_bye" -> close(optStringOrNull(pkt, "reason") ?: "Сеанс завершён")
        }
    }

    private fun completeHostAuth(hello: JSONObject) {
        rateLimiter.recordSuccess(hello.getString("pubKeySpkiB64"))
        hostAuthenticated = true
        DiagLog.log(roleTag(), "auth_result tx ok=true platform=${platformName()}")
        startScreenCaptureAndRenegotiate()

        sendControl(
            JSONObject().apply {
                put("type", "auth_result")
                put("ok", true)
                put("platform", platformName())
                put("deviceName", configStore.deviceName)
            },
        )
        listener.onAuthenticated(platformName(), hello.optString("deviceName", "ПК"))
    }

    private fun computeCaptureConfig(preset: String): Triple<Int, Int, Int> {
        val longEdge = maxOf(nativeScreenW, nativeScreenH).coerceAtLeast(1)
        val shortEdge = minOf(nativeScreenW, nativeScreenH).coerceAtLeast(1)
        val isTv = isAndroidTv()
        val (scale, bitrateBps) = when (preset) {
            "720p" -> minOf(1.0, 720.0 / shortEdge, 1600.0 / longEdge) to (if (isTv) 3_000_000 else 4_500_000)
            "1080p" -> minOf(1.0, 1080.0 / shortEdge, 2400.0 / longEdge) to (if (isTv) 5_000_000 else 10_000_000)
            "1440p" -> minOf(1.0, 1440.0 / shortEdge, 3200.0 / longEdge) to (if (isTv) 6_000_000 else 12_000_000)
            "original" -> 1.0 to (if (isTv) 6_000_000 else 12_000_000)
            else -> if (isTv) {
                minOf(1.0, 720.0 / shortEdge, 1280.0 / longEdge) to 3_000_000
            } else {
                minOf(1.0, 1080.0 / shortEdge, 2400.0 / longEdge) to 8_000_000
            }
        }
        // Align to 16px multiples (required by Amlogic / Rockchip hardware H.264 encoders)
        val capW = (((nativeScreenW * scale).toInt() / 16) * 16).coerceAtLeast(320)
        val capH = (((nativeScreenH * scale).toInt() / 16) * 16).coerceAtLeast(320)
        return Triple(capW, capH, bitrateBps)
    }

    private fun acquireLowLatencyLocks() {
        try {
            if (wifiLock == null) {
                val wm = context.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                if (wm != null) {
                    val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                        WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                    } else {
                        @Suppress("DEPRECATION")
                        WifiManager.WIFI_MODE_FULL_HIGH_PERF
                    }
                    wifiLock = wm.createWifiLock(mode, "DirectDesk:LowLatencyWifi").apply {
                        setReferenceCounted(false)
                        acquire()
                    }
                }
            }
        } catch (_: Exception) {
        }
        try {
            if (wakeLock == null) {
                val pm = context.applicationContext.getSystemService(Context.POWER_SERVICE) as? PowerManager
                if (pm != null) {
                    wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "DirectDesk:Streaming").apply {
                        setReferenceCounted(false)
                        acquire(4 * 60 * 60 * 1000L)
                    }
                }
            }
        } catch (_: Exception) {
        }
    }

    private fun releaseLowLatencyLocks() {
        try {
            wifiLock?.let { if (it.isHeld) it.release() }
        } catch (_: Exception) {
        } finally {
            wifiLock = null
        }
        try {
            wakeLock?.let { if (it.isHeld) it.release() }
        } catch (_: Exception) {
        } finally {
            wakeLock = null
        }
    }

    private fun applyOutputFormat5Arg(vs: VideoSource?, capW: Int, capH: Int, maxFps: Int) {
        vs ?: return
        val landW = maxOf(capW, capH)
        val landH = minOf(capW, capH)
        val portW = minOf(capW, capH)
        val portH = maxOf(capW, capH)
        vs.adaptOutputFormat(landW, landH, portW, portH, maxFps)
    }

    private fun applySenderBitrate(sender: RtpSender?, bitrateBps: Int, maxFps: Int) {
        sender ?: return
        try {
            val params = sender.parameters
            if (params.encodings.isEmpty()) return
            params.degradationPreference = RtpParameters.DegradationPreference.MAINTAIN_RESOLUTION
            val floor = if (isAndroidTv()) 600_000 else 1_200_000
            val minBitrate = (bitrateBps / 4).coerceAtLeast(floor).coerceAtMost(bitrateBps)
            for (enc in params.encodings) {
                enc.minBitrateBps = minBitrate
                enc.maxBitrateBps = bitrateBps
                enc.maxFramerate = maxFps
            }
            sender.parameters = params
        } catch (_: Exception) {
        }
    }

    private fun applyStreamConfig(preset: String, maxFps: Int) {
        try {
            val effFps = if (isAndroidTv()) maxFps.coerceIn(15, 30) else maxFps.coerceIn(15, 60)
            val (capW, capH, bitrateBps) = computeCaptureConfig(preset)
            DiagLog.log(
                roleTag(),
                "stream_config preset=$preset target=${capW}x${capH} fps=$effFps bps=$bitrateBps",
            )
            // NEVER call changeCaptureFormat on SharedScreenCapture (triggers MediaProjection.onStop on Android 14 / Xiaomi TV).
            // 5-arg adaptOutputFormat adapts resolution, fps, and orientation cleanly in VideoSource.
            applyOutputFormat5Arg(sharedCapture?.videoSource ?: videoSource, capW, capH, effFps)
            applySenderBitrate(localVideoSender, bitrateBps, effFps)
        } catch (_: Exception) {
        }
    }

    private fun startScreenCaptureAndRenegotiate() {
        val pc = peerConnection ?: return
        val f = sharedCapture?.factory ?: factory ?: return

        acquireLowLatencyLocks()

        val targetFps = if (isAndroidTv()) 30 else 60
        val bitrateBps: Int
        val vt: VideoTrack
        val sc = sharedCapture
        if (sc != null) {
            nativeScreenW = sc.nativeScreenW
            nativeScreenH = sc.nativeScreenH
            val (capW, capH, bps) = computeCaptureConfig("auto")
            bitrateBps = bps
            DiagLog.log(
                roleTag(),
                "SharedScreenCapture reuse native=${nativeScreenW}x${nativeScreenH} target=${capW}x${capH} fps=$targetFps bps=$bitrateBps",
            )
            try {
                applyOutputFormat5Arg(sc.videoSource, capW, capH, targetFps)
            } catch (_: Exception) {
            }
            vt = f.createVideoTrack("DD_SCREEN", sc.videoSource)
        } else {
            val intent = mediaProjectionIntent ?: return
            val wm = context.getSystemService(Context.WINDOW_SERVICE) as WindowManager
            val dm = DisplayMetrics()
            @Suppress("DEPRECATION")
            wm.defaultDisplay.getRealMetrics(dm)
            nativeScreenW = dm.widthPixels.coerceAtLeast(320)
            nativeScreenH = dm.heightPixels.coerceAtLeast(320)
            val (capW, capH, bps) = computeCaptureConfig("auto")
            bitrateBps = bps
            val (maxCapW, maxCapH, _) = computeCaptureConfig("1080p")
            DiagLog.log(
                roleTag(),
                "local_capture start native=${nativeScreenW}x${nativeScreenH} cap=${maxCapW}x${maxCapH} target=${capW}x${capH} fps=$targetFps bps=$bitrateBps",
            )

            val capturer = ScreenCapturerAndroid(intent, object : MediaProjection.Callback() {
                override fun onStop() {
                    DiagLog.log(roleTag(), "local_capture onStop")
                    val lang = I18n.resolveLanguage(configStore.language)
                    val reason = I18n.t(lang, "captureStopped").takeIf { it != "captureStopped" }
                        ?: "Screen capture stopped"
                    close(reason)
                }
            })
            screenCapturer = capturer
            val sth = SurfaceTextureHelper.create("DirectDeskCapture", eglBase.eglBaseContext)
            surfaceTextureHelper = sth
            val vs = f.createVideoSource(capturer.isScreencast)
            videoSource = vs
            val keepalive = KeepaliveCapturerObserver(vs.capturerObserver, sth)
            localKeepaliveObserver = keepalive
            capturer.initialize(sth, context, keepalive)
            applyOutputFormat5Arg(vs, capW, capH, targetFps)
            capturer.startCapture(maxCapW, maxCapH, targetFps)
            vt = f.createVideoTrack("DD_SCREEN", vs)
        }

        vt.setEnabled(true)
        localVideoTrack = vt

        val videoTransceiver = pc.transceivers.firstOrNull {
            !it.isStopped && it.mediaType == MediaStreamTrack.MediaType.MEDIA_TYPE_VIDEO
        }
        val sender: RtpSender = if (videoTransceiver != null) {
            val trackSet = videoTransceiver.sender.setTrack(vt, false)
            try {
                videoTransceiver.sender.setStreams(listOf("DD_STREAM"))
            } catch (_: Exception) {
            }
            val dirOk = videoTransceiver.setDirection(RtpTransceiver.RtpTransceiverDirection.SEND_ONLY)
            DiagLog.log(
                roleTag(),
                "video_transceiver reuse mid=${videoTransceiver.mid} setTrack=$trackSet dirSendOnly=$dirOk",
            )
            videoTransceiver.sender
        } else {
            val tr = pc.addTransceiver(
                vt,
                RtpTransceiver.RtpTransceiverInit(
                    RtpTransceiver.RtpTransceiverDirection.SEND_ONLY,
                    listOf("DD_STREAM"),
                ),
            )
            DiagLog.log(roleTag(), "video_transceiver add mid=${tr.mid} dir=SEND_ONLY")
            tr.sender
        }
        if (role == "host") {
            for (tr in pc.transceivers) {
                if (!tr.isStopped && tr.mediaType == MediaStreamTrack.MediaType.MEDIA_TYPE_AUDIO) {
                    val dirOk = tr.setDirection(RtpTransceiver.RtpTransceiverDirection.INACTIVE)
                    DiagLog.log(roleTag(), "audio_transceiver mid=${tr.mid} dirInactive=$dirOk")
                }
            }
        }

        localVideoSender = sender
        applySenderBitrate(sender, bitrateBps, targetFps)
        hostStreamingStarted = true
        (sharedCapture?.keepaliveObserver ?: localKeepaliveObserver)?.setStreamingActive(true)

        val maxKbps = (bitrateBps / 1000).coerceAtLeast(2000)
        pc.createOffer(object : SimpleSdpObserver() {
            override fun onCreateSuccess(sdp: SessionDescription) {
                runOnExecutor {
                    if (peerConnection !== pc) return@runOnExecutor
                    val tuned = SessionDescription(
                        sdp.type,
                        preferH264InSdp(sdp.description, maxKbps, forceVideoDirection = "sendonly"),
                    )
                    val fallback = SessionDescription(
                        sdp.type,
                        rewriteVideoDirectionInSdp(sdp.description, "sendonly"),
                    )
                    setLocalDescriptionWithFallback(pc, tuned, fallback, label = "reneg_offer") { applied ->
                        applySenderBitrate(localVideoSender, bitrateBps, targetFps)
                        DiagLog.log(
                            roleTag(),
                            "reneg_offer_tx ${DiagLog.summarizeSdp(applied.description)}",
                        )
                        sendControl(
                            JSONObject().apply {
                                put("type", "renegotiate_offer")
                                put("sdp", applied.description)
                            },
                        )
                    }
                }
            }

            override fun onCreateFailure(error: String) {
                runOnExecutor {
                    DiagLog.log(roleTag(), "reneg_create_offer_err=$error")
                    listener.onStateChanged("Renegotiate offer error: $error")
                }
            }
        }, MediaConstraints())
    }

    private fun startStatsPolling() {
        stopStatsPolling()
        lastStatsTimeMs = System.currentTimeMillis()
        lastStatsBytes = 0L
        lastStatsFrames = 0L
        statsTickCount = 0
        loggedFirstVideoStats = false
        val r = object : Runnable {
            override fun run() {
                if (closed) return
                val pc = peerConnection ?: return
                pc.getStats { report ->
                    if (closed) return@getStats
                    val isClient = role == "client"
                    if (!isClient && !hostAuthenticated) return@getStats
                    val targetType = if (isClient) "inbound-rtp" else "outbound-rtp"
                    var videoBytes = 0L
                    var videoFrames = 0L
                    var reportedFps: Double? = null
                    var codecImpl: String? = null
                    var qualityLim: String? = null
                    for (stats in report.statsMap.values) {
                        if (stats.type == targetType) {
                            val kind = stats.members["kind"]?.toString()
                                ?: stats.members["mediaType"]?.toString()
                            if (kind == "video") {
                                val bytesKey = if (isClient) "bytesReceived" else "bytesSent"
                                val framesKey = if (isClient) "framesDecoded" else "framesEncoded"
                                (stats.members[bytesKey] as? Number)?.toLong()?.let {
                                    videoBytes += it
                                }
                                (stats.members[framesKey] as? Number)?.toLong()?.let {
                                    videoFrames += it
                                }
                                (stats.members["framesPerSecond"] as? Number)?.toDouble()?.let {
                                    reportedFps = it
                                }
                                val implKey = if (isClient) "decoderImplementation" else "encoderImplementation"
                                stats.members[implKey]?.toString()?.takeIf { it.isNotBlank() }?.let {
                                    codecImpl = it
                                }
                                if (!isClient) {
                                    stats.members["qualityLimitationReason"]?.toString()?.takeIf { it.isNotBlank() }?.let {
                                        qualityLim = it
                                    }
                                }
                            }
                        }
                    }
                    val now = System.currentTimeMillis()
                    val dtMs = (now - lastStatsTimeMs).coerceAtLeast(1L)
                    val bitrateKbps = if (lastStatsBytes > 0L && videoBytes >= lastStatsBytes) {
                        (((videoBytes - lastStatsBytes) * 8.0) / dtMs).roundToInt().coerceAtLeast(0)
                    } else {
                        0
                    }
                    val fps = reportedFps?.roundToInt()?.coerceAtLeast(0)
                        ?: if (lastStatsFrames > 0L && videoFrames >= lastStatsFrames) {
                            (((videoFrames - lastStatsFrames) * 1000.0) / dtMs).roundToInt().coerceAtLeast(0)
                        } else {
                            0
                        }
                    lastStatsTimeMs = now
                    lastStatsBytes = videoBytes
                    lastStatsFrames = videoFrames
                    if (isClient && (videoBytes > 0L || videoFrames > 0L)) {
                        listener.onStats(fps, bitrateKbps)
                    }
                    statsTickCount++
                    val hasTraffic = videoBytes > 0L || videoFrames > 0L
                    if ((!loggedFirstVideoStats && hasTraffic) || statsTickCount % 5 == 0) {
                        if (hasTraffic) loggedFirstVideoStats = true
                        if (isClient) {
                            DiagLog.log(
                                "CLIENT",
                                "video_stats rx fps=$fps kbps=$bitrateKbps frames=$videoFrames bytes=$videoBytes dec=${codecImpl ?: "?"}",
                            )
                        } else {
                            DiagLog.log(
                                "HOST",
                                "video_stats tx fps=$fps kbps=$bitrateKbps frames=$videoFrames bytes=$videoBytes enc=${codecImpl ?: "?"} qlim=${qualityLim ?: "none"}",
                            )
                        }
                    }
                }
                if (!closed) {
                    mainHandler.postDelayed(this, 1000L)
                }
            }
        }
        statsRunnable = r
        mainHandler.postDelayed(r, 1000L)
    }

    private fun stopStatsPolling() {
        statsRunnable?.let { mainHandler.removeCallbacks(it) }
        statsRunnable = null
    }

    private fun adjustVolume(direction: Int) {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        am.adjustStreamVolume(AudioManager.STREAM_MUSIC, direction, AudioManager.FLAG_SHOW_UI)
    }

    private fun writeClipboard(text: String) {
        mainHandler.post {
            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return@post
            cm.setPrimaryClip(ClipData.newPlainText("DirectDesk", text))
        }
    }

    fun close(reason: String? = null) {
        closeWithCallback(reason, null)
    }

    internal fun closeWithCallback(reason: String? = null, onComplete: (() -> Unit)? = null) {
        if (closed) {
            onComplete?.invoke()
            return
        }
        closed = true
        if (role == "host" && hostStreamingStarted) {
            hostStreamingStarted = false
            sharedCapture?.keepaliveObserver?.setStreamingActive(false)
            localKeepaliveObserver?.setStreamingActive(false)
        }
        DiagLog.log(roleTag(), "close reason=${reason ?: "none"}")
        cancelUnauthWatchdog()
        mainHandler.post { stopStatsPolling() }
        remoteAudioTrack = null
        outgoingFiles.clear()
        activeIncomingFiles.values.forEach { it.abort() }
        activeIncomingFiles.clear()
        fileSendExecutor.shutdownNow()
        if (executor.isShutdown) {
            onComplete?.invoke()
            return
        }
        try {
            executor.execute {
                var sentDcBye = false
                try {
                    if (reason != null && controlChannel?.state() == DataChannel.State.OPEN) {
                        sendControl(
                            JSONObject().apply {
                                put("type", "session_bye")
                                put("reason", reason)
                            },
                        )
                        sentDcBye = true
                        try {
                            Thread.sleep(80L)
                        } catch (_: InterruptedException) {
                        }
                    }
                } catch (_: Exception) {
                }
                if (!sentDcBye) {
                    try {
                        val peerId = remotePeerSessionId
                        val sig = signaling
                        if (peerId != null && sig != null) {
                            sig.sendEncrypted(
                                peerId,
                                JSONObject().apply {
                                    put("type", "bye")
                                    put("reason", reason ?: "closed")
                                },
                            )
                            try {
                                Thread.sleep(50L)
                            } catch (_: InterruptedException) {
                            }
                        }
                    } catch (_: Exception) {
                    }
                }
                if (sharedCapture == null) {
                    try {
                        localKeepaliveObserver?.dispose()
                    } catch (_: Exception) {
                    }
                    localKeepaliveObserver = null
                    try {
                        screenCapturer?.stopCapture()
                        screenCapturer?.dispose()
                    } catch (_: Exception) {
                    }
                }
                try {
                    localVideoSender?.setTrack(null, false)
                } catch (_: Exception) {
                }
                localVideoSender = null
                try {
                    localVideoTrack?.setEnabled(false)
                    localVideoTrack?.dispose()
                } catch (_: Exception) {
                }
                if (sharedCapture == null) {
                    videoSource?.dispose()
                    surfaceTextureHelper?.dispose()
                }
                releaseLowLatencyLocks()
                controlChannel?.close()
                fileChannel?.close()
                peerConnection?.close()
                peerConnection = null
                signaling?.close()
                signaling = null
                listener.onClosed(reason)
                onComplete?.invoke()
                executor.shutdown()
            }
        } catch (_: Exception) {
            onComplete?.invoke()
        }
    }
}

open class SimpleSdpObserver : SdpObserver {
    override fun onCreateSuccess(sdp: SessionDescription) {}
    override fun onSetSuccess() {}
    override fun onCreateFailure(error: String) {}
    override fun onSetFailure(error: String) {}
}
