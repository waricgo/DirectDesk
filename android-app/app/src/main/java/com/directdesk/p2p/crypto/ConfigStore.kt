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
