package com.directdesk.p2p.webrtc

import android.app.DownloadManager
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import android.webkit.MimeTypeMap
import androidx.annotation.RequiresApi
import androidx.core.app.NotificationCompat
import androidx.core.content.FileProvider
import com.directdesk.p2p.R
import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.i18n.I18n
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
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

data class ReceivedFile(
    val displayName: String,
    val contentUri: Uri,
    val mimeType: String,
    val locationLabel: String,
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
    @Volatile
    private var streamClosed = false

    init {
        val tempDir = File(context.cacheDir, "incoming_transfers")
        tempDir.mkdirs()
        tempFile = File(tempDir, ".tmp_${transferId}_${sanitizeFileName(fileName)}")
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

    fun abort() {
        closeStreamQuietly()
        try {
            tempFile.delete()
        } catch (_: Exception) {
        }
    }

    private fun closeStreamQuietly() {
        if (streamClosed) return
        streamClosed = true
        try {
            fos.flush()
        } catch (_: Exception) {
        }
        try {
            fos.close()
        } catch (_: Exception) {
        }
    }

    fun finalizeFile(): ReceivedFile {
        closeStreamQuietly()
        if (receivedBytes != expectedSize) {
            tempFile.delete()
            error("Size mismatch: expected $expectedSize got $receivedBytes")
        }
        val actualSha = Bip340Schnorr.toHex(digest.digest())
        if (!actualSha.equals(expectedSha256, ignoreCase = true)) {
            tempFile.delete()
            error("SHA-256 mismatch: expected $expectedSha256 got $actualSha")
        }
        val cleanName = sanitizeFileName(fileName)
        val mimeType = guessMimeType(cleanName)
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                try {
                    saveViaMediaStoreDownloads(context, tempFile, cleanName, mimeType)
                } catch (_: Exception) {
                    saveToLegacyFile(context, tempFile, cleanName, mimeType)
                }
            } else {
                saveToLegacyFile(context, tempFile, cleanName, mimeType)
            }
        } finally {
            try {
                tempFile.delete()
            } catch (_: Exception) {
            }
        }
    }

    companion object {
        fun sanitizeFileName(raw: String): String {
            val base = raw.substringAfterLast('/').substringAfterLast('\\').ifBlank { "file.bin" }
            return base.replace(Regex("[<>:\"/\\\\|?*]"), "_")
        }

        fun guessMimeType(fileName: String): String {
            val ext = fileName.substringAfterLast('.', "").lowercase()
            if (ext.isEmpty() || ext == fileName.lowercase()) return "application/octet-stream"
            return when (ext) {
                "apk" -> "application/vnd.android.package-archive"
                "exe", "msi", "bin", "dll" -> "application/octet-stream"
                "pdf" -> "application/pdf"
                "zip" -> "application/zip"
                "7z" -> "application/x-7z-compressed"
                "rar" -> "application/vnd.rar"
                "txt", "log", "md", "csv" -> "text/plain"
                "json" -> "application/json"
                "png" -> "image/png"
                "jpg", "jpeg" -> "image/jpeg"
                "webp" -> "image/webp"
                "gif" -> "image/gif"
                "mp4" -> "video/mp4"
                "mkv" -> "video/x-matroska"
                "mp3" -> "audio/mpeg"
                "wav" -> "audio/wav"
                "ogg" -> "audio/ogg"
                else -> try {
                    MimeTypeMap.getSingleton()?.getMimeTypeFromExtension(ext) ?: "application/octet-stream"
                } catch (_: Exception) {
                    "application/octet-stream"
                }
            }
        }

        @RequiresApi(Build.VERSION_CODES.Q)
        private fun saveViaMediaStoreDownloads(
            context: Context,
            sourceFile: File,
            cleanName: String,
            mimeType: String,
        ): ReceivedFile {
            val resolver = context.contentResolver
            val relPath = "${Environment.DIRECTORY_DOWNLOADS}/DirectDesk"
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, cleanName)
                put(MediaStore.Downloads.MIME_TYPE, mimeType)
                put(MediaStore.Downloads.RELATIVE_PATH, relPath)
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: error("MediaStore insert returned null")
            try {
                resolver.openOutputStream(uri)?.use { out ->
                    FileInputStream(sourceFile).use { input ->
                        input.copyTo(out)
                    }
                    out.flush()
                } ?: error("MediaStore openOutputStream returned null")
                val doneValues = ContentValues().apply {
                    put(MediaStore.Downloads.IS_PENDING, 0)
                }
                resolver.update(uri, doneValues, null, null)
                var finalName = cleanName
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
            sourceFile: File,
            cleanName: String,
            mimeType: String,
        ): ReceivedFile {
            val (dir, isPublic) = getDirectDeskDownloadDirInfo(context)
            dir.mkdirs()
            var target = File(dir, cleanName)
            if (target.exists()) {
                val dot = cleanName.lastIndexOf('.')
                val stem = if (dot > 0) cleanName.substring(0, dot) else cleanName
                val ext = if (dot > 0) cleanName.substring(dot) else ""
                target = File(dir, "${stem}_${System.currentTimeMillis()}$ext")
            }
            if (!sourceFile.renameTo(target)) {
                sourceFile.copyTo(target, overwrite = true)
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

        private fun getDirectDeskDownloadDirInfo(context: Context): Pair<File, Boolean> {
            @Suppress("DEPRECATION")
            val pub = Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS)
            val candidate = File(pub, "DirectDesk")
            return try {
                candidate.mkdirs()
                if (candidate.exists() && candidate.canWrite()) candidate to true
                else File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "DirectDesk") to false
            } catch (_: Exception) {
                File(context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS), "DirectDesk") to false
            }
        }

        fun getDirectDeskDownloadDir(context: Context): File = getDirectDeskDownloadDirInfo(context).first
    }
}

object FileTransferNotifier {
    const val FILES_CHANNEL_ID = "directdesk_files_channel"

    fun notifyFileReceived(context: Context, lang: String, received: ReceivedFile) {
        try {
            val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                val ch = NotificationChannel(
                    FILES_CHANNEL_ID,
                    "DirectDesk Files",
                    NotificationManager.IMPORTANCE_DEFAULT,
                )
                nm.createNotificationChannel(ch)
            }
            val viewIntent = Intent(Intent.ACTION_VIEW).apply {
                setDataAndType(received.contentUri, received.mimeType)
                addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            val canView = received.mimeType == "application/vnd.android.package-archive" ||
                (received.mimeType != "application/octet-stream" && viewIntent.resolveActivity(context.packageManager) != null)
            val chosenIntent = if (canView) {
                viewIntent
            } else {
                Intent(DownloadManager.ACTION_VIEW_DOWNLOADS).apply {
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
            }
            val notifId = 7100 + (System.currentTimeMillis() % 900).toInt()
            val pendingIntent = PendingIntent.getActivity(
                context,
                notifId,
                chosenIntent,
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val notification = NotificationCompat.Builder(context, FILES_CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_stat_directdesk)
                .setContentTitle(I18n.t(lang, "androidToastFileReceived", "name" to received.displayName))
                .setContentText(received.locationLabel)
                .setAutoCancel(true)
                .setContentIntent(pendingIntent)
                .build()
            nm.notify(notifId, notification)
        } catch (_: SecurityException) {
        } catch (_: Exception) {
        }
    }
}

object FileFrameCodec {
    const val CHUNK_SIZE = 48 * 1024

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
        val sha = if (json.has("sha256") && !json.isNull("sha256")) {
            json.optString("sha256", "").takeIf { it.isNotEmpty() && !it.equals("null", ignoreCase = true) }
        } else {
            null
        }
        return FileFrame(
            transferId = json.getString("transferId"),
            offset = json.getLong("offset"),
            totalSize = json.getLong("totalSize"),
            eof = json.getBoolean("eof"),
            sha256 = sha,
            payload = payload,
        )
    }

    fun chunkBytesForTransfer(
        transferId: String,
        bytes: ByteArray,
        sha256Hex: String,
        chunkSize: Int = CHUNK_SIZE,
    ): List<Triple<ByteArray, Long, Long>> {
        val totalSize = bytes.size.toLong()
        if (bytes.isEmpty()) {
            val frame = encode(
                transferId = transferId,
                offset = 0L,
                totalSize = 0L,
                eof = true,
                sha256 = sha256Hex,
                payload = ByteArray(0),
            )
            return listOf(Triple(frame, 0L, 0L))
        }
        val step = chunkSize.coerceAtLeast(1024)
        val frames = ArrayList<Triple<ByteArray, Long, Long>>((bytes.size + step - 1) / step)
        var offset = 0
        while (offset < bytes.size) {
            val end = (offset + step).coerceAtMost(bytes.size)
            val eof = end >= bytes.size
            val chunk = bytes.copyOfRange(offset, end)
            val frame = encode(
                transferId = transferId,
                offset = offset.toLong(),
                totalSize = totalSize,
                eof = eof,
                sha256 = if (eof) sha256Hex else null,
                payload = chunk,
            )
            frames.add(Triple(frame, end.toLong(), totalSize))
            offset = end
        }
        return frames
    }
}
