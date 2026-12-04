package com.directdesk.p2p.crypto

import java.math.BigInteger
import java.security.MessageDigest
import java.security.SecureRandom

/**
 * Pure-Kotlin secp256k1 + BIP-340 Schnorr implementation for Nostr NIP-01 ephemeral events.
 * Requires zero native .so libraries, ensuring compatibility across armeabi-v7a, arm64-v8a, and x86_64.
 */
object Bip340Schnorr {
    private val P = BigInteger("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEFFFFFC2F", 16)
    private val N = BigInteger("FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFEBAAEDCE6AF48A03BBFD25E8CD0364141", 16)
    private val GX = BigInteger("79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798", 16)
    private val GY = BigInteger("483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8", 16)
    private val SEVEN = BigInteger.valueOf(7)
    private val TWO = BigInteger.valueOf(2)
    private val THREE = BigInteger.valueOf(3)
    private val EXP_SQRT = P.add(BigInteger.ONE).shiftRight(2)
    private val secureRandom = SecureRandom()

    data class Point(val x: BigInteger, val y: BigInteger)

    private val G = Point(GX, GY)

    private fun modP(v: BigInteger): BigInteger {
        val r = v.mod(P)
        return if (r.signum() < 0) r.add(P) else r
    }

    private fun pointAdd(p1: Point?, p2: Point?): Point? {
        if (p1 == null) return p2
        if (p2 == null) return p1
        if (p1.x == p2.x) {
            if (p1.y != p2.y || p1.y.signum() == 0) return null
            val lam = modP(THREE.multiply(p1.x).multiply(p1.x)).multiply(modP(TWO.multiply(p1.y)).modInverse(P))
            val l = modP(lam)
            val rx = modP(l.multiply(l).subtract(TWO.multiply(p1.x)))
            val ry = modP(l.multiply(p1.x.subtract(rx)).subtract(p1.y))
            return Point(rx, ry)
        }
        val lam = modP(p2.y.subtract(p1.y)).multiply(modP(p2.x.subtract(p1.x)).modInverse(P))
        val l = modP(lam)
        val rx = modP(l.multiply(l).subtract(p1.x).subtract(p2.x))
        val ry = modP(l.multiply(p1.x.subtract(rx)).subtract(p1.y))
        return Point(rx, ry)
    }

    private fun pointMul(kInput: BigInteger, p: Point): Point? {
        var k = kInput.mod(N)
        if (k.signum() == 0) return null
        var res: Point? = null
        var cur: Point? = p
        for (i in 0 until k.bitLength()) {
            if (k.testBit(i)) {
                res = pointAdd(res, cur)
            }
            cur = pointAdd(cur, cur)
        }
        return res
    }

    private fun liftX(xBytes: ByteArray): Point? {
        if (xBytes.size != 32) return null
        val x = BigInteger(1, xBytes)
        if (x >= P) return null
        val c = modP(x.modPow(THREE, P).add(SEVEN))
        val y = c.modPow(EXP_SQRT, P)
        if (modP(y.multiply(y)) != c) return null
        val finalY = if (y.testBit(0)) P.subtract(y) else y
        return Point(x, finalY)
    }

    fun bigIntTo32Bytes(v: BigInteger): ByteArray {
        val raw = v.toByteArray()
        val out = ByteArray(32)
        if (raw.size >= 32) {
            System.arraycopy(raw, raw.size - 32, out, 0, 32)
        } else {
            System.arraycopy(raw, 0, out, 32 - raw.size, raw.size)
        }
        return out
    }

    fun sha256(vararg parts: ByteArray): ByteArray {
        val md = MessageDigest.getInstance("SHA-256")
        for (part in parts) md.update(part)
        return md.digest()
    }

    private fun taggedHash(tag: String, vararg parts: ByteArray): ByteArray {
        val tagHash = sha256(tag.toByteArray(Charsets.UTF_8))
        val md = MessageDigest.getInstance("SHA-256")
        md.update(tagHash)
        md.update(tagHash)
        for (part in parts) md.update(part)
        return md.digest()
    }

    fun generatePrivateKey(): ByteArray {
        while (true) {
            val candidate = ByteArray(32)
            secureRandom.nextBytes(candidate)
            val d = BigInteger(1, candidate)
            if (d > BigInteger.ZERO && d < N) return candidate
        }
    }

    fun getPublicKeyXOnly(privKey32: ByteArray): ByteArray {
        val d = BigInteger(1, privKey32)
        require(d > BigInteger.ZERO && d < N) { "Invalid secp256k1 private key" }
        val p = pointMul(d, G) ?: error("Invalid point")
        return bigIntTo32Bytes(p.x)
    }

    fun sign(msg32: ByteArray, privKey32: ByteArray, auxRand32: ByteArray? = null): ByteArray {
        require(msg32.size == 32) { "msg must be 32 bytes" }
        val d0 = BigInteger(1, privKey32)
        require(d0 > BigInteger.ZERO && d0 < N) { "Invalid private key" }

        val p = pointMul(d0, G) ?: error("Point at infinity")
        val d = if (!p.y.testBit(0)) d0 else N.subtract(d0)
        val px = bigIntTo32Bytes(p.x)

        val aux = auxRand32 ?: ByteArray(32).also { secureRandom.nextBytes(it) }
        val tHash = taggedHash("BIP0340/aux", aux)
        val dBytes = bigIntTo32Bytes(d)
        val t = ByteArray(32) { i -> (dBytes[i].toInt() xor tHash[i].toInt()).toByte() }

        val rand = taggedHash("BIP0340/nonce", t, px, msg32)
        val k0 = BigInteger(1, rand).mod(N)
        require(k0.signum() != 0) { "Nonce k0 is zero" }

        val rPoint = pointMul(k0, G) ?: error("R at infinity")
        val k = if (!rPoint.y.testBit(0)) k0 else N.subtract(k0)
        val rx = bigIntTo32Bytes(rPoint.x)

        val e = BigInteger(1, taggedHash("BIP0340/challenge", rx, px, msg32)).mod(N)
        val s = k.add(e.multiply(d)).mod(N)

        return rx + bigIntTo32Bytes(s)
    }

    fun verify(msg32: ByteArray, pubKey32: ByteArray, sig64: ByteArray): Boolean {
        if (msg32.size != 32 || pubKey32.size != 32 || sig64.size != 64) return false
        val p = liftX(pubKey32) ?: return false
        val rx = sig64.copyOfRange(0, 32)
        val r = BigInteger(1, rx)
        val s = BigInteger(1, sig64.copyOfRange(32, 64))
        if (r >= P || s >= N) return false

        val e = BigInteger(1, taggedHash("BIP0340/challenge", rx, pubKey32, msg32)).mod(N)
        val negE = if (e.signum() == 0) BigInteger.ZERO else N.subtract(e)
        val rPoint = pointAdd(pointMul(s, G), pointMul(negE, p)) ?: return false
        if (rPoint.y.testBit(0)) return false
        return rPoint.x == r
    }

    fun toHex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it) }

    fun fromHex(hex: String): ByteArray {
        require(hex.length % 2 == 0)
        return ByteArray(hex.length / 2) { i ->
            hex.substring(i * 2, i * 2 + 2).toInt(16).toByte()
        }
    }
}
