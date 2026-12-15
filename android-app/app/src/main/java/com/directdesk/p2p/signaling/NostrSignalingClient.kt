package com.directdesk.p2p.signaling

import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.crypto.E2eeCrypto
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONArray
import org.json.JSONObject
import java.security.KeyPair
import java.util.Collections
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledExecutorService
import java.util.concurrent.TimeUnit

class NostrSignalingClient(
    private val role: String, // "host" or "client"
    private val targetRoomDeviceId: String,
    private val relays: List<String>,
    private val onRelayStatus: (open: Int, total: Int) -> Unit,
    private val onPeerReady: (peerSessionId: String) -> Unit,
    private val onPayload: (peerSessionId: String, payload: JSONObject) -> Unit,
) {
    companion object {
        const val NOSTR_EPHEMERAL_KIND = 25950

        /**
         * RFC 8259 / JS JSON.stringify-compatible escaping without escaping '/' as '\/',
         * required so NIP-01 SHA-256 event IDs match Nostr relays verbatim.
         */
        fun jsonEscape(value: String): String {
            val sb = StringBuilder(value.length + 16)
            sb.append('"')
            for (ch in value) {
                when (ch) {
                    '"' -> sb.append("\\\"")
                    '\\' -> sb.append("\\\\")
                    '\b' -> sb.append("\\b")
                    '\u000C' -> sb.append("\\f")
                    '\n' -> sb.append("\\n")
                    '\r' -> sb.append("\\r")
                    '\t' -> sb.append("\\t")
                    else -> {
                        if (ch.code < 0x20) {
                            sb.append("\\u%04x".format(ch.code))
                        } else {
                            sb.append(ch)
                        }
                    }
                }
            }
            sb.append('"')
            return sb.toString()
        }

        fun buildSignedEventJson(
            privKey32: ByteArray,
            roomTag: String,
            content: String,
            createdAt: Long = System.currentTimeMillis() / 1000L,
        ): Pair<String, String> {
            val pubHex = Bip340Schnorr.toHex(Bip340Schnorr.getPublicKeyXOnly(privKey32))
            val escapedContent = jsonEscape(content)
            val serialized = "[0,\"$pubHex\",$createdAt,$NOSTR_EPHEMERAL_KIND,[[\"t\",\"$roomTag\"]],$escapedContent]"
            val idBytes = Bip340Schnorr.sha256(serialized.toByteArray(Charsets.UTF_8))
            val idHex = Bip340Schnorr.toHex(idBytes)
            val sigHex = Bip340Schnorr.toHex(Bip340Schnorr.sign(idBytes, privKey32))

            val evJson = JSONObject().apply {
                put("id", idHex)
                put("pubkey", pubHex)
                put("created_at", createdAt)
                put("kind", NOSTR_EPHEMERAL_KIND)
                put("tags", JSONArray().apply { put(JSONArray().apply { put("t"); put(roomTag) }) })
                put("content", content)
                put("sig", sigHex)
            }
            return idHex to evJson.toString()
        }

        fun verifyEvent(ev: JSONObject): Boolean {
            return try {
                val pub = ev.getString("pubkey")
                val createdAt = ev.getLong("created_at")
                val kind = ev.getInt("kind")
                val tags = ev.getJSONArray("tags")
                val content = ev.getString("content")
                val id = ev.getString("id")
                val sig = ev.getString("sig")

                val tagsSb = StringBuilder("[")
                for (i in 0 until tags.length()) {
                    if (i > 0) tagsSb.append(',')
                    val inner = tags.getJSONArray(i)
                    tagsSb.append('[')
                    for (j in 0 until inner.length()) {
                        if (j > 0) tagsSb.append(',')
                        tagsSb.append(jsonEscape(inner.getString(j)))
                    }
                    tagsSb.append(']')
                }
                tagsSb.append(']')

                val serialized = "[0,${jsonEscape(pub)},$createdAt,$kind,$tagsSb,${jsonEscape(content)}]"
                val idBytes = Bip340Schnorr.sha256(serialized.toByteArray(Charsets.UTF_8))
                if (Bip340Schnorr.toHex(idBytes) != id) return false
                Bip340Schnorr.verify(idBytes, Bip340Schnorr.fromHex(pub), Bip340Schnorr.fromHex(sig))
            } catch (_: Exception) {
                false
            }
        }
    }

    val sessionId: String = UUID.randomUUID().toString()
    private val nostrPriv = Bip340Schnorr.generatePrivateKey()
    private val ephKeyPair: KeyPair = E2eeCrypto.generateP256KeyPair()
    private val ephPubSpkiB64: String = E2eeCrypto.b64Encode(ephKeyPair.public.encoded)
    private val roomTag: String = E2eeCrypto.computeRoomTag(targetRoomDeviceId)
    private val subId: String = "dd_${UUID.randomUUID().toString().substring(0, 8)}"

    private val client = OkHttpClient.Builder()
        .pingInterval(20, TimeUnit.SECONDS)
        .connectTimeout(8, TimeUnit.SECONDS)
        .build()

    private val sockets = ConcurrentHashMap<String, WebSocket>()
    private val seenEvents = Collections.newSetFromMap(ConcurrentHashMap<String, Boolean>())
    private val peerEphKeys = ConcurrentHashMap<String, String>()
    private val reconnectAttempts = ConcurrentHashMap<String, Int>()
    private val pendingReconnects = ConcurrentHashMap<String, Boolean>()
    private var retryExecutor: ScheduledExecutorService? = null
    private var reconnectExecutor: ScheduledExecutorService? = null
    @Volatile
    private var closed = false

    fun start() {
        closed = false
        reconnectAttempts.clear()
        pendingReconnects.clear()
        reconnectExecutor?.shutdownNow()
        reconnectExecutor = Executors.newSingleThreadScheduledExecutor()
        for (url in relays) {
            connectRelay(url)
        }
        if (role == "client") {
            val exec = Executors.newSingleThreadScheduledExecutor()
            retryExecutor = exec
            exec.scheduleAtFixedRate({
                if (closed || peerEphKeys.isNotEmpty()) {
                    exec.shutdown()
                } else {
                    sendHello()
                }
            }, 1500, 1500, TimeUnit.MILLISECONDS)
        }
    }

    private fun scheduleReconnect(url: String) {
        if (closed) return
        val exec = reconnectExecutor ?: return
        if (exec.isShutdown) return
        if (pendingReconnects.putIfAbsent(url, true) != null) return
        val attempt = reconnectAttempts[url] ?: 0
        reconnectAttempts[url] = attempt + 1
        val delayMs = (3000L shl attempt.coerceAtMost(3)).coerceAtMost(30_000L)
        try {
            exec.schedule({
                pendingReconnects.remove(url)
                if (!closed) {
                    connectRelay(url)
                }
            }, delayMs, TimeUnit.MILLISECONDS)
        } catch (_: Exception) {
            pendingReconnects.remove(url)
        }
    }

    private fun connectRelay(url: String) {
        if (closed) return
        val req = Request.Builder().url(url).build()
        client.newWebSocket(req, object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                if (closed) {
                    webSocket.close(1000, "closed")
                    return
                }
                reconnectAttempts[url] = 0
                pendingReconnects.remove(url)
                sockets[url] = webSocket
                val filter = JSONObject().apply {
                    put("kinds", JSONArray().apply { put(NOSTR_EPHEMERAL_KIND) })
                    put("#t", JSONArray().apply { put(roomTag) })
                }
                val reqMsg = JSONArray().apply {
                    put("REQ")
                    put(subId)
                    put(filter)
                }
                webSocket.send(reqMsg.toString())
                onRelayStatus(sockets.size, relays.size)
                if (role == "client" && peerEphKeys.isEmpty()) {
                    sendHello()
                }
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                handleRelayMessage(text)
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                sockets.remove(url, webSocket)
                onRelayStatus(sockets.size, relays.size)
                if (!closed) {
                    scheduleReconnect(url)
                }
            }

            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                sockets.remove(url, webSocket)
                onRelayStatus(sockets.size, relays.size)
                if (!closed) {
                    scheduleReconnect(url)
                }
            }
        })
    }

    private fun publishJson(obj: JSONObject) {
        if (closed) return
        val (evId, evStr) = buildSignedEventJson(nostrPriv, roomTag, obj.toString())
        seenEvents.add(evId)
        val frame = "[\"EVENT\",$evStr]"
        for (ws in sockets.values) {
            ws.send(frame)
        }
    }

    private fun sendHello() {
        val hello = JSONObject().apply {
            put("v", 1)
            put("kind", "sig_hello")
            put("senderSessionId", sessionId)
            put("ephPubSpkiB64", ephPubSpkiB64)
            put("senderRole", "client")
        }
        publishJson(hello)
    }

    private fun sendHelloAck(targetSessionId: String) {
        val ack = JSONObject().apply {
            put("v", 1)
            put("kind", "sig_hello_ack")
            put("senderSessionId", sessionId)
            put("targetSessionId", targetSessionId)
            put("ephPubSpkiB64", ephPubSpkiB64)
            put("senderRole", "host")
        }
        publishJson(ack)
    }

    fun sendEncrypted(targetPeerSessionId: String, payload: JSONObject) {
        val peerPub = peerEphKeys[targetPeerSessionId] ?: return
        val env = E2eeCrypto.encryptSignalingPayload(
            myEcdhKeyPair = ephKeyPair,
            peerPubSpkiB64 = peerPub,
            senderSessionId = sessionId,
            payloadJson = payload,
            targetSessionId = targetPeerSessionId,
        )
        publishJson(env)
    }

    private fun handleRelayMessage(raw: String) {
        val arr = try {
            JSONArray(raw)
        } catch (_: Exception) {
            return
        }
        if (arr.length() < 3 || arr.optString(0) != "EVENT") return
        val ev = arr.optJSONObject(2) ?: return
        val evId = ev.optString("id")
        if (evId.isEmpty() || !seenEvents.add(evId)) return
        if (ev.optInt("kind") != NOSTR_EPHEMERAL_KIND || !verifyEvent(ev)) return

        val msg = try {
            JSONObject(ev.optString("content"))
        } catch (_: Exception) {
            return
        }
        val senderId = msg.optString("senderSessionId")
        if (senderId.isEmpty() || senderId == sessionId) return

        val kind = msg.optString("kind")
        if (kind == "sig_hello" && role == "host") {
            val isNew = peerEphKeys.put(senderId, msg.getString("ephPubSpkiB64")) == null
            sendHelloAck(senderId)
            if (isNew) onPeerReady(senderId)
            return
        }

        if (kind == "sig_hello_ack" && role == "client") {
            if (msg.optString("targetSessionId") == sessionId) {
                val isNew = peerEphKeys.put(senderId, msg.getString("ephPubSpkiB64")) == null
                retryExecutor?.shutdownNow()
                if (isNew) onPeerReady(senderId)
            }
            return
        }

        if (msg.has("ivB64") && msg.has("dataB64")) {
            val target = msg.optString("targetSessionId", "")
            if (target.isNotEmpty() && target != sessionId) return
            try {
                val decrypted = E2eeCrypto.decryptSignalingPayload(ephKeyPair, msg)
                onPayload(senderId, decrypted)
            } catch (_: Exception) {
                // ignore messages for other peers
            }
        }
    }

    fun close() {
        closed = true
        retryExecutor?.shutdownNow()
        retryExecutor = null
        reconnectExecutor?.shutdownNow()
        reconnectExecutor = null
        pendingReconnects.clear()
        for (ws in sockets.values) {
            try {
                ws.send("[\"CLOSE\",\"$subId\"]")
                ws.close(1000, "done")
            } catch (_: Exception) {
            }
        }
        sockets.clear()
        client.dispatcher.executorService.shutdown()
    }
}
