# Security & Privacy Policy

## Authorized Use Only

DirectDesk is designed strictly for **authorized remote desktop access and personal/technical support** (for example, accessing your own computers, helping family members, or supporting Android / Android TV devices with the owner's explicit consent).

- Every active host session displays a **visible status banner / foreground notification** so remote access is never hidden.
- Connections require either **explicit real-time approval** on the host screen (with key fingerprint & pairing code verification) or **owner-configured trusted device keys / permanent password**.
- The host owner can terminate any session instantly via the on-screen **End Session** button, the global hotkey **`Ctrl + Alt + Shift + Esc`** (desktop), or the **Stop** button in the Android notification shade.

---

## Cryptographic Architecture

DirectDesk operates with **zero central servers**:

1. **Encrypted Ephemeral Signaling (Nostr NIP-01 `kind: 25950`)**:
   - Signaling messages are ephemeral in-memory relay events encrypted end-to-end with **ECDH P-256 + HKDF-SHA256 + AES-256-GCM**.
   - Public relays only see opaque ciphertext and temporary session routing tags — never plaintext SDP, ICE candidates, passwords, or device contents.
2. **Direct P2P Transport (WebRTC DTLS-SRTP)**:
   - Audio, video, input control, clipboard, and file transfers flow directly peer-to-peer over **DTLS-SRTP** (or through an optional user-configured TURN relay if direct NAT traversal is blocked).
3. **Device Identity & Authentication**:
   - Each installation generates a persistent local **ECDSA P-256** keypair.
   - Optional permanent passwords are stored locally as **PBKDF2-HMAC-SHA256 (600,000 iterations)** verifiers and authenticated inside the encrypted DataChannel via **HMAC-SHA256 challenge-response** (passwords are never transmitted in plaintext).
   - Brute-force protection locks out repeated failures after **5 attempts for 5 minutes**.
4. **Verified Auto-Updates**:
   - The built-in updater verifies every downloaded binary against the release `SHA256SUMS.txt` checksum before replacing or launching an update.

---

## Privacy Guarantee

- **Zero telemetry & zero analytics**: DirectDesk does not collect usage metrics, crash dumps, or personal data.
- **Zero accounts**: No registration, email, or cloud account is required.
- **Local-only storage**: Identity keys, trusted peer allowlists, contacts, and preferences are stored strictly on your local device.

---

## Reporting a Vulnerability

If you discover a security vulnerability in DirectDesk, please report it responsibly rather than exploiting it publicly:

1. Prefer opening a private report via **GitHub Security Advisories** (`Security` → `Report a vulnerability`) on this repository.
2. If private advisories are unavailable, open a GitHub Issue with minimal reproduction details and request a private channel.

We aim to acknowledge security reports promptly and publish fixes along with updated SHA-256 release artifacts.
