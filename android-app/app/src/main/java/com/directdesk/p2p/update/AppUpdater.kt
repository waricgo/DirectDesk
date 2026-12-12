package com.directdesk.p2p.update

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.core.content.FileProvider
import com.directdesk.p2p.crypto.Bip340Schnorr
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.concurrent.TimeUnit

data class UpdateInfo(
    val available: Boolean,
    val currentVersion: String,
    val latestVersion: String,
    val notes: String,
    val downloadUrl: String,
    val sha256: String? = null,
    val sizeBytes: Long = 0L,
    val silentError: Boolean = false,
)

object AppUpdater {
    const val DEFAULT_UPDATE_URL = "https://api.github.com/repos/waricgo/DirectDesk/releases"

    private val http = OkHttpClient.Builder()
        .connectTimeout(12, TimeUnit.SECONDS)
        .readTimeout(60, TimeUnit.SECONDS)
        .followRedirects(true)
        .build()

    private data class ParsedSemver(
        val major: Int,
        val minor: Int,
        val patch: Int,
        val pre: List<String>,
    )

    private fun parseSemver(raw: String): ParsedSemver? {
        val cleaned = raw.trim().removePrefix("v").removePrefix("V")
        val parts = cleaned.split("-", limit = 2)
        val nums = parts[0].split(".").map { it.toIntOrNull() }
        if (nums.size < 2 || nums.any { it == null || it < 0 }) return null
        return ParsedSemver(
            major = nums[0] ?: 0,
            minor = nums[1] ?: 0,
            patch = nums.getOrNull(2) ?: 0,
            pre = if (parts.size > 1 && parts[1].isNotEmpty()) parts[1].split(".") else emptyList(),
        )
    }

    /**
     * SemVer 2.0.0 comparator: >0 if a > b, <0 if a < b, 0 if equal.
     */
    fun compareSemver(a: String, b: String): Int {
        val pa = parseSemver(a)
        val pb = parseSemver(b)
        if (pa == null || pb == null) return a.compareTo(b)

        if (pa.major != pb.major) return pa.major - pb.major
        if (pa.minor != pb.minor) return pa.minor - pb.minor
        if (pa.patch != pb.patch) return pa.patch - pb.patch

        if (pa.pre.isEmpty() && pb.pre.isEmpty()) return 0
        if (pa.pre.isEmpty()) return 1
        if (pb.pre.isEmpty()) return -1

        val len = maxOf(pa.pre.size, pb.pre.size)
        for (i in 0 until len) {
            val ia = pa.pre.getOrNull(i) ?: return -1
            val ib = pb.pre.getOrNull(i) ?: return 1
            val na = ia.toIntOrNull()
            val nb = ib.toIntOrNull()
            when {
                na != null && nb != null -> if (na != nb) return na - nb
                na != null -> return -1
                nb != null -> return 1
                else -> {
                    val c = ia.compareTo(ib)
                    if (c != 0) return c
                }
            }
        }
        return 0
    }

    private fun extractSha256(raw: String?): String? {
        val s = raw?.trim() ?: return null
        if (s.startsWith("sha256:", ignoreCase = true)) return s.substring(7).lowercase()
        if (Regex("^[a-fA-F0-9]{64}$").matches(s)) return s.lowercase()
        return null
    }

    fun parseUpdateInfo(rawJson: String, currentVersion: String): UpdateInfo {
        val noUpdate = UpdateInfo(false, currentVersion, currentVersion, "", "")
        val trimmed = rawJson.trim()
        if (trimmed.startsWith("[")) {
            val arr = JSONArray(trimmed)
            var best: UpdateInfo? = null
            for (i in 0 until arr.length()) {
                val rel = arr.optJSONObject(i) ?: continue
                if (rel.optBoolean("draft", false)) continue
                val tag = rel.optString("tag_name", "").trim()
                if (tag.isEmpty()) continue
                val assets = rel.optJSONArray("assets") ?: continue
                var apkAsset: JSONObject? = null
                for (j in 0 until assets.length()) {
                    val a = assets.optJSONObject(j) ?: continue
                    if (a.optString("name", "").lowercase().endsWith(".apk")) {
                        apkAsset = a
                        break
                    }
                }
                if (apkAsset == null) continue
                val url = apkAsset.optString("browser_download_url", "")
                if (url.isEmpty()) continue
                val cleanTag = tag.removePrefix("v").removePrefix("V")
                if (best == null || compareSemver(cleanTag, best.latestVersion) > 0) {
                    best = UpdateInfo(
                        available = compareSemver(cleanTag, currentVersion) > 0,
                        currentVersion = currentVersion,
                        latestVersion = cleanTag,
                        notes = rel.optString("body", "").trim(),
                        downloadUrl = url,
                        sha256 = extractSha256(apkAsset.optString("digest", "")),
                        sizeBytes = apkAsset.optLong("size", 0L),
                    )
                }
            }
            return best ?: noUpdate
        }

        if (trimmed.startsWith("{")) {
            val obj = JSONObject(trimmed)
            val ver = obj.optString("version", obj.optString("tag_name", "")).trim()
                .removePrefix("v").removePrefix("V")
            val url = obj.optString("androidUrl", "").trim()
            if (ver.isEmpty() || url.isEmpty()) return noUpdate
            return UpdateInfo(
                available = compareSemver(ver, currentVersion) > 0,
                currentVersion = currentVersion,
                latestVersion = ver,
                notes = obj.optString("notes", "").trim(),
                downloadUrl = url,
                sha256 = extractSha256(obj.optString("androidSha256", "")),
            )
        }
        return noUpdate
    }

    fun checkForUpdate(currentVersion: String, customUrl: String? = null, manual: Boolean = false): UpdateInfo {
        val url = customUrl?.trim()?.takeIf { it.isNotEmpty() } ?: DEFAULT_UPDATE_URL
        val req = Request.Builder()
            .url(url)
            .header("User-Agent", "DirectDesk/$currentVersion")
            .header("Accept", "application/vnd.github+json")
            .build()
        return try {
            http.newCall(req).execute().use { resp ->
                if (resp.code == 404 && customUrl.isNullOrBlank() && !manual) {
                    return UpdateInfo(false, currentVersion, currentVersion, "", "", silentError = true)
                }
                if (!resp.isSuccessful) {
                    throw IllegalStateException("HTTP ${resp.code}")
                }
                val body = resp.body?.string() ?: return UpdateInfo(false, currentVersion, currentVersion, "", "")
                parseUpdateInfo(body, currentVersion)
            }
        } catch (e: Exception) {
            if (customUrl.isNullOrBlank() && !manual) {
                UpdateInfo(false, currentVersion, currentVersion, "", "", silentError = true)
            } else {
                throw e
            }
        }
    }

    fun downloadApk(context: Context, info: UpdateInfo, onProgress: (Int) -> Unit): File {
        val updatesDir = File(context.cacheDir, "updates").apply { mkdirs() }
        val safeVer = info.latestVersion.replace(Regex("[^a-zA-Z0-9._-]"), "_")
        val destFile = File(updatesDir, "DirectDesk-$safeVer.apk")
        val tmpFile = File(updatesDir, "DirectDesk-$safeVer.apk.part")

        val req = Request.Builder()
            .url(info.downloadUrl)
            .header("User-Agent", "DirectDesk/${info.currentVersion}")
            .build()

        val digest = MessageDigest.getInstance("SHA-256")
        http.newCall(req).execute().use { resp ->
            if (!resp.isSuccessful) throw IllegalStateException("HTTP ${resp.code}")
            val body = resp.body ?: throw IllegalStateException("Empty body")
            val total = body.contentLength().takeIf { it > 0 } ?: info.sizeBytes
            var received = 0L
            val buf = ByteArray(16 * 1024)
            body.byteStream().use { input ->
                FileOutputStream(tmpFile).use { output ->
                    while (true) {
                        val read = input.read(buf)
                        if (read <= 0) break
                        output.write(buf, 0, read)
                        digest.update(buf, 0, read)
                        received += read
                        if (total > 0) {
                            onProgress(((received * 100L) / total).toInt().coerceIn(0, 99))
                        }
                    }
                    output.flush()
                }
            }
        }

        if (!info.sha256.isNullOrBlank()) {
            val actual = Bip340Schnorr.toHex(digest.digest())
            if (!actual.equals(info.sha256, ignoreCase = true)) {
                tmpFile.delete()
                throw IllegalStateException("SHA-256 verification failed")
            }
        }

        if (destFile.exists()) destFile.delete()
        if (!tmpFile.renameTo(destFile)) {
            tmpFile.copyTo(destFile, overwrite = true)
            tmpFile.delete()
        }
        onProgress(100)
        return destFile
    }

    /**
     * Launches Android's native APK installer via FileProvider.
     * Returns false if REQUEST_INSTALL_PACKAGES permission must first be granted in Settings.
     */
    fun launchApkInstaller(activity: Activity, apkFile: File): Boolean {
        if (!activity.packageManager.canRequestPackageInstalls()) {
            val permIntent = Intent(
                Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                Uri.parse("package:${activity.packageName}"),
            )
            activity.startActivity(permIntent)
            return false
        }

        val uri = FileProvider.getUriForFile(
            activity,
            "${activity.packageName}.fileprovider",
            apkFile,
        )
        val installIntent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, "application/vnd.android.package-archive")
            addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        activity.startActivity(installIntent)
        return true
    }
}
