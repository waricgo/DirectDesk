# Third-Party Licenses & Notices

DirectDesk is open-source software licensed under the [MIT License](LICENSE). It incorporates, links against, or builds upon the following third-party open-source components. Their respective licenses and copyright notices apply to those components.

---

## 1. Vendored & Modified Components

### `webrtc-util` (`desktop-rust/vendor/webrtc-util`)
- **Upstream**: https://github.com/webrtc-rs/util
- **License**: Dual-licensed under **MIT OR Apache-2.0** (original `LICENSE-MIT` and `LICENSE-APACHE` files are preserved verbatim inside `desktop-rust/vendor/webrtc-util/`).
- **Modifications by DirectDesk Contributors** (per Apache-2.0 Section 4(b)):
  - Disabled Windows `SIO_UDP_CONNRESET` (`WSAECONNRESET` / `10054`) via `WSAIoctl` (`ws2_32`) so ICMP Port Unreachable responses during NAT traversal do not terminate the ICE UDP receive loop.
  - Handled transient UDP receive errors (`10054` / `10052` / `ConnectionReset` / `Interrupted`) in `conn_udp.rs`.
  - Increased UDP socket `SO_RCVBUF` and `SO_SNDBUF` sizes to 4 MiB (with 1 MiB fallback) on Windows and Unix to prevent kernel buffer drops during high-bitrate video bursts.

---

## 2. Statically Linked & Source-Built Media Codecs

### Opus (`libopus 1.5.2`)
- **Upstream**: https://opus-codec.org / https://github.com/xiph/opus
- **License**: **3-Clause BSD License**
- **Copyright**: Copyright 2001–2024 Xiph.Org Foundation, Skype Limited, Octasic, Jean-Marc Valin, Timothy B. Terriberry, CSIRO, Gregory Maxwell, Mark Borgerding, Erik de Castro Lopo.

### Cisco OpenH264 (macOS & Linux builds via `openh264` crate)
- **Upstream**: https://github.com/cisco/openh264
- **License**: **2-Clause BSD License**
- **Copyright**: Copyright (c) 2013–2024, Cisco Systems, Inc. All rights reserved.
- **Codec / Patent Notice**: On macOS and Linux, DirectDesk compiles OpenH264 from source under its 2-Clause BSD License (Windows builds use the operating system's built-in Media Foundation H.264 codec, and Android builds use the device's built-in hardware `MediaCodec`). Source-compiled H.264/AVC software does not include any third-party patent licenses from MPEG LA or Via LA; users and redistributors are solely responsible for ensuring compliance with any applicable local patent laws.

---

## 3. Desktop Rust Crates (`desktop-rust/Cargo.toml`)

All direct Rust dependencies are distributed under permissive open-source licenses (**MIT**, **Apache-2.0**, **ISC**, or **BSD**):

| Component | License |
| --- | --- |
| `webrtc` (`webrtc-rs` stack) | MIT OR Apache-2.0 |
| `eframe` / `egui` (`glow`) | MIT OR Apache-2.0 |
| `tokio` / `bytes` / `futures-util` | MIT |
| `tokio-tungstenite` | MIT |
| `rustls` / `ring` | Apache-2.0 / ISC / MIT |
| `p256` / `k256` / `aes-gcm` / `hkdf` / `hmac` / `pbkdf2` / `sha2` | Apache-2.0 OR MIT |
| `ureq` / `serde` / `serde_json` / `uuid` / `base64` / `hex` / `rand` | MIT OR Apache-2.0 |
| `rfd` | MIT |
| `windows` (Windows target) | MIT OR Apache-2.0 |
| `core-graphics` / `core-foundation` (macOS target) | MIT OR Apache-2.0 |
| `x11rb` / `ashpd` (Linux target) | MIT OR Apache-2.0 / MIT |
| `cpal` / `arboard` / `libc` (macOS & Linux targets) | Apache-2.0 / MIT |
| `AppImageKit` / `appimagetool` (Linux packaging) | MIT |

---

## 4. Android / Android TV Dependencies (`android-app/`)

| Component | License |
| --- | --- |
| `io.getstream:stream-webrtc-android` & Chromium `libwebrtc` | Apache-2.0 / BSD-3-Clause |
| `com.squareup.okhttp3:okhttp` | Apache-2.0 |
| Kotlin Standard Library & AndroidX Libraries | Apache-2.0 |

---

## 5. Independent Software, Public Relays & Trademarks

- DirectDesk is an independent open-source project and is **not affiliated with, endorsed by, or sponsored by** any public Nostr relay operator, STUN server provider, or operating system vendor. Users may configure their own Nostr relays and STUN/TURN servers in Settings.
- Windows, macOS, Linux, Android, Android TV, and NVIDIA Surround are trademarks or registered trademarks of their respective owners and are referenced solely for compatibility and descriptive purposes.
