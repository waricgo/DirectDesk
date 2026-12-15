package com.directdesk.p2p

import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.webrtc.FileFrameCodec
import com.directdesk.p2p.webrtc.IncomingFileTransfer
import com.directdesk.p2p.webrtc.WebRtcSessionManager
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer

class ProtocolInteropTest {

    @Test
    fun parseAuthResultScreensPrefersIsPrimaryAndFallsBackToPrimary() {
        val arr = JSONArray(
            """
            [
              {"id": "\\\\.\\DISPLAY1", "name": "Left Monitor", "width": 1920, "height": 1080, "isPrimary": false},
              {"id": "\\\\.\\DISPLAY2", "name": "Main Monitor", "width": 2560, "height": 1440, "isPrimary": true},
              {"id": "legacy", "name": "Legacy", "width": 1280, "height": 720, "primary": true}
            ]
            """.trimIndent(),
        )
        val screens = WebRtcSessionManager.parseAuthResultScreens(arr)
        assertEquals(3, screens.size)

        assertEquals("\\\\.\\DISPLAY1", screens[0].id)
        assertFalse(screens[0].primary)

        assertEquals("\\\\.\\DISPLAY2", screens[1].id)
        assertEquals(2560, screens[1].width)
        assertEquals(1440, screens[1].height)
        assertTrue("Monitor 2 with isPrimary=true must be primary", screens[1].primary)

        assertEquals("legacy", screens[2].id)
        assertTrue("Legacy 'primary' field should still work as fallback", screens[2].primary)
    }

    @Test
    fun optStringOrNullHandlesMissingNullLiteralNullAndEmptyStrings() {
        val json = JSONObject(
            """
            {
              "sdpMid": null,
              "reason": "null",
              "saltB64": null,
              "hmacB64": null,
              "empty": "",
              "valid": "video0",
              "reasonValid": "Сеанс завершён"
            }
            """.trimIndent(),
        )
        assertNull(WebRtcSessionManager.optStringOrNull(json, "missingKey"))
        assertNull(WebRtcSessionManager.optStringOrNull(json, "sdpMid"))
        assertNull(WebRtcSessionManager.optStringOrNull(json, "reason"))
        assertNull(WebRtcSessionManager.optStringOrNull(json, "saltB64"))
        assertNull(WebRtcSessionManager.optStringOrNull(json, "hmacB64"))
        assertNull(WebRtcSessionManager.optStringOrNull(json, "empty"))
        assertEquals("video0", WebRtcSessionManager.optStringOrNull(json, "valid"))
        assertEquals("Сеанс завершён", WebRtcSessionManager.optStringOrNull(json, "reasonValid"))
    }

    @Test
    fun shouldIgnoreSignalingByeIgnoresStaleOrUnboundPeers() {
        assertTrue(
            WebRtcSessionManager.shouldIgnoreSignalingBye(
                isHost = true,
                currentPeerId = "peer2",
                incomingPeerId = "peer1",
            ),
        )
        assertFalse(
            WebRtcSessionManager.shouldIgnoreSignalingBye(
                isHost = true,
                currentPeerId = "peer2",
                incomingPeerId = "peer2",
            ),
        )
        assertTrue(
            WebRtcSessionManager.shouldIgnoreSignalingBye(
                isHost = true,
                currentPeerId = null,
                incomingPeerId = "peer1",
            ),
        )
    }

    @Test
    fun evaluateAuthHelloGuardsDuplicatesAndPromptOrAuthenticatedStates() {
        assertEquals(
            WebRtcSessionManager.AuthHelloAction.IGNORE,
            WebRtcSessionManager.evaluateAuthHello(
                authenticated = true,
                promptOpen = false,
                existingNonceB64 = "abc",
                existingPubKey = "key1",
                incomingPubKey = "key1",
            ),
        )
        assertEquals(
            WebRtcSessionManager.AuthHelloAction.IGNORE,
            WebRtcSessionManager.evaluateAuthHello(
                authenticated = false,
                promptOpen = true,
                existingNonceB64 = "abc",
                existingPubKey = "key1",
                incomingPubKey = "key1",
            ),
        )
        assertEquals(
            WebRtcSessionManager.AuthHelloAction.RESEND_SAME_CHALLENGE,
            WebRtcSessionManager.evaluateAuthHello(
                authenticated = false,
                promptOpen = false,
                existingNonceB64 = "nonce1",
                existingPubKey = "key1",
                incomingPubKey = "key1",
            ),
        )
        assertEquals(
            WebRtcSessionManager.AuthHelloAction.NEW_CHALLENGE,
            WebRtcSessionManager.evaluateAuthHello(
                authenticated = false,
                promptOpen = false,
                existingNonceB64 = null,
                existingPubKey = null,
                incomingPubKey = "key1",
            ),
        )
        assertEquals(
            WebRtcSessionManager.AuthHelloAction.NEW_CHALLENGE,
            WebRtcSessionManager.evaluateAuthHello(
                authenticated = false,
                promptOpen = false,
                existingNonceB64 = "nonce1",
                existingPubKey = "key1",
                incomingPubKey = "key2",
            ),
        )
    }

    @Test
    fun preferH264InSdpPreservesExtmapAndUpdatesAllActiveVideoSections() {
        val rawSdp = listOf(
            "v=0",
            "o=- 1 2 IN IP4 127.0.0.1",
            "s=-",
            "t=0 0",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 98 100",
            "c=IN IP4 0.0.0.0",
            "a=extmap:1 urn:ietf:params:rtp-hdrext:toffset",
            "a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "a=fmtp:98 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "a=rtpmap:100 H264/90000",
            "a=fmtp:100 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42001f",
            "a=sendrecv",
            "m=video 0 UDP/TLS/RTP/SAVPF 96 98",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 98",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "a=inactive",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 102",
            "c=IN IP4 0.0.0.0",
            "b=AS:1500",
            "a=extmap:5 urn:3gpp:video-orientation",
            "a=rtpmap:96 VP9/90000",
            "a=rtpmap:102 H264/90000",
            "a=fmtp:102 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "a=sendonly",
        ).joinToString("\r\n")

        val tuned = WebRtcSessionManager.preferH264InSdp(rawSdp, 10_000)
        val lines = tuned.split("\r\n")

        // All extmap lines preserved
        assertTrue(lines.contains("a=extmap:1 urn:ietf:params:rtp-hdrext:toffset"))
        assertTrue(lines.contains("a=extmap:3 http://www.ietf.org/id/draft-holmer-rmcat-transport-wide-cc-extensions-01"))
        assertTrue(lines.contains("a=extmap:5 urn:3gpp:video-orientation"))

        // First active video m-line prioritizes 98 and 100 before 96
        val mLines = lines.filter { it.startsWith("m=video ") }
        assertEquals(4, mLines.size)
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 98 100 96", mLines[0])
        // Port 0 and a=inactive m-lines left untouched
        assertEquals("m=video 0 UDP/TLS/RTP/SAVPF 96 98", mLines[1])
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 96 98", mLines[2])
        // Second active video m-line prioritizes 102 before 96
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 102 96", mLines[3])

        // Old b=AS:1500 replaced with b=AS:10000 in active sections only (2 total)
        assertFalse(lines.contains("b=AS:1500"))
        assertEquals(2, lines.count { it == "b=AS:10000" })
        assertTrue(lines.any { it.startsWith("a=fmtp:98 ") && it.contains("x-google-max-bitrate=10000") })
        assertTrue(lines.any { it.startsWith("a=fmtp:102 ") && it.contains("x-google-start-bitrate=8000") })
    }

    @Test
    fun fileFrameCodecRoundtripHandlesMultiChunkAndZeroByteEdgeCases() {
        // Multi-chunk transfer (> 48 KiB)
        val payload = ByteArray(150_000) { (it * 31 + 7).toByte() }
        val shaHex = Bip340Schnorr.toHex(E2eeCrypto.sha256(payload))
        val chunks = FileFrameCodec.chunkBytesForTransfer("tx-123", payload, shaHex)
        assertEquals(4, chunks.size)

        val reassembled = ByteArray(payload.size)
        var cursor = 0
        chunks.forEachIndexed { idx, (encoded, sentSoFar, total) ->
            assertTrue("Encoded frame (${encoded.size} bytes) must stay below 64 KiB SCTP limit", encoded.size < 65_536)
            assertEquals(payload.size.toLong(), total)
            val decoded = FileFrameCodec.decode(ByteBuffer.wrap(encoded))
            assertEquals("tx-123", decoded.transferId)
            assertEquals(cursor.toLong(), decoded.offset)
            assertEquals(payload.size.toLong(), decoded.totalSize)
            val isLast = idx == chunks.lastIndex
            assertEquals(isLast, decoded.eof)
            if (isLast) {
                assertEquals(shaHex, decoded.sha256)
            } else {
                assertNull(decoded.sha256)
            }
            System.arraycopy(decoded.payload, 0, reassembled, cursor, decoded.payload.size)
            cursor += decoded.payload.size
            assertEquals(cursor.toLong(), sentSoFar)
        }
        assertArrayEquals(payload, reassembled)

        // 0-byte edge case
        val emptySha = Bip340Schnorr.toHex(E2eeCrypto.sha256(ByteArray(0)))
        val emptyChunks = FileFrameCodec.chunkBytesForTransfer("tx-empty", ByteArray(0), emptySha)
        assertEquals(1, emptyChunks.size)
        val emptyFrame = FileFrameCodec.decode(ByteBuffer.wrap(emptyChunks[0].first))
        assertEquals("tx-empty", emptyFrame.transferId)
        assertEquals(0L, emptyFrame.offset)
        assertEquals(0L, emptyFrame.totalSize)
        assertTrue(emptyFrame.eof)
        assertEquals(emptySha, emptyFrame.sha256)
        assertEquals(0, emptyFrame.payload.size)
    }

    @Test
    fun guessMimeTypeMapsApkExeAndCommonFormats() {
        assertEquals("application/vnd.android.package-archive", IncomingFileTransfer.guessMimeType("DirectDesk-Android.APK"))
        assertEquals("application/octet-stream", IncomingFileTransfer.guessMimeType("DirectDesk-Windows.exe"))
        assertEquals("application/pdf", IncomingFileTransfer.guessMimeType("manual.pdf"))
        assertEquals("image/png", IncomingFileTransfer.guessMimeType("screenshot.png"))
        assertEquals("application/zip", IncomingFileTransfer.guessMimeType("archive.zip"))
        assertEquals("application/octet-stream", IncomingFileTransfer.guessMimeType("no_extension_file"))
        assertEquals("application/octet-stream", IncomingFileTransfer.guessMimeType("mystery.unknownext123"))
    }
}
