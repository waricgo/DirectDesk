# DirectDesk P2P Wire & Security Protocol (v1)

## 1. Device Identity & Addressing
- **Device ID**: 9-digit numeric code (range `100000000`–`999999999`), displayed formatted as `XXX XXX XXX`.
- **Normalized Code**: All non-digit characters stripped (`"482 910 334"` -> `"482910334"`).
- **Persistent Identity Key**: `ECDSA P-256` (`secp256r1`) keypair generated once per device and stored locally. Public key is exported as Base64 X.509 SPKI (`pubKeySpkiB64`).
- **Fingerprint**: First 8 uppercase hex characters of `SHA-256(SPKI bytes)` (or 4-digit pairing code derived from SHA-256 of both keys during interactive approval).

## 2. Serverless Discovery & Encrypted Signaling (Nostr Ephemeral `kind: 25950`)
- **Relay Pool**:
  - `wss://offchain.pub`
  - `wss://nos.lol`
  - `wss://relay.primal.net`
  - `wss://nostr.mom`
  - `wss://nostr.oxtr.dev`
- **Room Tag**:
  `roomTag = lowercase_hex(SHA-256("directdesk-v1:room:" + normalizedCode))`
- **Nostr Event**:
  - Ephemeral `kind = 25950` (NIP-01; relays route in memory only and do not persist to disk).
  - Tag `["t", roomTag]`.
  - Signed with an ephemeral `secp256k1` BIP-340 Schnorr keypair per signaling session.
  - `content` is a JSON `EncryptedEnvelope` encrypted end-to-end before leaving the device.
- **ECDH + HKDF + AES-256-GCM Envelope**:
  1. Host publishes an unencrypted `announce` signal or responds to `hello` with its ephemeral `ECDH P-256` public key (`ephPubSpkiB64`), OR Client & Host exchange `ephPubSpkiB64` in the initial handshake message:
     - Phase 1 (`hello` / `hello_ack`): Sent inside Nostr `kind: 25950` carrying `{ type: "sig_hello" | "sig_hello_ack", sessionId, ephPubSpkiB64, senderRole }`. Since `sig_hello` contains no IP/SDP/ICE data (only an ephemeral public key), relays learn zero network coordinates.
     - Phase 2 (Encrypted `SDP` & `ICE`): Once peer's `ephPubSpkiB64` is received:
       - Compute `sharedSecret = ECDH(myEphPriv, peerEphPub)`.
       - Derive 32-byte key via `HKDF-SHA256`:
         - `salt = UTF8("directdesk-hkdf-salt-v1")`
         - `info = UTF8("directdesk-sig-v1")`
       - Encrypt `SignalingMessage` JSON with `AES-256-GCM` using random 12-byte `iv`.
       - Output `{ v: 1, senderSessionId, ephPubSpkiB64, ivB64, dataB64 }`, where `dataB64` is `ciphertext || 16-byte GCM tag`.
- **Relay Teardown**: As soon as `RTCPeerConnection.connectionState === "connected"`, all relay WebSockets are closed.

## 3. In-Channel Authentication & Password Security
All authentication happens **strictly inside the WebRTC DTLS-encrypted `control` DataChannel**:
1. Client sends `auth_hello`: `{ deviceId, deviceName, pubKeySpkiB64, authMode: "prompt" | "password" }`.
2. Host checks rate limiter (max 5 failed attempts -> 300s cooldown).
3. Host generates 32-byte random `nonceB64`. If Host has a permanent password set (`PBKDF2-HMAC-SHA256`, `600000` iterations, 16-byte `saltB64`, 32-byte `verifier`), Host includes `saltB64` and `iterations` in `auth_challenge`.
4. Client signs `nonceBytes` with its persistent `ECDSA P-256` key -> 64-byte IEEE P1363 signature `signatureB64`. If password provided, Client computes `verifier = PBKDF2-HMAC-SHA256(password, saltBytes, iterations)` and `hmacB64 = Base64(HMAC-SHA256(key = verifier, msg = nonceBytes))`.
5. Client sends `auth_response { hmacB64, signatureB64 }`.
6. Host verifies `signatureB64` against `pubKeySpkiB64`:
   - If `pubKeySpkiB64` is in Host's Trusted Peers whitelist AND (`hmacB64` valid OR no password required), access is granted immediately.
   - Else if `hmacB64` matches Host's stored `verifier` (constant-time comparison), access is granted immediately.
   - Else if `authMode === "prompt"`, Host displays interactive approval prompt («Разрешить» / «Разрешить и запомнить» / «Отклонить») with 4-digit pairing code.
   - Otherwise Host rejects (`auth_result { ok: false }`) and increments failure counter.

## 4. DataChannels
- `control` (ordered, reliable, JSON UTF-8): `ControlPacket` union (`auth_*`, `mouse_*`, `touch_gesture`, `key_event`, `text_input`, `android_nav`, `select_screen`, `clipboard_sync`, `file_offer`, `file_accept`, `session_bye`).
- `file` (ordered, reliable, binary frames):
  `[2-byte headerLen uint16BE][JSON FileChunkHeader UTF-8][raw chunk bytes (max 64 KiB)]`
  where `FileChunkHeader` is `{ transferId, offset, totalSize, eof, sha256? }`.
