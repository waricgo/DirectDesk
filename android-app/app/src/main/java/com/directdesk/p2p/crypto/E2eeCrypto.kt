package com.directdesk.p2p.crypto

import org.json.JSONObject
import java.security.KeyFactory
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.MessageDigest
import java.security.SecureRandom
import java.security.Signature
import java.security.spec.ECGenParameterSpec
import java.security.spec.PKCS8EncodedKeySpec
import java.security.spec.X509EncodedKeySpec
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.PBEKeySpec
import javax.crypto.spec.SecretKeySpec

data class StoredIdentity(
    val pubKeySpkiB64: String,
    val privKeyPkcs8B64: String,
)

data class PasswordRecord(
    val saltB64: String,
    val verifierB64: String,
    val iterations: Int = E2eeCrypto.PBKDF2_ITERATIONS,
)

data class EncryptedEnvelope(
    val senderSessionId: String,
    val targetSessionId: String?,
    val ephPubSpkiB64: String,
    val ivB64: String,
    val dataB64: String,
)

object E2eeCrypto {
    const val PBKDF2_ITERATIONS = 600_000
    private val HKDF_SALT = "directdesk-hkdf-salt-v1".toByteArray(Charsets.UTF_8)
    private val HKDF_INFO = "directdesk-sig-v1".toByteArray(Charsets.UTF_8)
    private val random = SecureRandom()

    fun b64Encode(bytes: ByteArray): String = Base64.getEncoder().encodeToString(bytes)
    fun b64Decode(b64: String): ByteArray = Base64.getDecoder().decode(b64)

    fun normalizeDeviceId(input: String): String = input.replace(Regex("\\D"), "")

    fun formatDeviceId(raw: String): String {
        val d = normalizeDeviceId(raw)
        return if (d.length == 9) "${d.substring(0, 3)} ${d.substring(3, 6)} ${d.substring(6, 9)}" else d
    }

    fun isValidDeviceId(input: String): Boolean {
        val d = normalizeDeviceId(input)
        return d.length == 9 && d.toLongOrNull()?.let { it >= 100_000_000L } == true
    }

    fun generateDeviceId(): String {
        val n = 100_000_000 + random.nextInt(900_000_000)
        return n.toString()
    }

    fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)

    fun computeRoomTag(deviceId: String): String {
        val normalized = normalizeDeviceId(deviceId)
        val digest = sha256("directdesk-v1:room:$normalized".toByteArray(Charsets.UTF_8))
        return Bip340Schnorr.toHex(digest)
    }

    fun computeKeyFingerprint(pubKeySpkiB64: String): String {
        val hash = sha256(b64Decode(pubKeySpkiB64))
        return Bip340Schnorr.toHex(hash).substring(0, 8).uppercase()
    }

    fun computePairingCode(pubKeyA: String, pubKeyB: String): String {
        val sorted = listOf(pubKeyA, pubKeyB).sorted().joinToString("|")
        val hash = sha256(sorted.toByteArray(Charsets.UTF_8))
        val valInt = (((hash[0].toInt() and 0xff) shl 8) or (hash[1].toInt() and 0xff)) % 10000
        return valInt.toString().padStart(4, '0')
    }

    fun generateP256KeyPair(): KeyPair {
        val kpg = KeyPairGenerator.getInstance("EC")
        kpg.initialize(ECGenParameterSpec("secp256r1"), random)
        return kpg.generateKeyPair()
    }

    fun generateIdentity(): StoredIdentity {
        val kp = generateP256KeyPair()
        return StoredIdentity(
            pubKeySpkiB64 = b64Encode(kp.public.encoded),
            privKeyPkcs8B64 = b64Encode(kp.private.encoded),
        )
    }

    fun signWithIdentity(privKeyPkcs8B64: String, data: ByteArray): String {
        val kf = KeyFactory.getInstance("EC")
        val priv = kf.generatePrivate(PKCS8EncodedKeySpec(b64Decode(privKeyPkcs8B64)))
        val sig = Signature.getInstance("SHA256withECDSA")
        sig.initSign(priv, random)
        sig.update(data)
        val der = sig.sign()
        // Convert ASN.1 DER signature to 64-byte IEEE P1363 (r || s) for WebCrypto interop
        return b64Encode(derToP1363(der))
    }

    fun verifyIdentitySignature(pubKeySpkiB64: String, data: ByteArray, signatureB64: String): Boolean {
        return try {
            val kf = KeyFactory.getInstance("EC")
            val pub = kf.generatePublic(X509EncodedKeySpec(b64Decode(pubKeySpkiB64)))
            val rawSig = b64Decode(signatureB64)
            val derSig = if (rawSig.size == 64) p1363ToDer(rawSig) else rawSig
            val sig = Signature.getInstance("SHA256withECDSA")
            sig.initVerify(pub)
            sig.update(data)
            sig.verify(derSig)
        } catch (_: Exception) {
            false
        }
    }

    /**
     * Converts ASN.1 DER ECDSA signature to fixed 64-byte IEEE P1363 (r || s) for P-256.
     */
    fun derToP1363(der: ByteArray): ByteArray {
        require(der.size >= 8 && der[0] == 0x30.toByte()) { "Invalid DER sequence" }
        var offset = 2
        if ((der[1].toInt() and 0x80) != 0) {
            offset += (der[1].toInt() and 0x7f)
        }
        require(der[offset] == 0x02.toByte()) { "Expected INTEGER for r" }
        val rLen = der[offset + 1].toInt() and 0xff
        val rStart = offset + 2
        offset = rStart + rLen
        require(der[offset] == 0x02.toByte()) { "Expected INTEGER for s" }
        val sLen = der[offset + 1].toInt() and 0xff
        val sStart = offset + 2

        val out = ByteArray(64)
        copyUnsignedIntTo32(der, rStart, rLen, out, 0)
        copyUnsignedIntTo32(der, sStart, sLen, out, 32)
        return out
    }

    private fun copyUnsignedIntTo32(src: ByteArray, srcPos: Int, len: Int, dst: ByteArray, dstPos: Int) {
        var sPos = srcPos
        var sLen = len
        while (sLen > 32 && src[sPos] == 0.toByte()) {
            sPos++
            sLen--
        }
        val copyLen = minOf(sLen, 32)
        System.arraycopy(src, sPos + (sLen - copyLen), dst, dstPos + (32 - copyLen), copyLen)
    }

    /**
     * Converts 64-byte IEEE P1363 (r || s) to ASN.1 DER sequence for JCA SHA256withECDSA.
     */
    fun p1363ToDer(p1363: ByteArray): ByteArray {
        require(p1363.size == 64) { "Expected 64-byte P1363 signature" }
        val r = toDerPositiveInt(p1363.copyOfRange(0, 32))
        val s = toDerPositiveInt(p1363.copyOfRange(32, 64))
        val totalLen = 2 + r.size + 2 + s.size
        val out = ByteArray(2 + totalLen)
        out[0] = 0x30
        out[1] = totalLen.toByte()
        var idx = 2
        out[idx++] = 0x02
        out[idx++] = r.size.toByte()
        System.arraycopy(r, 0, out, idx, r.size)
        idx += r.size
        out[idx++] = 0x02
        out[idx++] = s.size.toByte()
        System.arraycopy(s, 0, out, idx, s.size)
        return out
    }

    private fun toDerPositiveInt(raw32: ByteArray): ByteArray {
        var start = 0
        while (start < raw32.size - 1 && raw32[start] == 0.toByte()) start++
        val trimmed = raw32.copyOfRange(start, raw32.size)
        return if ((trimmed[0].toInt() and 0x80) != 0) byteArrayOf(0) + trimmed else trimmed
    }

    // HKDF-SHA256 (RFC 5869)
    private fun hmacSha256(key: ByteArray, data: ByteArray): ByteArray {
        val mac = Mac.getInstance("HmacSHA256")
        mac.init(SecretKeySpec(key, "HmacSHA256"))
        return mac.doFinal(data)
    }

    private fun hkdfSha256(ikm: ByteArray, salt: ByteArray, info: ByteArray, len: Int = 32): ByteArray {
        val prk = hmacSha256(salt, ikm)
        val okm = ByteArray(len)
        var t = ByteArray(0)
        var pos = 0
        var counter = 1
        while (pos < len) {
            t = hmacSha256(prk, t + info + byteArrayOf(counter.toByte()))
            val copy = minOf(t.size, len - pos)
            System.arraycopy(t, 0, okm, pos, copy)
            pos += copy
            counter++
        }
        return okm
    }

    fun deriveAesKeyFromEcdh(myEcdhKeyPair: KeyPair, peerPubSpkiB64: String): SecretKeySpec {
        val kf = KeyFactory.getInstance("EC")
        val peerPub = kf.generatePublic(X509EncodedKeySpec(b64Decode(peerPubSpkiB64)))
        val ka = KeyAgreement.getInstance("ECDH")
        ka.init(myEcdhKeyPair.private)
        ka.doPhase(peerPub, true)
        val shared = ka.generateSecret()
        val aesBytes = hkdfSha256(shared, HKDF_SALT, HKDF_INFO, 32)
        return SecretKeySpec(aesBytes, "AES")
    }

    fun encryptSignalingPayload(
        myEcdhKeyPair: KeyPair,
        peerPubSpkiB64: String,
        senderSessionId: String,
        payloadJson: JSONObject,
        targetSessionId: String? = null,
    ): JSONObject {
        val aesKey = deriveAesKeyFromEcdh(myEcdhKeyPair, peerPubSpkiB64)
        val iv = ByteArray(12).also { random.nextBytes(it) }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, aesKey, GCMParameterSpec(128, iv))
        val cipherBytes = cipher.doFinal(payloadJson.toString().toByteArray(Charsets.UTF_8))
        return JSONObject().apply {
            put("v", 1)
            put("senderSessionId", senderSessionId)
            if (targetSessionId != null) put("targetSessionId", targetSessionId)
            put("ephPubSpkiB64", b64Encode(myEcdhKeyPair.public.encoded))
            put("ivB64", b64Encode(iv))
            put("dataB64", b64Encode(cipherBytes))
        }
    }

    fun decryptSignalingPayload(myEcdhKeyPair: KeyPair, envJson: JSONObject): JSONObject {
        val peerPub = envJson.getString("ephPubSpkiB64")
        val iv = b64Decode(envJson.getString("ivB64"))
        val data = b64Decode(envJson.getString("dataB64"))
        val aesKey = deriveAesKeyFromEcdh(myEcdhKeyPair, peerPub)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, aesKey, GCMParameterSpec(128, iv))
        val plain = cipher.doFinal(data)
        return JSONObject(String(plain, Charsets.UTF_8))
    }

    fun derivePasswordVerifier(password: String, salt: ByteArray, iterations: Int = PBKDF2_ITERATIONS): ByteArray {
        val spec = PBEKeySpec(password.toCharArray(), salt, iterations, 256)
        val skf = SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256")
        return skf.generateSecret(spec).encoded
    }

    fun createPasswordRecord(password: String): PasswordRecord {
        val salt = ByteArray(16).also { random.nextBytes(it) }
        val verifier = derivePasswordVerifier(password, salt, PBKDF2_ITERATIONS)
        return PasswordRecord(
            saltB64 = b64Encode(salt),
            verifierB64 = b64Encode(verifier),
            iterations = PBKDF2_ITERATIONS,
        )
    }

    fun computeChallengeHmac(verifierBytes: ByteArray, nonceBytes: ByteArray): String {
        return b64Encode(hmacSha256(verifierBytes, nonceBytes))
    }

    fun constantTimeEquals(a: ByteArray, b: ByteArray): Boolean {
        if (a.size != b.size) return false
        var diff = 0
        for (i in a.indices) diff = diff or (a[i].toInt() xor b[i].toInt())
        return diff == 0
    }

    fun verifyChallengeResponse(record: PasswordRecord, nonceB64: String, clientHmacB64: String): Boolean {
        val expected = hmacSha256(b64Decode(record.verifierB64), b64Decode(nonceB64))
        return constantTimeEquals(expected, b64Decode(clientHmacB64))
    }
}

class AuthRateLimiter(
    private val maxAttempts: Int = 5,
    private val cooldownMs: Long = 5 * 60 * 1000L,
) {
    private data class Entry(val count: Int, val blockedUntil: Long)
    private val failures = mutableMapOf<String, Entry>()

    @Synchronized
    fun isBlocked(peerKey: String, now: Long = System.currentTimeMillis()): Pair<Boolean, Long> {
        val entry = failures[peerKey] ?: return false to 0L
        if (entry.blockedUntil > now) {
            return true to ((entry.blockedUntil - now + 999) / 1000)
        }
        if (entry.blockedUntil in 1..now) {
            failures.remove(peerKey)
        }
        return false to 0L
    }

    @Synchronized
    fun recordFailure(peerKey: String, now: Long = System.currentTimeMillis()): Pair<Boolean, Int> {
        val prev = failures[peerKey] ?: Entry(0, 0L)
        val count = prev.count + 1
        return if (count >= maxAttempts) {
            failures[peerKey] = Entry(count, now + cooldownMs)
            true to 0
        } else {
            failures[peerKey] = Entry(count, 0L)
            false to (maxAttempts - count)
        }
    }

    @Synchronized
    fun recordSuccess(peerKey: String) {
        failures.remove(peerKey)
    }
}
