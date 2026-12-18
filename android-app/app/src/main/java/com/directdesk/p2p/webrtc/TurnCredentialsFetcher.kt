package com.directdesk.p2p.webrtc

import com.directdesk.p2p.BuildConfig
import com.directdesk.p2p.diag.DiagLog
import org.json.JSONArray
import org.json.JSONObject
import org.webrtc.PeerConnection
import java.net.HttpURLConnection
import java.net.URL
import java.util.Locale
import java.util.concurrent.Executors

data class ParsedIceServer(
    val urls: List<String>,
    val username: String,
    val credential: String,
)

object TurnCredentialsFetcher {
    private const val CACHE_TTL_MS = 90L * 60L * 1000L
    private const val TIMEOUT_MS = 2500

    private val lock = Any()
    private val prefetchExecutor = Executors.newSingleThreadExecutor()

    @Volatile
    private var cachedKey: String? = null

    @Volatile
    private var cachedAtMs: Long = 0L

    @Volatile
    private var cachedTurnServers: List<ParsedIceServer> = emptyList()

    private val URL_SPLIT_REGEX = Regex("""[,;\s]+""")

    /**
     * Normalizes a STUN/TURN URL for native libwebrtc: trims, lowercases scheme,
     * removes accidental `//` after scheme, and strips query params from `stun:`.
     */
    fun normalizeIceUrl(raw: String): String? {
        val trimmed = raw.trim()
        if (trimmed.isEmpty()) return null
        val lower = trimmed.lowercase(Locale.US)
        val normalized = when {
            lower.startsWith("turns://") -> "turns:" + trimmed.substring("turns://".length).trim()
            lower.startsWith("turn://") -> "turn:" + trimmed.substring("turn://".length).trim()
            lower.startsWith("stuns://") -> "stuns:" + trimmed.substring("stuns://".length).trim()
            lower.startsWith("stun://") -> "stun:" + trimmed.substring("stun://".length).trim()
            lower.startsWith("turns:") ||
                lower.startsWith("turn:") ||
                lower.startsWith("stuns:") ||
                lower.startsWith("stun:") -> {
                val colon = trimmed.indexOf(':')
                if (colon <= 0) return null
                "${lower.substring(0, colon)}:${trimmed.substring(colon + 1).trim()}"
            }
            else -> return null
        }
        val body = normalized.substringAfter(':', "")
        if (body.isEmpty() || body.contains("://")) return null
        return if (normalized.startsWith("stun:") || normalized.startsWith("stuns:")) {
            normalized.substringBefore('?')
        } else {
            normalized
        }
    }

    fun isHttpsEndpoint(raw: String): Boolean =
        raw.trim().lowercase(Locale.US).startsWith("https://")

    fun parseCustomTurnUrls(raw: String): List<String> {
        val out = LinkedHashSet<String>()
        for (tok in raw.split(URL_SPLIT_REGEX)) {
            val clean = normalizeIceUrl(tok) ?: continue
            out.add(clean)
        }
        return out.toList()
    }

    fun parseIceServersJson(jsonStr: String): List<ParsedIceServer> {
        val root = try {
            JSONObject(jsonStr)
        } catch (_: Exception) {
            return emptyList()
        }
        val rawField = root.opt("iceServers") ?: return emptyList()
        val items = mutableListOf<JSONObject>()
        when (rawField) {
            is JSONArray -> {
                for (i in 0 until rawField.length()) {
                    rawField.optJSONObject(i)?.let { items.add(it) }
                }
            }
            is JSONObject -> items.add(rawField)
            else -> return emptyList()
        }

        val out = mutableListOf<ParsedIceServer>()
        for (item in items) {
            val username = item.optString("username", "").trim()
            val credential = item.optString("credential", "").trim()
            val hasCreds = username.isNotEmpty() && credential.isNotEmpty()
            val rawUrls = mutableListOf<String>()
            when (val u = item.opt("urls")) {
                is String -> rawUrls.add(u)
                is JSONArray -> {
                    for (j in 0 until u.length()) {
                        u.optString(j, "").takeIf { it.isNotBlank() }?.let { rawUrls.add(it) }
                    }
                }
            }
            val cleanUrls = LinkedHashSet<String>()
            for (raw in rawUrls) {
                val clean = normalizeIceUrl(raw) ?: continue
                val isTurn = clean.startsWith("turn:") || clean.startsWith("turns:")
                if (isTurn && !hasCreds) continue
                cleanUrls.add(clean)
            }
            if (cleanUrls.isNotEmpty()) {
                out.add(ParsedIceServer(cleanUrls.toList(), username, credential))
            }
        }
        return out
    }

    fun prefetchEndpointAsync(endpointUrl: String, bearerToken: String = "") {
        val cleanUrl = endpointUrl.trim()
        if (!isHttpsEndpoint(cleanUrl)) return
        try {
            prefetchExecutor.execute {
                fetchTurnServersBlocking(cleanUrl, bearerToken.trim())
            }
        } catch (_: Exception) {
        }
    }

    fun getTurnIceServersFromEndpoint(
        endpointUrl: String,
        bearerToken: String = "",
    ): List<PeerConnection.IceServer> {
        val cleanUrl = endpointUrl.trim()
        if (!isHttpsEndpoint(cleanUrl)) return emptyList()
        val parsed = fetchTurnServersBlocking(cleanUrl, bearerToken.trim())
        val result = mutableListOf<PeerConnection.IceServer>()
        for (srv in parsed) {
            val turnOnly = srv.urls.filter { it.startsWith("turn:") || it.startsWith("turns:") }
            if (turnOnly.isNotEmpty() && srv.username.isNotEmpty() && srv.credential.isNotEmpty()) {
                result.add(
                    PeerConnection.IceServer.builder(turnOnly)
                        .setUsername(srv.username)
                        .setPassword(srv.credential)
                        .createIceServer(),
                )
            }
        }
        return result
    }

    private fun fetchTurnServersBlocking(
        endpointUrl: String,
        bearerToken: String,
    ): List<ParsedIceServer> {
        val key = "$endpointUrl|$bearerToken"
        val now = System.currentTimeMillis()
        synchronized(lock) {
            if (cachedKey == key && cachedTurnServers.isNotEmpty() && (now - cachedAtMs) < CACHE_TTL_MS) {
                return cachedTurnServers
            }
        }

        var conn: HttpURLConnection? = null
        return try {
            conn = (URL(endpointUrl).openConnection() as HttpURLConnection).apply {
                requestMethod = "GET"
                connectTimeout = TIMEOUT_MS
                readTimeout = TIMEOUT_MS
                setRequestProperty("User-Agent", "DirectDesk/${BuildConfig.VERSION_NAME}")
                setRequestProperty("Accept", "application/json")
                if (bearerToken.isNotEmpty()) {
                    setRequestProperty("Authorization", "Bearer $bearerToken")
                }
            }
            val code = conn.responseCode
            if (code !in 200..299) {
                DiagLog.log("ICE", "turn_fetch_http_status=$code")
                return emptyList()
            }
            val body = conn.inputStream.bufferedReader(Charsets.UTF_8).use { it.readText() }
            val parsed = parseIceServersJson(body)
            val turnOnly = parsed.filter { s ->
                s.username.isNotEmpty() &&
                    s.credential.isNotEmpty() &&
                    s.urls.any { it.startsWith("turn:") || it.startsWith("turns:") }
            }
            if (turnOnly.isNotEmpty()) {
                synchronized(lock) {
                    cachedKey = key
                    cachedTurnServers = turnOnly
                    cachedAtMs = System.currentTimeMillis()
                }
            }
            turnOnly
        } catch (_: Exception) {
            DiagLog.log("ICE", "turn_fetch_transport_err")
            emptyList()
        } finally {
            try {
                conn?.disconnect()
            } catch (_: Exception) {
            }
        }
    }
}
