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
import com.directdesk.p2p.crypto.ConfigStore
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.crypto.TrustedPeer
import com.directdesk.p2p.service.RemoteAssistService
import com.directdesk.p2p.signaling.NostrSignalingClient
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.DataChannel
import org.webrtc.DefaultVideoDecoderFactory
import org.webrtc.DefaultVideoEncoderFactory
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
import org.webrtc.VideoSource
import org.webrtc.VideoTrack
import org.webrtc.audio.JavaAudioDeviceModule
import org.webrtc.createUniversalVideoEncoderFactory
import java.io.File
import java.nio.ByteBuffer
import java.security.SecureRandom
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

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
    fun onFileReceived(file: File) {}
    fun onClosed(reason: String?) {}
}

class SharedScreenCapture(
    val eglBase: EglBase,
    val factory: PeerConnectionFactory,
    val capturer: ScreenCapturerAndroid,
    val surfaceTextureHelper: SurfaceTextureHelper,
    val videoSource: VideoSource,
    val nativeScreenW: Int,
    val nativeScreenH: Int,
) {
    @Volatile
    private var released = false

    fun release() {
        if (released) return
        released = true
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
    private var localVideoTrack: VideoTrack? = null
    private var localVideoSender: RtpSender? = null
    private var nativeScreenW: Int = 1280
    private var nativeScreenH: Int = 720
    private var wifiLock: WifiManager.WifiLock? = null
    private var wakeLock: PowerManager.WakeLock? = null

    private var remotePeerSessionId: String? = null
    private val pendingIce = mutableListOf<IceCandidate>()
    private val activeIncomingFiles = ConcurrentHashMap<String, IncomingFileTransfer>()

    // Auth state
    private var hostChallengeNonceB64: String? = null
    private var hostPeerHello: JSONObject? = null
    @Volatile
    private var hostAuthenticated = false
    private var clientPassword: String = ""
    private var clientAuthMode: String = "prompt"
    @Volatile
    private var gotAuthChallenge = false
    @Volatile
    private var closed = false

    companion object {
        @Volatile
        private var factoryInitialized = false
        private val rateLimiter = AuthRateLimiter(5, 5 * 60 * 1000L)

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
            val decoderFactory = DefaultVideoDecoderFactory(eglBase.eglBaseContext)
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
            val scale = if (isTv) {
                minOf(1.0, 720.0 / shortEdge, 1280.0 / longEdge)
            } else {
                minOf(1.0, 1080.0 / shortEdge, 2400.0 / longEdge)
            }
            val capW = (((w * scale).toInt() / 16) * 16).coerceAtLeast(320)
            val capH = (((h * scale).toInt() / 16) * 16).coerceAtLeast(320)

            val capturer = ScreenCapturerAndroid(mediaProjectionIntent, object : MediaProjection.Callback() {
                override fun onStop() {
                    onProjectionStopped()
                }
            })
            val sth = SurfaceTextureHelper.create("DirectDeskCapture", eglBase.eglBaseContext)
            val vs = factory.createVideoSource(capturer.isScreencast)
            capturer.initialize(sth, context, vs.capturerObserver)
            vs.adaptOutputFormat(capW, capH, 60)
            capturer.startCapture(capW, capH, 60)
            return SharedScreenCapture(
                eglBase = eglBase,
                factory = factory,
                capturer = capturer,
                surfaceTextureHelper = sth,
                videoSource = vs,
                nativeScreenW = w,
                nativeScreenH = h,
            )
        }
    }

    private fun isAndroidTv(): Boolean {
        val uiMode = context.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        return uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
    }

    private fun platformName(): String = if (isAndroidTv()) "android_tv" else "android"

    private fun buildFactory(): PeerConnectionFactory {
        sharedCapture?.let { return it.factory }
        return createSharedFactory(context, eglBase)
    }

    private fun buildIceServers(): List<PeerConnection.IceServer> {
        val list = mutableListOf(
            PeerConnection.IceServer.builder("stun:stun.l.google.com:19302").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun1.l.google.com:19302").createIceServer(),
            PeerConnection.IceServer.builder("stun:stun.cloudflare.com:3478").createIceServer(),
        )
        configStore.getTurnConfig()?.let { (url, user, pass) ->
            list.add(
                PeerConnection.IceServer.builder(url)
                    .setUsername(user)
                    .setPassword(pass)
                    .createIceServer(),
            )
        }
        return list
    }

    fun startHost() {
        listener.onStateChanged("Ожидание подключения (Nostr P2P)...")
        signaling = NostrSignalingClient(
            role = "host",
            targetRoomDeviceId = configStore.deviceId,
            relays = configStore.getRelays(),
            onRelayStatus = { open, total ->
                if (remotePeerSessionId == null && !closed) {
                    listener.onStateChanged("Готов к приёму (релеи: $open/$total)")
                }
            },
            onPeerReady = { peerId ->
                executor.execute {
                    remotePeerSessionId = peerId
                    listener.onStateChanged("Входящий P2P-запрос...")
                    ensurePeerConnection()
                }
            },
            onPayload = { peerId, payload ->
                executor.execute { handleSignalingPayload(peerId, payload) }
            },
        )
        signaling?.start()
    }

    fun startClient(targetDeviceId: String, password: String) {
        clientPassword = password
        clientAuthMode = if (password.trim().isNotEmpty()) "password" else "prompt"
        listener.onStateChanged("Поиск устройства по коду...")
        signaling = NostrSignalingClient(
            role = "client",
            targetRoomDeviceId = targetDeviceId,
            relays = configStore.getRelays(),
            onRelayStatus = { _, _ -> },
            onPeerReady = { peerId ->
                executor.execute {
                    remotePeerSessionId = peerId
                    listener.onStateChanged("Устройство найдено, настройка P2P...")
                    ensurePeerConnection()
                    setupClientChannelsAndOffer()
                }
            },
            onPayload = { peerId, payload ->
                executor.execute { handleSignalingPayload(peerId, payload) }
            },
        )
        signaling?.start()
    }

    private fun ensurePeerConnection(): PeerConnection {
        peerConnection?.let { return it }
        val f = factory ?: buildFactory().also { factory = it }
        val rtcConfig = PeerConnection.RTCConfiguration(buildIceServers()).apply {
            sdpSemantics = PeerConnection.SdpSemantics.UNIFIED_PLAN
            iceCandidatePoolSize = 4
        }

        val pc = f.createPeerConnection(rtcConfig, object : PeerConnection.Observer {
            override fun onIceCandidate(candidate: IceCandidate) {
                val peerId = remotePeerSessionId ?: return
                val msg = JSONObject().apply {
                    put("type", "ice")
                    put("candidate", candidate.sdp)
                    put("sdpMid", candidate.sdpMid)
                    put("sdpMLineIndex", candidate.sdpMLineIndex)
                }
                signaling?.sendEncrypted(peerId, msg)
            }

            override fun onConnectionChange(newState: PeerConnection.PeerConnectionState) {
                if (closed) return
                when (newState) {
                    PeerConnection.PeerConnectionState.CONNECTED -> {
                        listener.onStateChanged("Прямое P2P-соединение активно")
                        signaling?.close()
                    }
                    PeerConnection.PeerConnectionState.FAILED -> {
                        close("Соединение потеряно")
                    }
                    PeerConnection.PeerConnectionState.DISCONNECTED -> {
                        mainHandler.postDelayed({
                            executor.execute {
                                if (closed) return@execute
                                val cur = peerConnection?.connectionState()
                                if (cur == PeerConnection.PeerConnectionState.DISCONNECTED ||
                                    cur == PeerConnection.PeerConnectionState.FAILED
                                ) {
                                    close("Соединение потеряно")
                                }
                            }
                        }, 3000L)
                    }
                    else -> {}
                }
            }

            override fun onDataChannel(dc: DataChannel) {
                attachDataChannel(dc)
            }

            override fun onTrack(transceiver: RtpTransceiver) {
                val track = transceiver.receiver.track()
                if (track is VideoTrack) {
                    listener.onRemoteVideoTrack(track)
                }
            }

            override fun onSignalingChange(s: PeerConnection.SignalingState) {}
            override fun onIceConnectionChange(s: PeerConnection.IceConnectionState) {}
            override fun onIceConnectionReceivingChange(b: Boolean) {}
            override fun onIceGatheringChange(s: PeerConnection.IceGatheringState) {}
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
        return pc
    }

    private fun setupClientChannelsAndOffer() {
        val pc = peerConnection ?: return
        val ctrl = pc.createDataChannel("control", DataChannel.Init().apply { ordered = true })
        val file = pc.createDataChannel("file", DataChannel.Init().apply { ordered = true })
        attachDataChannel(ctrl)
        attachDataChannel(file)

        pc.createOffer(object : SimpleSdpObserver() {
            override fun onCreateSuccess(sdp: SessionDescription) {
                pc.setLocalDescription(SimpleSdpObserver(), sdp)
                val peerId = remotePeerSessionId ?: return
                signaling?.sendEncrypted(
                    peerId,
                    JSONObject().apply {
                        put("type", "offer")
                        put("sdp", sdp.description)
                    },
                )
            }
        }, MediaConstraints())
    }

    private fun attachDataChannel(dc: DataChannel) {
        if (dc.label() == "control") {
            controlChannel = dc
            dc.registerObserver(object : DataChannel.Observer {
                override fun onBufferedAmountChange(prev: Long) {}
                override fun onStateChange() {
                    if (dc.state() == DataChannel.State.OPEN && role == "client") {
                        sendAuthHello()
                        scheduleAuthHelloRetry(1)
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
                    executor.execute {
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
                    val frame = FileFrameCodec.decode(buffer.data)
                    val active = activeIncomingFiles[frame.transferId] ?: return
                    active.addChunk(frame)
                    if (frame.eof) {
                        activeIncomingFiles.remove(frame.transferId)
                        try {
                            val saved = active.finalizeFile()
                            listener.onFileReceived(saved)
                        } catch (_: Exception) {
                        }
                    }
                }
            })
        }
    }

    private fun handleSignalingPayload(peerId: String, payload: JSONObject) {
        remotePeerSessionId = peerId
        val pc = ensurePeerConnection()
        when (payload.optString("type")) {
            "offer" -> if (role == "host") {
                val sdp = SessionDescription(SessionDescription.Type.OFFER, payload.getString("sdp"))
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        drainPendingIce(pc)
                        pc.createAnswer(object : SimpleSdpObserver() {
                            override fun onCreateSuccess(ans: SessionDescription) {
                                pc.setLocalDescription(SimpleSdpObserver(), ans)
                                signaling?.sendEncrypted(
                                    peerId,
                                    JSONObject().apply {
                                        put("type", "answer")
                                        put("sdp", ans.description)
                                    },
                                )
                            }
                        }, MediaConstraints())
                    }
                }, sdp)
            }
            "answer" -> if (role == "client") {
                val sdp = SessionDescription(SessionDescription.Type.ANSWER, payload.getString("sdp"))
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        drainPendingIce(pc)
                    }
                }, sdp)
            }
            "ice" -> {
                val cand = IceCandidate(
                    payload.optString("sdpMid", ""),
                    payload.optInt("sdpMLineIndex", 0),
                    payload.getString("candidate"),
                )
                if (pc.remoteDescription != null) {
                    pc.addIceCandidate(cand)
                } else {
                    pendingIce.add(cand)
                }
            }
            "bye" -> close(payload.optString("reason", "Сеанс завершён"))
        }
    }

    private fun drainPendingIce(pc: PeerConnection) {
        for (c in pendingIce) pc.addIceCandidate(c)
        pendingIce.clear()
    }

    private fun sendAuthHello() {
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
            executor.execute {
                if (!closed && !gotAuthChallenge) {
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

    fun sendControl(pkt: JSONObject) {
        val dc = controlChannel ?: return
        if (dc.state() != DataChannel.State.OPEN) return
        val bytes = pkt.toString().toByteArray(Charsets.UTF_8)
        dc.send(DataChannel.Buffer(ByteBuffer.wrap(bytes), false))
    }

    private fun handleClientControl(pkt: JSONObject) {
        when (pkt.optString("type")) {
            "auth_challenge" -> {
                gotAuthChallenge = true
                val nonceB64 = pkt.getString("nonceB64")
                val nonceBytes = E2eeCrypto.b64Decode(nonceB64)
                val sigB64 = E2eeCrypto.signWithIdentity(identity.privKeyPkcs8B64, nonceBytes)
                var hmacB64: String? = null
                if (clientPassword.isNotEmpty() && pkt.has("saltB64") && pkt.has("iterations")) {
                    val salt = E2eeCrypto.b64Decode(pkt.getString("saltB64"))
                    val iters = pkt.getInt("iterations")
                    val verifier = E2eeCrypto.derivePasswordVerifier(clientPassword, salt, iters)
                    hmacB64 = E2eeCrypto.computeChallengeHmac(verifier, nonceBytes)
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
                    val screens = mutableListOf<RemoteScreenInfo>()
                    val arr = pkt.optJSONArray("screens")
                    if (arr != null) {
                        for (i in 0 until arr.length()) {
                            val o = arr.optJSONObject(i) ?: continue
                            screens.add(
                                RemoteScreenInfo(
                                    id = o.optString("id", ""),
                                    name = o.optString("name", "Monitor ${i + 1}"),
                                    width = o.optInt("width", 1920),
                                    height = o.optInt("height", 1080),
                                    primary = o.optBoolean("primary", i == 0),
                                ),
                            )
                        }
                    }
                    listener.onAuthenticated(
                        pkt.optString("platform", "windows"),
                        pkt.optString("deviceName", "Удалённое устройство"),
                        screens,
                    )
                } else {
                    val reason = pkt.optString("reason", "Доступ отклонён")
                    listener.onAuthFailed(reason)
                    close(reason)
                }
            }
            "renegotiate_offer" -> {
                val pc = peerConnection ?: return
                val sdp = SessionDescription(SessionDescription.Type.OFFER, pkt.getString("sdp"))
                pc.setRemoteDescription(object : SimpleSdpObserver() {
                    override fun onSetSuccess() {
                        pc.createAnswer(object : SimpleSdpObserver() {
                            override fun onCreateSuccess(ans: SessionDescription) {
                                pc.setLocalDescription(SimpleSdpObserver(), ans)
                                sendControl(
                                    JSONObject().apply {
                                        put("type", "renegotiate_answer")
                                        put("sdp", ans.description)
                                    },
                                )
                            }
                        }, MediaConstraints())
                    }
                }, sdp)
            }
            "clipboard_sync" -> writeClipboard(pkt.optString("text", ""))
            "session_bye" -> close(pkt.optString("reason", "Сеанс завершён"))
        }
    }

    private fun handleHostControl(pkt: JSONObject) {
        when (pkt.optString("type")) {
            "auth_hello" -> {
                val pubKey = pkt.getString("pubKeySpkiB64")
                val (blocked, remSec) = rateLimiter.isBlocked(pubKey)
                if (blocked) {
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
                hostChallengeNonceB64 = E2eeCrypto.b64Encode(nonce)
                val pw = configStore.getPasswordRecord()
                sendControl(
                    JSONObject().apply {
                        put("type", "auth_challenge")
                        put("nonceB64", hostChallengeNonceB64)
                        put("requirePassword", pw != null)
                        if (pw != null) {
                            put("saltB64", pw.saltB64)
                            put("iterations", pw.iterations)
                        }
                    },
                )
            }
            "auth_response" -> {
                val hello = hostPeerHello ?: return
                val nonceB64 = hostChallengeNonceB64 ?: return
                val pubKey = hello.getString("pubKeySpkiB64")
                val sigOk = E2eeCrypto.verifyIdentitySignature(
                    pubKey,
                    E2eeCrypto.b64Decode(nonceB64),
                    pkt.getString("signatureB64"),
                )
                if (!sigOk) {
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
                val hmac = pkt.optString("hmacB64", "")
                val passwordOk = pwRecord != null && hmac.isNotEmpty() &&
                    E2eeCrypto.verifyChallengeResponse(pwRecord, nonceB64, hmac)
                val authMode = hello.optString("authMode", "prompt")

                if (isTrusted && (pwRecord == null || passwordOk || authMode == "prompt")) {
                    completeHostAuth(hello)
                } else if (pwRecord != null && passwordOk) {
                    completeHostAuth(hello)
                } else if (pwRecord != null && authMode == "password") {
                    val (blocked, left) = rateLimiter.recordFailure(pubKey)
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
                    listener.onAuthPrompt(
                        IncomingAuthPrompt(
                            deviceId = hello.optString("deviceId"),
                            deviceName = hello.optString("deviceName", "ПК"),
                            pubKeySpkiB64 = pubKey,
                            fingerprint = fp,
                            pairingCode = pairing,
                            onDecision = { decision ->
                                executor.execute {
                                    if (decision == "deny") {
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
                val sdp = SessionDescription(SessionDescription.Type.ANSWER, pkt.getString("sdp"))
                pc.setRemoteDescription(SimpleSdpObserver(), sdp)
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
            "clipboard_sync" -> {
                if (!hostAuthenticated) return
                writeClipboard(pkt.optString("text", ""))
            }
            "set_stream_config" -> {
                if (!hostAuthenticated) return
                val preset = pkt.optString("preset", "auto")
                val maxFps = pkt.optInt("maxFps", 60).coerceIn(15, 60)
                applyStreamConfig(preset, maxFps)
            }
            "file_offer" -> {
                if (!hostAuthenticated) return
                val tid = pkt.getString("transferId")
                activeIncomingFiles[tid] = IncomingFileTransfer(
                    transferId = tid,
                    fileName = pkt.getString("name"),
                    expectedSize = pkt.getLong("size"),
                    expectedSha256 = pkt.getString("sha256"),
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
            "session_bye" -> close(pkt.optString("reason", "Сеанс завершён"))
        }
    }

    private fun completeHostAuth(hello: JSONObject) {
        rateLimiter.recordSuccess(hello.getString("pubKeySpkiB64"))
        hostAuthenticated = true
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
        val (scale, bitrateBps) = when (preset) {
            "720p" -> minOf(1.0, 720.0 / shortEdge, 1600.0 / longEdge) to 4_500_000
            "1080p" -> minOf(1.0, 1080.0 / shortEdge, 2400.0 / longEdge) to 10_000_000
            "1440p" -> minOf(1.0, 1440.0 / shortEdge, 3200.0 / longEdge) to 12_000_000
            "original" -> 1.0 to 12_000_000
            else -> if (isAndroidTv()) {
                minOf(1.0, 720.0 / shortEdge, 1280.0 / longEdge) to 5_000_000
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

    private fun applyStreamConfig(preset: String, maxFps: Int) {
        try {
            val (capW, capH, bitrateBps) = computeCaptureConfig(preset)
            (sharedCapture?.videoSource ?: videoSource)?.adaptOutputFormat(capW, capH, maxFps)
            (sharedCapture?.capturer ?: screenCapturer)?.changeCaptureFormat(capW, capH, maxFps)
            val sender = localVideoSender ?: return
            val params = sender.parameters
            params.degradationPreference = RtpParameters.DegradationPreference.MAINTAIN_RESOLUTION
            val minBitrate = (bitrateBps / 3).coerceAtLeast(2_000_000)
            for (enc in params.encodings) {
                enc.minBitrateBps = minBitrate
                enc.maxBitrateBps = bitrateBps
                enc.maxFramerate = maxFps
            }
            sender.parameters = params
        } catch (_: Exception) {
        }
    }

    private fun startScreenCaptureAndRenegotiate() {
        val pc = peerConnection ?: return
        val f = sharedCapture?.factory ?: factory ?: return

        acquireLowLatencyLocks()

        val bitrateBps: Int
        val vt: VideoTrack
        val sc = sharedCapture
        if (sc != null) {
            nativeScreenW = sc.nativeScreenW
            nativeScreenH = sc.nativeScreenH
            val (capW, capH, bps) = computeCaptureConfig("auto")
            bitrateBps = bps
            try {
                sc.videoSource.adaptOutputFormat(capW, capH, 60)
                sc.capturer.changeCaptureFormat(capW, capH, 60)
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

            val capturer = ScreenCapturerAndroid(intent, object : MediaProjection.Callback() {
                override fun onStop() {
                    close("Захват экрана остановлен")
                }
            })
            screenCapturer = capturer
            val sth = SurfaceTextureHelper.create("DirectDeskCapture", eglBase.eglBaseContext)
            surfaceTextureHelper = sth
            val vs = f.createVideoSource(capturer.isScreencast)
            videoSource = vs
            capturer.initialize(sth, context, vs.capturerObserver)
            vs.adaptOutputFormat(capW, capH, 60)
            capturer.startCapture(capW, capH, 60)
            vt = f.createVideoTrack("DD_SCREEN", vs)
        }

        vt.setEnabled(true)
        localVideoTrack = vt
        val sender = pc.addTrack(vt, listOf("DD_STREAM"))
        localVideoSender = sender
        try {
            val params = sender.parameters
            params.degradationPreference = RtpParameters.DegradationPreference.MAINTAIN_RESOLUTION
            val minBitrate = (bitrateBps / 3).coerceAtLeast(2_000_000)
            for (enc in params.encodings) {
                enc.minBitrateBps = minBitrate
                enc.maxBitrateBps = bitrateBps
                enc.maxFramerate = 60
            }
            sender.parameters = params
        } catch (_: Exception) {
        }

        val maxKbps = (bitrateBps / 1000).coerceAtLeast(2000)
        pc.createOffer(object : SimpleSdpObserver() {
            override fun onCreateSuccess(sdp: SessionDescription) {
                val tuned = SessionDescription(sdp.type, preferH264InSdp(sdp.description, maxKbps))
                pc.setLocalDescription(SimpleSdpObserver(), tuned)
                sendControl(
                    JSONObject().apply {
                        put("type", "renegotiate_offer")
                        put("sdp", tuned.description)
                    },
                )
            }
        }, MediaConstraints())
    }

    private fun preferH264InSdp(sdp: String, maxBitrateKbps: Int): String {
        val lines = sdp.split("\r\n").toMutableList()
        // Strip TWCC so Android relies on our 16 Mbps REMB + RTCP RR loss BWE instead of delay-based panic
        lines.removeAll { l ->
            l.contains("transport-cc", ignoreCase = true) ||
                l.contains("draft-holmer-rmcat-transport-wide-cc", ignoreCase = true)
        }
        val mVideoIdx = lines.indexOfFirst { it.startsWith("m=video ") }
        if (mVideoIdx < 0) return sdp

        val videoSectionEnd = lines.withIndex()
            .firstOrNull { (idx, l) -> idx > mVideoIdx && l.startsWith("m=") }
            ?.index ?: lines.size

        val h264Pts = mutableListOf<String>()
        val ptRegex = Regex("^a=rtpmap:(\\d+) H264/", RegexOption.IGNORE_CASE)
        for (i in mVideoIdx until videoSectionEnd) {
            val m = ptRegex.find(lines[i])
            if (m != null) h264Pts.add(m.groupValues[1])
        }
        if (h264Pts.isEmpty()) return sdp

        val parts = lines[mVideoIdx].split(" ")
        if (parts.size > 3) {
            val header = parts.take(3)
            val payloads = parts.drop(3)
            val reordered = h264Pts.filter { it in payloads } + payloads.filter { it !in h264Pts }
            lines[mVideoIdx] = (header + reordered).joinToString(" ")
        }

        // Set steady high start/min/max bitrates so motion after idle never probes from ~300 kbps
        val startKbps = maxBitrateKbps.coerceAtMost(8000)
        val bweParams = "x-google-min-bitrate=2000;x-google-start-bitrate=$startKbps;x-google-max-bitrate=$maxBitrateKbps"
        for (i in mVideoIdx until videoSectionEnd) {
            val line = lines[i]
            if (line.startsWith("a=fmtp:")) {
                val pt = line.substringAfter("a=fmtp:").substringBefore(" ")
                if (pt in h264Pts && !line.contains("x-google-start-bitrate")) {
                    lines[i] = "$line;$bweParams"
                }
            }
        }

        // Remove any existing b=AS: inside m=video section and inject target b=AS after c=IN
        var removedCount = 0
        for (i in (videoSectionEnd - 1) downTo (mVideoIdx + 1)) {
            if (lines[i].startsWith("b=AS:")) {
                lines.removeAt(i)
                removedCount++
            }
        }
        val adjustedEnd = videoSectionEnd - removedCount
        val cLineIdx = ((mVideoIdx + 1) until adjustedEnd).firstOrNull { lines[it].startsWith("c=") }
        val insertAt = if (cLineIdx != null) cLineIdx + 1 else mVideoIdx + 1
        lines.add(insertAt, "b=AS:$maxBitrateKbps")

        return lines.joinToString("\r\n")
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
        if (closed) return
        closed = true
        executor.execute {
            try {
                sendControl(
                    JSONObject().apply {
                        put("type", "session_bye")
                        if (reason != null) put("reason", reason)
                    },
                )
            } catch (_: Exception) {
            }
            if (sharedCapture == null) {
                try {
                    screenCapturer?.stopCapture()
                    screenCapturer?.dispose()
                } catch (_: Exception) {
                }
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
        }
    }
}

open class SimpleSdpObserver : SdpObserver {
    override fun onCreateSuccess(sdp: SessionDescription) {}
    override fun onSetSuccess() {}
    override fun onCreateFailure(error: String) {}
    override fun onSetFailure(error: String) {}
}
