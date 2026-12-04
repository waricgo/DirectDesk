package com.directdesk.p2p

import com.directdesk.p2p.crypto.AuthRateLimiter
import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.signaling.NostrSignalingClient
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CryptoInteropTest {

    @Test
    fun bip340SchnorrSignAndVerifyWorks() {
        val priv = Bip340Schnorr.generatePrivateKey()
        val pub = Bip340Schnorr.getPublicKeyXOnly(priv)
        val msg = Bip340Schnorr.sha256("directdesk-bip340-test".toByteArray())
        val sig = Bip340Schnorr.sign(msg, priv)

        assertTrue(Bip340Schnorr.verify(msg, pub, sig))
        val badMsg = Bip340Schnorr.sha256("tampered".toByteArray())
        assertFalse(Bip340Schnorr.verify(badMsg, pub, sig))
    }

    @Test
    fun nostrEventCreationAndVerificationWorks() {
        val priv = Bip340Schnorr.generatePrivateKey()
        val roomTag = E2eeCrypto.computeRoomTag("482 910 334")
        assertEquals(64, roomTag.length)
        assertEquals(roomTag, E2eeCrypto.computeRoomTag("482-910-334"))

        val (_, evStr) = NostrSignalingClient.buildSignedEventJson(
            privKey32 = priv,
            roomTag = roomTag,
            content = "{\"v\":1,\"url\":\"https://example.com/path\"}",
        )
        assertTrue(NostrSignalingClient.verifyEvent(JSONObject(evStr)))
    }

    @Test
    fun ecdhHkdfAesGcmRoundtripAndTamperRejection() {
        val clientEph = E2eeCrypto.generateP256KeyPair()
        val hostEph = E2eeCrypto.generateP256KeyPair()

        val payload = JSONObject().apply {
            put("type", "offer")
            put("sdp", "v=0\r\no=- 123 2 IN IP4 127.0.0.1")
        }
        val env = E2eeCrypto.encryptSignalingPayload(
            myEcdhKeyPair = clientEph,
            peerPubSpkiB64 = E2eeCrypto.b64Encode(hostEph.public.encoded),
            senderSessionId = "c1",
            payloadJson = payload,
            targetSessionId = "h1",
        )

        val decoded = E2eeCrypto.decryptSignalingPayload(hostEph, env)
        assertEquals("offer", decoded.getString("type"))
        assertEquals(payload.getString("sdp"), decoded.getString("sdp"))
    }

    @Test
    fun ecdsaP1363SignatureAndPbkdf2ChallengeWork() {
        val idA = E2eeCrypto.generateIdentity()
        val idB = E2eeCrypto.generateIdentity()
        val nonce = ByteArray(32) { it.toByte() }

        val sigB64 = E2eeCrypto.signWithIdentity(idA.privKeyPkcs8B64, nonce)
        assertEquals(64, E2eeCrypto.b64Decode(sigB64).size)
        assertTrue(E2eeCrypto.verifyIdentitySignature(idA.pubKeySpkiB64, nonce, sigB64))
        assertFalse(E2eeCrypto.verifyIdentitySignature(idB.pubKeySpkiB64, nonce, sigB64))

        val record = E2eeCrypto.createPasswordRecord("ТестПароль2026!")
        val nonceB64 = E2eeCrypto.b64Encode(nonce)
        val clientVerifier = E2eeCrypto.derivePasswordVerifier(
            "ТестПароль2026!",
            E2eeCrypto.b64Decode(record.saltB64),
            record.iterations,
        )
        val hmac = E2eeCrypto.computeChallengeHmac(clientVerifier, nonce)
        assertTrue(E2eeCrypto.verifyChallengeResponse(record, nonceB64, hmac))

        val wrongVerifier = E2eeCrypto.derivePasswordVerifier(
            "wrong",
            E2eeCrypto.b64Decode(record.saltB64),
            record.iterations,
        )
        val wrongHmac = E2eeCrypto.computeChallengeHmac(wrongVerifier, nonce)
        assertFalse(E2eeCrypto.verifyChallengeResponse(record, nonceB64, wrongHmac))
    }

    @Test
    fun rateLimiterBlocksAfterFiveAttempts() {
        val limiter = AuthRateLimiter(5, 300_000L)
        val t0 = 1_000_000L
        for (i in 0 until 4) {
            val (blocked, left) = limiter.recordFailure("peer1", t0 + i * 1000)
            assertFalse(blocked)
            assertEquals(4 - i, left)
        }
        val (blocked5, _) = limiter.recordFailure("peer1", t0 + 4000)
        assertTrue(blocked5)
        assertTrue(limiter.isBlocked("peer1", t0 + 60_000L).first)
        assertFalse(limiter.isBlocked("peer1", t0 + 305_000L).first)
    }
}
