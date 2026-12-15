package com.directdesk.p2p.crypto

import android.content.Context
import android.os.Build
import org.json.JSONArray
import org.json.JSONObject

data class TrustedPeer(
    val pubKeySpkiB64: String,
    val fingerprint: String,
    val deviceName: String,
    val deviceId: String,
    val addedAt: Long,
)

data class RecentDevice(
    val id: String,
    val label: String,
    val platform: String,
    val lastConnectedAt: Long,
)

class ConfigStore(context: Context) {
    private val prefs = context.getSharedPreferences("directdesk_prefs", Context.MODE_PRIVATE)

    val deviceId: String
        get() {
            var id = prefs.getString("device_id", null)
            if (id == null || !E2eeCrypto.isValidDeviceId(id)) {
                id = E2eeCrypto.generateDeviceId()
                prefs.edit().putString("device_id", id).apply()
            }
            return id
        }

    var deviceName: String
        get() = prefs.getString("device_name", null) ?: "${Build.MANUFACTURER} ${Build.MODEL}"
        set(value) = prefs.edit().putString("device_name", value).apply()

    var language: String?
        get() = prefs.getString("app_language", null)
        set(value) = prefs.edit().putString("app_language", value).apply()

    var updateUrl: String?
        get() = prefs.getString("update_url", null)
        set(value) = prefs.edit().putString("update_url", value?.trim()).apply()

    fun getOrCreateIdentity(): StoredIdentity {
        val pub = prefs.getString("id_pub", null)
        val priv = prefs.getString("id_priv", null)
        if (!pub.isNullOrBlank() && !priv.isNullOrBlank()) {
            return StoredIdentity(pub, priv)
        }
        val created = E2eeCrypto.generateIdentity()
        prefs.edit()
            .putString("id_pub", created.pubKeySpkiB64)
            .putString("id_priv", created.privKeyPkcs8B64)
            .apply()
        return created
    }

    fun getPasswordRecord(): PasswordRecord? {
        val salt = prefs.getString("pw_salt", null) ?: return null
        val verifier = prefs.getString("pw_verifier", null) ?: return null
        val iters = prefs.getInt("pw_iters", E2eeCrypto.PBKDF2_ITERATIONS)
        return PasswordRecord(salt, verifier, iters)
    }

    fun setPassword(password: String?) {
        if (password.isNullOrBlank()) {
            prefs.edit().remove("pw_salt").remove("pw_verifier").remove("pw_iters").apply()
            return
        }
        val rec = E2eeCrypto.createPasswordRecord(password.trim())
        prefs.edit()
            .putString("pw_salt", rec.saltB64)
            .putString("pw_verifier", rec.verifierB64)
            .putInt("pw_iters", rec.iterations)
            .apply()
    }

    fun getTrustedPeers(): List<TrustedPeer> {
        val raw = prefs.getString("trusted_peers", "[]") ?: "[]"
        val arr = JSONArray(raw)
        val list = mutableListOf<TrustedPeer>()
        for (i in 0 until arr.length()) {
            val o = arr.getJSONObject(i)
            list.add(
                TrustedPeer(
                    pubKeySpkiB64 = o.getString("pubKeySpkiB64"),
                    fingerprint = o.getString("fingerprint"),
                    deviceName = o.getString("deviceName"),
                    deviceId = o.getString("deviceId"),
                    addedAt = o.optLong("addedAt", 0L),
                ),
            )
        }
        return list
    }

    fun addTrustedPeer(peer: TrustedPeer) {
        val existing = getTrustedPeers().filterNot { it.pubKeySpkiB64 == peer.pubKeySpkiB64 } + peer
        saveTrustedPeers(existing)
    }

    fun removeTrustedPeer(pubKeySpkiB64: String) {
        saveTrustedPeers(getTrustedPeers().filterNot { it.pubKeySpkiB64 == pubKeySpkiB64 })
    }

    fun deleteTrustedKey(pubKeyB64: String) {
        removeTrustedPeer(pubKeyB64)
    }

    fun loadRecentDevices(): List<RecentDevice> {
        val raw = prefs.getString("recent_devices", "[]") ?: "[]"
        return try {
            val arr = JSONArray(raw)
            val list = mutableListOf<RecentDevice>()
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val id = E2eeCrypto.normalizeDeviceId(o.optString("id", ""))
                if (!E2eeCrypto.isValidDeviceId(id)) continue
                list.add(
                    RecentDevice(
                        id = id,
                        label = o.optString("label", "").trim(),
                        platform = o.optString("platform", ""),
                        lastConnectedAt = o.optLong("lastConnectedAt", 0L),
                    ),
                )
            }
            list.sortedByDescending { it.lastConnectedAt }
        } catch (_: Exception) {
            emptyList()
        }
    }

    fun upsertRecentDevice(id: String, label: String, platform: String = "") {
        val cleanId = E2eeCrypto.normalizeDeviceId(id)
        if (!E2eeCrypto.isValidDeviceId(cleanId)) return
        val existing = loadRecentDevices()
        val prev = existing.firstOrNull { it.id == cleanId }
        val resolvedLabel = label.trim().ifEmpty { prev?.label ?: "" }
        val resolvedPlatform = platform.trim().ifEmpty { prev?.platform ?: "" }
        val updated = listOf(
            RecentDevice(
                id = cleanId,
                label = resolvedLabel,
                platform = resolvedPlatform,
                lastConnectedAt = System.currentTimeMillis(),
            ),
        ) + existing.filterNot { it.id == cleanId }
        saveRecentDevices(updated.take(20))
    }

    fun removeRecentDevice(id: String) {
        val cleanId = E2eeCrypto.normalizeDeviceId(id)
        saveRecentDevices(loadRecentDevices().filterNot { it.id == cleanId })
    }

    private fun saveRecentDevices(list: List<RecentDevice>) {
        val arr = JSONArray()
        for (d in list) {
            arr.put(
                JSONObject().apply {
                    put("id", d.id)
                    put("label", d.label)
                    put("platform", d.platform)
                    put("lastConnectedAt", d.lastConnectedAt)
                },
            )
        }
        prefs.edit().putString("recent_devices", arr.toString()).apply()
    }

    fun loadDefaultQuality(): String {
        val v = prefs.getString("default_quality", "auto") ?: "auto"
        return if (v in setOf("auto", "720p", "1080p", "1440p", "original")) v else "auto"
    }

    fun saveDefaultQuality(preset: String) {
        val clean = if (preset in setOf("auto", "720p", "1080p", "1440p", "original")) preset else "auto"
        prefs.edit().putString("default_quality", clean).apply()
    }

    fun loadCursorFollow(): Boolean = prefs.getBoolean("cursor_follow", true)

    fun saveCursorFollow(enabled: Boolean) {
        prefs.edit().putBoolean("cursor_follow", enabled).apply()
    }

    private fun saveTrustedPeers(list: List<TrustedPeer>) {
        val arr = JSONArray()
        for (p in list) {
            arr.put(
                JSONObject().apply {
                    put("pubKeySpkiB64", p.pubKeySpkiB64)
                    put("fingerprint", p.fingerprint)
                    put("deviceName", p.deviceName)
                    put("deviceId", p.deviceId)
                    put("addedAt", p.addedAt)
                },
            )
        }
        prefs.edit().putString("trusted_peers", arr.toString()).apply()
    }

    fun getRelays(): List<String> {
        val raw = prefs.getString("relays", null) ?: return DEFAULT_RELAYS
        val list = raw.split("\n").map { it.trim() }.filter { it.startsWith("wss://") }.toMutableList()
        if (list.any { it.contains("nostr.oxtr.dev") }) {
            list.removeAll { it.contains("nostr.oxtr.dev") }
            for (r in listOf("wss://relay.damus.io", "wss://relay.snort.social")) {
                if (!list.contains(r)) list.add(r)
            }
            prefs.edit().putString("relays", list.joinToString("\n")).apply()
        }
        return list.ifEmpty { DEFAULT_RELAYS }
    }

    fun getTurnConfig(): Triple<String, String, String>? {
        val url = prefs.getString("turn_url", null)?.trim() ?: return null
        if (url.isEmpty()) return null
        val user = prefs.getString("turn_user", "") ?: ""
        val pass = prefs.getString("turn_pass", "") ?: ""
        return Triple(url, user, pass)
    }

    fun saveNetworkConfig(relays: List<String>, turnUrl: String?, turnUser: String?, turnPass: String?) {
        prefs.edit()
            .putString("relays", relays.joinToString("\n"))
            .putString("turn_url", turnUrl?.trim() ?: "")
            .putString("turn_user", turnUser?.trim() ?: "")
            .putString("turn_pass", turnPass?.trim() ?: "")
            .apply()
    }

    companion object {
        val DEFAULT_RELAYS = listOf(
            "wss://relay.damus.io",
            "wss://nos.lol",
            "wss://relay.primal.net",
            "wss://relay.snort.social",
            "wss://offchain.pub",
            "wss://nostr.mom",
        )
    }
}
