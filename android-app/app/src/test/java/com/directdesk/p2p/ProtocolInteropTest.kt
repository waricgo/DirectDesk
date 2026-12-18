package com.directdesk.p2p

import com.directdesk.p2p.crypto.Bip340Schnorr
import com.directdesk.p2p.crypto.E2eeCrypto
import com.directdesk.p2p.diag.DiagLog
import com.directdesk.p2p.service.AccessibilityTextEditor
import com.directdesk.p2p.webrtc.FileFrameCodec
import com.directdesk.p2p.webrtc.IncomingFileTransfer
import com.directdesk.p2p.webrtc.TurnCredentialsFetcher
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
    fun preferH264InSdpForceVideoDirectionRewritesActiveVideoAndPreservesPortZeroAndAudio() {
        val rawSdp = listOf(
            "v=0",
            "o=- 1 2 IN IP4 127.0.0.1",
            "s=-",
            "t=0 0",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 98",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "a=fmtp:98 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "a=sendrecv",
            "m=video 0 UDP/TLS/RTP/SAVPF 96 98",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:98 H264/90000",
            "a=sendrecv",
            "m=video 9 UDP/TLS/RTP/SAVPF 96 100",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:96 VP8/90000",
            "a=rtpmap:100 H264/90000",
            "a=fmtp:100 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "a=inactive",
            "m=audio 9 UDP/TLS/RTP/SAVPF 111",
            "c=IN IP4 0.0.0.0",
            "a=rtpmap:111 opus/48000/2",
            "a=inactive",
        ).joinToString("\r\n")

        val tuned = WebRtcSessionManager.preferH264InSdp(rawSdp, 5_000, forceVideoDirection = "sendonly")
        val sections = tuned.split("\r\nm=").mapIndexed { idx, s -> if (idx == 0) s else "m=$s" }
        val video0 = sections[1].split("\r\n")
        val videoPort0 = sections[2].split("\r\n")
        val video2 = sections[3].split("\r\n")
        val audio0 = sections[4].split("\r\n")

        // First active video section: H264 prioritized, a=sendrecv -> a=sendonly, bitrate set
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 98 96", video0[0])
        assertTrue(video0.contains("a=sendonly"))
        assertFalse(video0.contains("a=sendrecv"))
        assertTrue(video0.contains("b=AS:5000"))
        assertTrue(video0.any { it.startsWith("a=fmtp:98 ") && it.contains("x-google-max-bitrate=5000") })

        // Port-0 rejected video section left completely untouched
        assertEquals("m=video 0 UDP/TLS/RTP/SAVPF 96 98", videoPort0[0])
        assertTrue(videoPort0.contains("a=sendrecv"))
        assertFalse(videoPort0.contains("a=sendonly"))
        assertFalse(videoPort0.any { it.startsWith("b=AS:") })

        // Non-port-0 inactive video section activated to a=sendonly + H264 prioritized
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 100 96", video2[0])
        assertTrue(video2.contains("a=sendonly"))
        assertFalse(video2.contains("a=inactive"))
        assertTrue(video2.contains("b=AS:5000"))

        // Audio section untouched
        assertTrue(audio0.contains("a=inactive"))
        assertFalse(audio0.contains("a=sendonly"))

        // Fallback direction-only rewrite leaves codec order intact while fixing active video direction
        val dirOnly = WebRtcSessionManager.rewriteVideoDirectionInSdp(rawSdp, "sendonly")
        val dirSections = dirOnly.split("\r\nm=").mapIndexed { idx, s -> if (idx == 0) s else "m=$s" }
        assertEquals("m=video 9 UDP/TLS/RTP/SAVPF 96 98", dirSections[1].split("\r\n")[0])
        assertTrue(dirSections[1].split("\r\n").contains("a=sendonly"))
        assertFalse(dirSections[1].split("\r\n").contains("a=sendrecv"))
        assertTrue(dirSections[2].split("\r\n").contains("a=sendrecv"))
        assertTrue(dirSections[4].split("\r\n").contains("a=inactive"))
    }

    @Test
    fun diagLogSummarizeSdpRedactsSensitiveFieldsAndKeepsCodecsAndCandidates() {
        val sampleSdp = listOf(
            "v=0",
            "o=- 123456789 2 IN IP4 192.168.1.42",
            "s=-",
            "c=IN IP4 203.0.113.99",
            "t=0 0",
            "a=ice-ufrag:secretUfrag123",
            "a=ice-pwd:secretPassword456789",
            "a=fingerprint:sha-256 AA:BB:CC:DD:EE:FF:11:22",
            "m=video 54321 UDP/TLS/RTP/SAVPF 96 97",
            "c=IN IP6 2001:db8:85a3::8a2e:370:7334",
            "a=sendonly",
            "a=rtpmap:96 H264/90000",
            "a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f",
            "a=rtpmap:97 VP8/90000",
            "a=candidate:1 1 udp 2130706431 192.168.1.42 54321 typ host",
            "a=candidate:2 1 udp 1694498815 203.0.113.99 54321 typ srflx raddr 192.168.1.42 rport 54322",
            "a=candidate:3 1 udp 1686052607 2001:db8:85a3::8a2e:370:7334 54323 typ prflx",
            "a=candidate:4 1 udp 41885439 198.51.100.7 3478 typ relay raddr 203.0.113.99 rport 54321",
        ).joinToString("\r\n")

        val summary = DiagLog.summarizeSdp(sampleSdp)

        // Sensitive addresses, ports, ICE credentials, and fingerprints completely stripped
        assertFalse("IPv4 host must be stripped", summary.contains("192.168.1.42"))
        assertFalse("IPv4 srflx must be stripped", summary.contains("203.0.113.99"))
        assertFalse("IPv4 relay must be stripped", summary.contains("198.51.100.7"))
        assertFalse("IPv6 must be stripped", summary.contains("2001:db8"))
        assertFalse("IPv6 tail must be stripped", summary.contains("8a2e"))
        assertFalse("Media/candidate port must be stripped", summary.contains("54321"))
        assertFalse("rport must be stripped", summary.contains("54322"))
        assertFalse("prflx port must be stripped", summary.contains("54323"))
        assertFalse("relay port must be stripped", summary.contains("3478"))
        assertFalse("ice-ufrag must be stripped", summary.contains("secretUfrag123"))
        assertFalse("ice-pwd must be stripped", summary.contains("secretPassword456789"))
        assertFalse("fingerprint must be stripped", summary.contains("AA:BB:CC:DD"))
        assertFalse("fingerprint key must be stripped", summary.contains("fingerprint"))

        // Useful diagnostic metadata preserved
        assertTrue("m=video preserved: $summary", summary.contains("m=video"))
        assertTrue("Redacted port placeholder preserved: $summary", summary.contains("<p>"))
        assertTrue("Direction preserved: $summary", summary.contains("a=sendonly"))
        assertTrue("H264 rtpmap preserved: $summary", summary.contains("rtpmap:96 H264/90000"))
        assertTrue(
            "H264 fmtp preserved: $summary",
            summary.contains("fmtp:96") && summary.contains("profile-level-id=42e01f"),
        )
        assertTrue(
            "Candidate counts preserved at start of summary: $summary",
            summary.startsWith("cands(host=1,srflx=1,prflx=1,relay=1)"),
        )
        assertEquals("host", DiagLog.classifyCandidate("candidate:1 1 udp 1 10.0.0.1 5000 typ host"))
        assertEquals("srflx", DiagLog.classifyCandidate("candidate:2 1 udp 1 203.0.113.9 5000 typ srflx"))
        assertEquals("relay", DiagLog.classifyCandidate("candidate:4 1 udp 1 198.51.100.7 3478 typ relay"))
        assertEquals("other", DiagLog.classifyCandidate(""))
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

    @Test
    fun accessibilityTextEditorInsertHandlesHintAppendPasteCursorAndSelection() {
        // Hint text is treated as empty so typing replaces placeholder cleanly
        assertEquals(
            "йцу" to 3,
            AccessibilityTextEditor.computeInsert(
                current = "Поиск в Google Play",
                isHint = true,
                selStart = 0,
                selEnd = 0,
                cursorAtStart = false,
                inserted = "йцу",
            ),
        )

        // Multi-char paste appends instead of overwriting existing text when selection is unknown (-1/-1 or 0/0)
        assertEquals(
            "йцукен" to 6,
            AccessibilityTextEditor.computeInsert(
                current = "йцу",
                isHint = false,
                selStart = -1,
                selEnd = -1,
                cursorAtStart = false,
                inserted = "кен",
            ),
        )
        assertEquals(
            "йцукен" to 6,
            AccessibilityTextEditor.computeInsert(
                current = "йцу",
                isHint = false,
                selStart = 0,
                selEnd = 0,
                cursorAtStart = false,
                inserted = "кен",
            ),
        )

        // Explicit cursor at start (user pressed Home / Left to 0) inserts at index 0
        assertEquals(
            "АБйцу" to 2,
            AccessibilityTextEditor.computeInsert(
                current = "йцу",
                isHint = false,
                selStart = 0,
                selEnd = 0,
                cursorAtStart = true,
                inserted = "АБ",
            ),
        )

        // Mid-word insertion at cursor
        assertEquals(
            "йХцу" to 2,
            AccessibilityTextEditor.computeInsert(
                current = "йцу",
                isHint = false,
                selStart = 1,
                selEnd = 1,
                cursorAtStart = false,
                inserted = "Х",
            ),
        )

        // Non-empty selection range is replaced cleanly
        assertEquals(
            "hello TV!" to 8,
            AccessibilityTextEditor.computeInsert(
                current = "hello world!",
                isHint = false,
                selStart = 6,
                selEnd = 11,
                cursorAtStart = false,
                inserted = "TV",
            ),
        )
    }

    @Test
    fun accessibilityTextEditorDeleteStrictNoOpWhenEmptyOrHintAndHandlesUnicode() {
        // Strict NO-OP on empty or hint text (never triggers Back or modifies hint)
        assertNull(AccessibilityTextEditor.computeDelete("", false, -1, -1, false, forward = false, clearAll = false))
        assertNull(AccessibilityTextEditor.computeDelete("", false, 0, 0, true, forward = true, clearAll = false))
        assertNull(AccessibilityTextEditor.computeDelete("", false, -1, -1, false, forward = false, clearAll = true))
        assertNull(AccessibilityTextEditor.computeDelete("Поиск...", true, 0, 0, false, forward = false, clearAll = false))
        assertNull(AccessibilityTextEditor.computeDelete("Поиск...", true, 0, 0, true, forward = true, clearAll = false))
        assertNull(AccessibilityTextEditor.computeDelete("Поиск...", true, -1, -1, false, forward = false, clearAll = true))

        // Cyrillic Backspace from end when selection is -1/-1 or 0/0 without cursorAtStart
        assertEquals(
            "йц" to 2,
            AccessibilityTextEditor.computeDelete("йцу", false, -1, -1, false, forward = false, clearAll = false),
        )
        assertEquals(
            "йц" to 2,
            AccessibilityTextEditor.computeDelete("йцу", false, 0, 0, false, forward = false, clearAll = false),
        )

        // Backspace at index 0 when cursorAtStart=true is a strict no-op
        assertNull(
            AccessibilityTextEditor.computeDelete("йцу", false, 0, 0, true, forward = false, clearAll = false),
        )

        // Mid-word Backspace and forward Delete
        assertEquals(
            "йу" to 1,
            AccessibilityTextEditor.computeDelete("йцу", false, 2, 2, false, forward = false, clearAll = false),
        )
        assertEquals(
            "йу" to 1,
            AccessibilityTextEditor.computeDelete("йцу", false, 1, 1, false, forward = true, clearAll = false),
        )

        // Forward Delete at start (cursorAtStart=true) vs end/unknown (no-op)
        assertEquals(
            "цу" to 0,
            AccessibilityTextEditor.computeDelete("йцу", false, 0, 0, true, forward = true, clearAll = false),
        )
        assertNull(
            AccessibilityTextEditor.computeDelete("йцу", false, 0, 0, false, forward = true, clearAll = false),
        )
        assertNull(
            AccessibilityTextEditor.computeDelete("йцу", false, 3, 3, false, forward = true, clearAll = false),
        )

        // Selection range delete
        assertEquals(
            "aef" to 1,
            AccessibilityTextEditor.computeDelete("abcdef", false, 1, 4, false, forward = false, clearAll = false),
        )
        assertEquals(
            "aef" to 1,
            AccessibilityTextEditor.computeDelete("abcdef", false, 1, 4, false, forward = true, clearAll = false),
        )

        // Emoji surrogate pair deletion removes entire code point (no dangling UTF-16 surrogates)
        val withEmoji = "hi\uD83D\uDE00" // "hi😀", length 4
        assertEquals(4, withEmoji.length)
        assertEquals(
            "hi" to 2,
            AccessibilityTextEditor.computeDelete(withEmoji, false, 4, 4, false, forward = false, clearAll = false),
        )
        val emojiMid = "hi\uD83D\uDE00!" // "hi😀!", length 5
        assertEquals(
            "hi!" to 2,
            AccessibilityTextEditor.computeDelete(emojiMid, false, 2, 2, false, forward = true, clearAll = false),
        )

        // Ctrl+Backspace / Ctrl+Delete clearAll clears non-empty real text
        assertEquals(
            "" to 0,
            AccessibilityTextEditor.computeDelete("йцу", false, 2, 2, false, forward = false, clearAll = true),
        )
    }

    @Test
    fun accessibilityTextEditorCursorMoveRespectsBoundariesAndUnicode() {
        // Empty or hint returns null so TV D-pad falls through to focusSearch
        assertNull(AccessibilityTextEditor.computeCursorMove("", false, -1, -1, false, moveLeft = true))
        assertNull(AccessibilityTextEditor.computeCursorMove("", false, -1, -1, false, moveLeft = false))
        assertNull(AccessibilityTextEditor.computeCursorMove("Search", true, 0, 0, false, moveLeft = true))
        assertNull(AccessibilityTextEditor.computeCursorMove("Search", true, 0, 0, false, moveLeft = false))

        // End of Cyrillic text: Left steps inward, Right hits boundary (null)
        assertEquals(2, AccessibilityTextEditor.computeCursorMove("йцу", false, -1, -1, false, moveLeft = true))
        assertNull(AccessibilityTextEditor.computeCursorMove("йцу", false, -1, -1, false, moveLeft = false))

        // Mid-word stepping
        assertEquals(1, AccessibilityTextEditor.computeCursorMove("йцу", false, 2, 2, false, moveLeft = true))
        assertEquals(3, AccessibilityTextEditor.computeCursorMove("йцу", false, 2, 2, false, moveLeft = false))
        assertEquals(0, AccessibilityTextEditor.computeCursorMove("йцу", false, 1, 1, false, moveLeft = true))

        // At start (cursorAtStart=true): Left hits boundary (null), Right steps to 1
        assertNull(AccessibilityTextEditor.computeCursorMove("йцу", false, 0, 0, true, moveLeft = true))
        assertEquals(1, AccessibilityTextEditor.computeCursorMove("йцу", false, 0, 0, true, moveLeft = false))

        // Surrogate pair stepping jumps whole code point
        val textWithEmoji = "a\uD83D\uDE00b" // indices: 0='a', 1..2=emoji, 3='b', len=4
        assertEquals(1, AccessibilityTextEditor.computeCursorMove(textWithEmoji, false, 3, 3, false, moveLeft = true))
        assertEquals(3, AccessibilityTextEditor.computeCursorMove(textWithEmoji, false, 1, 1, false, moveLeft = false))
    }

    @Test
    fun turnCredentialsFetcherParsesObjectArrayAndMultiUrlCustomConfigs() {
        assertEquals(
            "stun:stun.cloudflare.com:3478",
            TurnCredentialsFetcher.normalizeIceUrl("stun://stun.cloudflare.com:3478?transport=udp"),
        )
        assertEquals(
            "turn:turn.cloudflare.com:3478?transport=udp",
            TurnCredentialsFetcher.normalizeIceUrl("turn://turn.cloudflare.com:3478?transport=udp"),
        )
        assertEquals(
            "turns:turn.cloudflare.com:443?transport=tcp",
            TurnCredentialsFetcher.normalizeIceUrl("turns://turn.cloudflare.com:443?transport=tcp"),
        )
        assertEquals(
            listOf(
                "turn:turn.example.com:3478?transport=udp",
                "turns:turn.example.com:443?transport=tcp",
            ),
            TurnCredentialsFetcher.parseCustomTurnUrls(
                "turn://turn.example.com:3478?transport=udp, turns:turn.example.com:443?transport=tcp",
            ),
        )

        val arrJson = """
            {
              "iceServers": [
                {"urls": ["stun:stun.cloudflare.com:3478", "stun:stun.cloudflare.com:443"]},
                {
                  "urls": [
                    "turn:turn.cloudflare.com:3478?transport=udp",
                    "turn:turn.cloudflare.com:443?transport=udp",
                    "turns:turn.cloudflare.com:443?transport=tcp"
                  ],
                  "username": "u1",
                  "credential": "c1"
                }
              ]
            }
        """.trimIndent()
        val parsedArr = TurnCredentialsFetcher.parseIceServersJson(arrJson)
        assertEquals(2, parsedArr.size)
        assertEquals(3, parsedArr[1].urls.size)
        assertEquals("u1", parsedArr[1].username)
        assertEquals("c1", parsedArr[1].credential)

        val objJson = """
            {
              "iceServers": {
                "urls": "turn:turn.cloudflare.com:3478?transport=udp",
                "username": "u2",
                "credential": "c2"
              }
            }
        """.trimIndent()
        val parsedObj = TurnCredentialsFetcher.parseIceServersJson(objJson)
        assertEquals(1, parsedObj.size)
        assertEquals(listOf("turn:turn.cloudflare.com:3478?transport=udp"), parsedObj[0].urls)
    }
}
