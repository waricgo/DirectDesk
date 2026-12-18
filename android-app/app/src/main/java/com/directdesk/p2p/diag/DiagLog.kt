package com.directdesk.p2p.diag

import android.app.UiModeManager
import android.content.ContentValues
import android.content.Context
import android.content.res.Configuration
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import androidx.annotation.RequiresApi
import androidx.core.content.FileProvider
import com.directdesk.p2p.BuildConfig
import com.directdesk.p2p.webrtc.IncomingFileTransfer
import com.directdesk.p2p.webrtc.ReceivedFile
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

object DiagLog {
    private const val LOG_FILE_NAME = "session.log"
    private const val MAX_LOG_BYTES = 256 * 1024
    private const val MAX_LINE_CHARS = 1400

    private val lock = Any()

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var sessionStartNano: Long = System.nanoTime()

    private val WHITESPACE_REGEX = Regex("""\s+""")
    private val PEM_BLOCK_REGEX = Regex("""-----BEGIN [^-]+-----[\s\S]*?-----END [^-]+-----""")
    private val CANDIDATE_LINE_REGEX = Regex("""(?i)\b(?:a=)?candidate:[^\r\n"'}\]]+""")
    private val CANDIDATE_TYP_REGEX = Regex("""(?i)\btyp\s+(host|srflx|prflx|relay)\b""")
    private val ICE_UFRAG_REGEX = Regex("""(?i)\b(?:a=)?ice[-_]?ufrag\s*[:=]\s*["']?[^\s"'&,;}\]|]+["']?""")
    private val ICE_PWD_REGEX = Regex("""(?i)\b(?:a=)?ice[-_]?pwd\s*[:=]\s*["']?[^\s"'&,;}\]|]+["']?""")
    private val SDP_FINGERPRINT_REGEX =
        Regex("""(?i)\b(?:a=)?fingerprint\s*[:=]\s*["']?(?:sha-\d+\s+)?[0-9a-fA-F:]{4,}["']?""")
    private val SDP_MEDIA_PORT_REGEX = Regex("""(?i)\b(m=(?:video|audio|application)\s+)\d+(\s+\S+)""")
    private val URL_USERINFO_REGEX = Regex("""(?i)\b((?:turns?|stuns?|wss?|https?):(?://)?)[^\s/@]+@""")
    private val KV_SECRET_REGEX = Regex(
        """(?i)(["']?\b(?:password|passwd|passphrase|pwd|pass|turn[\s_-]?pass(?:word)?|turn[\s_-]?cred(?:ential)?|turn[\s_-]?user(?:name)?|credential|secret|private[\s_-]?key|priv[\s_-]?key|public[\s_-]?key|pub[\s_-]?key|pubKeySpkiB64|privKey|pubKey|nonce(?:B64)?|salt(?:B64)?|hmac(?:B64)?|signature|sig|token|auth[\s_-]?token|api[\s_-]?key|shared[\s_-]?secret|ecdh[\s_-]?key|aes[\s_-]?key)\b["']?\s*[:=]\s*)(?:"[^"]*"|'[^']*'|[^\s,;}\])|]+)""",
    )
    private val NOSTR_KEY_REGEX = Regex("""\b(?:nsec|npub)1[0-9a-z]{20,}\b""")
    private val HEX64_REGEX = Regex("""\b[0-9a-fA-F]{64}\b""")
    private val COLON_FINGERPRINT_REGEX = Regex("""\b(?:[0-9a-fA-F]{2}:){3,}[0-9a-fA-F]{2}\b""")
    private val IPV6_BRACKETED_REGEX =
        Regex("""\[(?:[0-9a-fA-F]{0,4}:){2,7}[0-9a-fA-F]{0,4}(?:%[0-9A-Za-z._-]+)?\](?::\d{1,5})?""")
    private val IPV6_UNBRACKETED_REGEX = Regex(
        """(?<![0-9a-zA-Z_:])(?:""" +
            """(?:[0-9a-fA-F]{1,4}:){6}(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)|""" +
            """::(?:[fF]{4}(?::0{1,4})?:)?(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,5}:(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)|""" +
            """(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,5}(?::[0-9a-fA-F]{1,4}){1,2}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,4}(?::[0-9a-fA-F]{1,4}){1,3}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,3}(?::[0-9a-fA-F]{1,4}){1,4}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,2}(?::[0-9a-fA-F]{1,4}){1,5}|""" +
            """[0-9a-fA-F]{1,4}:(?::[0-9a-fA-F]{1,4}){1,6}|""" +
            """:(?::[0-9a-fA-F]{1,4}){1,7}|""" +
            """(?:[0-9a-fA-F]{1,4}:){1,7}:|""" +
            """::""" +
            """)(?:%[0-9A-Za-z._-]+)?(?::\d{1,5})?(?![0-9a-zA-Z_:])""",
    )
    private val IPV4_REGEX = Regex(
        """(?<![0-9.])(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)(?::\d{1,5})?(?![0-9.])""",
    )
    private val RADDR_REGEX = Regex("""(?i)\b(raddr\s+)\S+""")
    private val PORT_FIELD_REGEX = Regex("""(?i)\b(r?port\s*[:=\s]\s*)\d{1,5}\b""")
    private val HOST_PORT_REGEX = Regex("""(?i)((?:[a-z0-9-]+\.)+[a-z]{2,}):\d{2,5}\b""")
    private val PAIRING_CODE_REGEX = Regex("""\b\d{3}[\s-]?\d{3}[\s-]?\d{3}\b""")

    fun init(context: Context) {
        appContext = context.applicationContext
    }

    fun startSession(context: Context, role: String) {
        val ctx = context.applicationContext
        appContext = ctx
        val uiMode = try {
            ctx.getSystemService(Context.UI_MODE_SERVICE) as? UiModeManager
        } catch (_: Exception) {
            null
        }
        val isTv = uiMode?.currentModeType == Configuration.UI_MODE_TYPE_TELEVISION
        val cleanRole = sanitizeSingleLine(role, 64)
        val bannerLine =
            "=== DirectDesk ${BuildConfig.VERSION_NAME} | android=${Build.VERSION.SDK_INT} (${Build.MANUFACTURER} ${Build.MODEL}, tv=$isTv) | role=$cleanRole ==="

        synchronized(lock) {
            sessionStartNano = System.nanoTime()
            val file = logFile(ctx)
            val prefix = if (file.exists() && file.length() > 0L) "\n" else ""
            appendBytesLocked(file, "$prefix$bannerLine\n".toByteArray(Charsets.UTF_8))
        }
    }

    fun log(tag: String, message: String) {
        val ctx = appContext ?: return
        val cleanTag = sanitizeSingleLine(tag, 32).ifEmpty { "LOG" }
        val redacted = redactSensitive(message)
        val cleanMsg = sanitizeSingleLine(redacted, MAX_LINE_CHARS)

        synchronized(lock) {
            val elapsedMs = ((System.nanoTime() - sessionStartNano) / 1_000_000L).coerceAtLeast(0L)
            val formatted = "[+${elapsedMs}ms] [$cleanTag] $cleanMsg".take(MAX_LINE_CHARS) + "\n"
            appendBytesLocked(logFile(ctx), formatted.toByteArray(Charsets.UTF_8))
        }
    }

    /**
     * Pure Kotlin/JVM privacy-safe SDP summary (zero Android framework calls).
     * Strips all IPv4/IPv6 addresses, ports, candidate endpoints, ICE credentials, and fingerprints.
     */
    fun summarizeSdp(sdp: String): String {
        val parts = ArrayList<String>()
        val codecPts = HashSet<String>()
        var hostCands = 0
        var srflxCands = 0
        var prflxCands = 0
        var relayCands = 0

        for (raw in sdp.lineSequence()) {
            val line = raw.trim()
            if (line.isEmpty()) continue
            when {
                line.startsWith("m=") -> {
                    codecPts.clear()
                    val rest = line.substring(2)
                    val toks = rest.split(WHITESPACE_REGEX).filter { it.isNotEmpty() }
                    val media = toks.getOrNull(0) ?: "?"
                    val proto = toks.getOrNull(2) ?: "?"
                    val fmts = if (toks.size > 3) toks.subList(3, minOf(toks.size, 11)) else emptyList()
                    parts.add("m=$media <p> $proto [${fmts.joinToString(",")}]")
                }
                line == "a=sendonly" || line == "a=recvonly" || line == "a=sendrecv" || line == "a=inactive" -> {
                    parts.add(line)
                }
                line.startsWith("a=rtpmap:") -> {
                    val rest = line.substring("a=rtpmap:".length)
                    val lower = rest.lowercase(Locale.US)
                    if (lower.contains("h264") ||
                        lower.contains("vp8") ||
                        lower.contains("vp9") ||
                        lower.contains("av1") ||
                        lower.contains("opus")
                    ) {
                        val spaceIdx = rest.indexOf(' ')
                        if (spaceIdx > 0) {
                            codecPts.add(rest.substring(0, spaceIdx))
                        }
                        parts.add("rtpmap:${redactSensitive(rest)}")
                    }
                }
                line.startsWith("a=fmtp:") -> {
                    val rest = line.substring("a=fmtp:".length)
                    val pt = rest.split(WHITESPACE_REGEX).firstOrNull().orEmpty()
                    val lower = rest.lowercase(Locale.US)
                    if (pt in codecPts ||
                        lower.contains("profile-level-id") ||
                        lower.contains("useinbandfec")
                    ) {
                        parts.add("fmtp:${redactSensitive(rest)}")
                    }
                }
                line.startsWith("a=candidate:") -> {
                    var prevTyp = false
                    for (tok in line.split(WHITESPACE_REGEX)) {
                        if (prevTyp) {
                            when (tok.lowercase(Locale.US)) {
                                "host" -> hostCands++
                                "srflx" -> srflxCands++
                                "prflx" -> prflxCands++
                                "relay" -> relayCands++
                            }
                            break
                        }
                        if (tok.equals("typ", ignoreCase = true)) {
                            prevTyp = true
                        }
                    }
                }
            }
        }

        parts.add(0, "cands(host=$hostCands,srflx=$srflxCands,prflx=$prflxCands,relay=$relayCands)")
        return redactSensitive(parts.joinToString(" | "))
    }

    /**
     * Classifies an ICE candidate SDP string strictly by type without ever returning IPs or ports.
     */
    fun classifyCandidate(candidateSdp: String): String {
        var prevTyp = false
        for (tok in candidateSdp.split(WHITESPACE_REGEX)) {
            if (prevTyp) {
                return when (tok.lowercase(Locale.US)) {
                    "host" -> "host"
                    "srflx" -> "srflx"
                    "prflx" -> "prflx"
                    "relay" -> "relay"
                    else -> "other"
                }
            }
            if (tok.equals("typ", ignoreCase = true)) {
                prevTyp = true
            }
        }
        return "other"
    }

    /**
     * Pure Kotlin/JVM sensitive data redactor (zero Android framework calls).
     */
    internal fun redactSensitive(text: String): String {
        if (text.isEmpty()) return text
        var out = PEM_BLOCK_REGEX.replace(text, "<pem-redacted>")
        out = CANDIDATE_LINE_REGEX.replace(out) { m ->
            val typ = CANDIDATE_TYP_REGEX.find(m.value)?.groupValues?.getOrNull(1)?.lowercase(Locale.US)
            if (typ != null) "candidate($typ)" else "candidate(<redacted>)"
        }
        out = ICE_UFRAG_REGEX.replace(out, "ice-ufrag:<redacted>")
        out = ICE_PWD_REGEX.replace(out, "ice-pwd:<redacted>")
        out = SDP_FINGERPRINT_REGEX.replace(out, "fingerprint:<redacted>")
        out = SDP_MEDIA_PORT_REGEX.replace(out, "\$1<p>\$2")
        out = URL_USERINFO_REGEX.replace(out, "\$1<redacted>@")
        out = KV_SECRET_REGEX.replace(out, "\$1<redacted>")
        out = NOSTR_KEY_REGEX.replace(out, "<key>")
        out = HEX64_REGEX.replace(out, "<hex64>")
        out = COLON_FINGERPRINT_REGEX.replace(out, "<fp>")
        out = IPV6_BRACKETED_REGEX.replace(out, "<ip>")
        out = IPV6_UNBRACKETED_REGEX.replace(out, "<ip>")
        out = IPV4_REGEX.replace(out, "<ip>")
        out = RADDR_REGEX.replace(out, "\$1<ip>")
        out = PORT_FIELD_REGEX.replace(out, "\$1<p>")
        out = HOST_PORT_REGEX.replace(out, "\$1:<p>")
        out = PAIRING_CODE_REGEX.replace(out, "<id>")
        return out
    }

    fun readAll(context: Context): String {
        val ctx = context.applicationContext
        appContext = ctx
        synchronized(lock) {
            val file = logFile(ctx)
            if (!file.exists() || file.length() == 0L) return ""
            return try {
                file.readText(Charsets.UTF_8)
            } catch (_: Exception) {
                ""
            }
        }
    }

    fun clear(context: Context) {
        val ctx = context.applicationContext
        appContext = ctx
        synchronized(lock) {
            val file = logFile(ctx)
            try {
                if (file.exists() && !file.delete()) {
                    FileOutputStream(file, false).use { }
                }
            } catch (_: Exception) {
            }
        }
    }

    fun exportToDownloads(context: Context): ReceivedFile {
        val ctx = context.applicationContext
        appContext = ctx
        val content = readAll(ctx).ifBlank { "(empty)\n" }
        val contentBytes = content.toByteArray(Charsets.UTF_8)
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss", Locale.US).format(Date())
        val fileName = "directdesk-session-$stamp.log"
        val mimeType = "text/plain"

        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            try {
                saveViaMediaStoreDownloads(ctx, contentBytes, fileName, mimeType)
            } catch (_: Exception) {
                saveToLegacyFile(ctx, contentBytes, fileName, mimeType)
            }
        } else {
            saveToLegacyFile(ctx, contentBytes, fileName, mimeType)
        }
    }

    private fun logFile(ctx: Context): File = File(ctx.filesDir, LOG_FILE_NAME)

    private fun sanitizeSingleLine(raw: String, maxChars: Int): String {
        val limit = minOf(raw.length, maxChars)
        val sb = StringBuilder(limit)
        for (i in 0 until limit) {
            val ch = raw[i]
            sb.append(if (ch == '\r' || ch == '\n') ' ' else ch)
        }
        return sb.toString()
    }

    private fun appendBytesLocked(file: File, lineBytes: ByteArray) {
        try {
            file.parentFile?.mkdirs()
            val toAppend = if (lineBytes.size > MAX_LOG_BYTES) {
                lineBytes.copyOfRange(lineBytes.size - MAX_LOG_BYTES, lineBytes.size)
            } else {
                lineBytes
            }
            if (file.exists() && file.length() + toAppend.size > MAX_LOG_BYTES) {
                val existing = file.readBytes()
                val maxKeep = (MAX_LOG_BYTES - toAppend.size).coerceAtLeast(0)
                var start = (existing.size - maxKeep).coerceAtLeast(0)
                if (start > 0 && start < existing.size) {
                    var nl = start
                    while (nl < existing.size && existing[nl] != '\n'.code.toByte()) {
                        nl++
                    }
                    start = if (nl < existing.size) nl + 1 else existing.size
                }
                while (start < existing.size && (existing[start].toInt() and 0xC0) == 0x80) {
                    start++
                }
                FileOutputStream(file, false).use { out ->
                    if (start < existing.size) {
                        out.write(existing, start, existing.size - start)
                    }
                    out.write(toAppend)
                    out.flush()
                }
            } else {
                FileOutputStream(file, true).use { out ->
                    out.write(toAppend)
                    out.flush()
                }
            }
        } catch (_: Exception) {
        }
    }

    @RequiresApi(Build.VERSION_CODES.Q)
    private fun saveViaMediaStoreDownloads(
        context: Context,
        contentBytes: ByteArray,
        fileName: String,
        mimeType: String,
    ): ReceivedFile {
        val resolver = context.contentResolver
        val relPath = "${Environment.DIRECTORY_DOWNLOADS}/DirectDesk"
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, fileName)
            put(MediaStore.Downloads.MIME_TYPE, mimeType)
            put(MediaStore.Downloads.RELATIVE_PATH, relPath)
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: error("MediaStore insert returned null")
        try {
            resolver.openOutputStream(uri)?.use { out ->
                out.write(contentBytes)
                out.flush()
            } ?: error("MediaStore openOutputStream returned null")
            val doneValues = ContentValues().apply {
                put(MediaStore.Downloads.IS_PENDING, 0)
            }
            resolver.update(uri, doneValues, null, null)
            var finalName = fileName
            try {
                resolver.query(uri, arrayOf(MediaStore.Downloads.DISPLAY_NAME), null, null, null)?.use { cursor ->
                    if (cursor.moveToFirst()) {
                        val idx = cursor.getColumnIndex(MediaStore.Downloads.DISPLAY_NAME)
                        if (idx >= 0) {
                            cursor.getString(idx)?.takeIf { it.isNotBlank() }?.let { finalName = it }
                        }
                    }
                }
            } catch (_: Exception) {
            }
            return ReceivedFile(
                displayName = finalName,
                contentUri = uri,
                mimeType = mimeType,
                locationLabel = "Download/DirectDesk",
            )
        } catch (e: Exception) {
            try {
                resolver.delete(uri, null, null)
            } catch (_: Exception) {
            }
            throw e
        }
    }

    private fun saveToLegacyFile(
        context: Context,
        contentBytes: ByteArray,
        fileName: String,
        mimeType: String,
    ): ReceivedFile {
        val dir = IncomingFileTransfer.getDirectDeskDownloadDir(context)
        dir.mkdirs()
        var target = File(dir, fileName)
        if (target.exists()) {
            val dot = fileName.lastIndexOf('.')
            val stem = if (dot > 0) fileName.substring(0, dot) else fileName
            val ext = if (dot > 0) fileName.substring(dot) else ""
            target = File(dir, "${stem}_${System.currentTimeMillis()}$ext")
        }
        FileOutputStream(target, false).use { out ->
            out.write(contentBytes)
            out.flush()
        }
        try {
            MediaScannerConnection.scanFile(context, arrayOf(target.absolutePath), arrayOf(mimeType), null)
        } catch (_: Exception) {
        }
        val uri = try {
            FileProvider.getUriForFile(context, "${context.packageName}.fileprovider", target)
        } catch (_: Exception) {
            Uri.fromFile(target)
        }
        @Suppress("DEPRECATION")
        val pubDir = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
        val isPublic = try {
            target.canonicalPath.startsWith(pubDir.canonicalPath)
        } catch (_: Exception) {
            false
        }
        val locationLabel = if (isPublic) {
            "Download/DirectDesk"
        } else {
            "Android/data/${context.packageName}/files/Download/DirectDesk"
        }
        return ReceivedFile(
            displayName = target.name,
            contentUri = uri,
            mimeType = mimeType,
            locationLabel = locationLabel,
        )
    }
}
