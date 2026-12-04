package com.directdesk.p2p.webrtc

import android.content.Context
import android.os.Environment
import com.directdesk.p2p.crypto.Bip340Schnorr
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.nio.ByteBuffer
import java.security.MessageDigest

data class FileFrame(
    val transferId: String,
    val offset: Long,
    val totalSize: Long,
    val eof: Boolean,
    val sha256: String?,
    val payload: ByteArray,
)

class IncomingFileTransfer(
    val transferId: String,
    val fileName: String,
    val expectedSize: Long,
    val expectedSha256: String,
    private val context: Context,
) {
    private val tempFile: File
    private val fos: FileOutputStream
    private val digest = MessageDigest.getInstance("SHA-256")
    private var receivedBytes = 0L

    init {
        val dir = getDirectDeskDownloadDir(context)
        dir.mkdirs()
        tempFile = File(dir, ".tmp_${transferId}_${sanitizeFileName(fileName)}")
        fos = FileOutputStream(tempFile)
    }

    fun addChunk(frame: FileFrame): Double {
        if (frame.payload.isNotEmpty()) {
            fos.write(frame.payload)
            digest.update(frame.payload)
            receivedBytes += frame.payload.size
        }
        return if (expectedSize > 0) (receivedBytes.toDouble() / expectedSize.toDouble()).coerceIn(0.0, 1.0) else 1.0
    }

    fun finalizeFile(): File {
        fos.flush()
        fos.close()
        if (receivedBytes != expectedSize) {
            tempFile.delete()
            error("Size mismatch: expected $expectedSize got $receivedBytes")
        }
        val actualSha = Bip340Schnorr.toHex(digest.digest())
        if (!actualSha.equals(expectedSha256, ignoreCase = true)) {
            tempFile.delete()
            error("SHA-256 mismatch: expected $expectedSha256 got $actualSha")
        }
        val dir = getDirectDeskDownloadDir(context)
        val cleanName = sanitizeFileName(fileName)
        var target = File(dir, cleanName)
        if (target.exists()) {
            val dot = cleanName.lastIndexOf('.')
            val stem = if (dot > 0) cleanName.substring(0, dot) else cleanName
            val ext = if (dot > 0) cleanName.substring(dot) else ""
            target = File(dir, "${stem}_${System.currentTimeMillis()}$ext")
        }
        if (!tempFile.renameTo(target)) {
            tempFile.copyTo(target, overwrite = true)
            tempFile.delete()
        }
        return target
    }

    companion object {
        fun sanitizeFileName(raw: String): String {
            val base = raw.substringAfterLast('/').substringAfterLast('\\').ifBlank { "file.bin" }
            return base.replace(Regex("[<>:\"/\\\\|?*]"), "_")
        }

        fun getDirectDeskDownloadDir(context: Context): File {
            @Suppress("DEPRECATION")
            val pub = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            val candidate = File(pub, "DirectDesk")
            return try {
                candidate.mkdirs()
                if (candidate.exists() && candidate.canWrite()) candidate
                else File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "DirectDesk")
            } catch (_: Exception) {
                File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "DirectDesk")
            }
        }
    }
}

object FileFrameCodec {
    const val CHUNK_SIZE = 64 * 1024

    fun encode(
        transferId: String,
        offset: Long,
        totalSize: Long,
        eof: Boolean,
        sha256: String?,
        payload: ByteArray,
    ): ByteArray {
        val header = JSONObject().apply {
            put("transferId", transferId)
            put("offset", offset)
            put("totalSize", totalSize)
            put("eof", eof)
            if (sha256 != null) put("sha256", sha256)
        }.toString().toByteArray(Charsets.UTF_8)

        val out = ByteArrayOutputStream(2 + header.size + payload.size)
        out.write((header.size ushr 8) and 0xff)
        out.write(header.size and 0xff)
        out.write(header)
        out.write(payload)
        return out.toByteArray()
    }

    fun decode(buffer: ByteBuffer): FileFrame {
        val total = buffer.remaining()
        require(total >= 2) { "Frame too short" }
        val b0 = buffer.get().toInt() and 0xff
        val b1 = buffer.get().toInt() and 0xff
        val headerLen = (b0 shl 8) or b1
        require(total >= 2 + headerLen) { "Truncated header" }
        val headerBytes = ByteArray(headerLen)
        buffer.get(headerBytes)
        val payload = ByteArray(buffer.remaining())
        buffer.get(payload)

        val json = JSONObject(String(headerBytes, Charsets.UTF_8))
        return FileFrame(
            transferId = json.getString("transferId"),
            offset = json.getLong("offset"),
            totalSize = json.getLong("totalSize"),
            eof = json.getBoolean("eof"),
            sha256 = if (json.has("sha256")) json.optString("sha256") else null,
            payload = payload,
        )
    }
}
