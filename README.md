# DirectDesk

**Serverless P2P Remote Desktop & Android / Android TV Support — Pure Rust + Kotlin**

[![Release](https://img.shields.io/github/v/release/waricgo/DirectDesk?include_prereleases&style=flat-square)](https://github.com/waricgo/DirectDesk/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platforms](https://img.shields.io/badge/Platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20Android%20%2F%20TV-brightgreen?style=flat-square)](#downloads)

> **[Читать на русском (README.ru.md)](README.ru.md)**

DirectDesk is a lightweight, zero-server, end-to-end encrypted peer-to-peer remote desktop and device assistance application. Connect across **Windows**, **macOS**, **Linux (X11 & Wayland)**, and **Android / Android TV** using a simple **9-digit device code** — no accounts, no cloud subscriptions, and no central relay servers.

---

## Highlights

- **Zero Central Servers**: Peer discovery uses ephemeral in-memory Nostr relays (`NIP-01 kind: 25950`) with end-to-end encrypted signaling (`ECDH P-256 + HKDF-SHA256 + AES-256-GCM`). Custom Nostr relays and TURN servers can be configured in Settings.
- **Direct P2P WebRTC (DTLS-SRTP)**: Ultra-low-latency H.264 video (up to 60 FPS) + 48 kHz stereo Opus system audio + ordered input, clipboard sync, and SHA-256 verified P2P file transfer.
- **Native Pure Rust Desktop Client**: Single portable binary (~8–13 MB) with zero external runtime dependencies.
- **Smart Multi-Monitor & Ultrawide Viewer**:
  - `Fit`, `Fit Height`, `1:1` + smooth zoom (`25%–300%`), and `Smart Screen` (Edge-Pan / Follow-Mouse).
  - Automatic `1/3 · 2/3 · 3/3` segment jumps for ultrawide / NVIDIA Surround displays, multi-monitor window span, Hand-Pan (`Space + Drag` / Middle click), and live quality presets (`Auto`, `720p`, `1080p`, `1440p`, `Original`).
- **20 Languages & Verified Auto-Updater**: Instant runtime language switching (including RTL Arabic) and built-in SHA-256 verified updates across all desktop OSes and Android.
- **Defense-in-Depth Security**: Persistent `ECDSA P-256` device identity, trusted-peer allowlist, optional `PBKDF2-HMAC-SHA256` (600,000 iterations) permanent password with HMAC challenge-response, 5-attempt / 5-minute lockout, and instant kill switch (`Ctrl + Alt + Shift + Esc`).

---

## Downloads

Download the latest binaries and verify checksums (`SHA256SUMS.txt`) from **[GitHub Releases](https://github.com/waricgo/DirectDesk/releases)**:

| Platform | Asset | Notes |
| --- | --- | --- |
| **Windows (x64)** | `DirectDesk-Windows-Portable.exe` | Portable single `.exe` (DXGI Desktop Duplication, Media Foundation H.264, WASAPI Loopback audio, zero external DLLs) |
| **macOS (Universal)** | `DirectDesk-macOS-Universal.dmg` | Apple Silicon (`arm64`) + Intel (`x86_64`), macOS 11+ (CoreGraphics, OpenH264, `CGEvent`, `⌘ ↔ Ctrl` toggle) |
| **Linux (Ubuntu / Debian)** | `DirectDesk-Linux-amd64.deb` | Native `.deb` package (Ubuntu 22.04 / 24.04+ AMD64, adds menu shortcut + icon + Wayland/PipeWire & audio `Recommends`) |
| **Linux (`.sh` installer)** | `DirectDesk-Linux-Install.sh` | Universal one-command installer with SHA-256 verification (`.deb` on Ubuntu/Debian, `.AppImage` on other distros) |
| **Linux (Portable)** | `DirectDesk-Linux-x86_64.AppImage` | Portable AppImage supporting both **X11** (`x11rb` RandR/XTest) and **Wayland** (`ashpd` XDG Portal + PipeWire) |
| **Android / Android TV** | `DirectDesk-Android-Universal.apk` | Universal ABI (`arm64-v8a`, `armeabi-v7a`, `x86_64`), MediaProjection H.264, Accessibility touch/D-Pad control, Leanback TV UI |

---

## Quick Start

### Windows
1. Download and run `DirectDesk-Windows-Portable.exe`.
2. Share your **9-digit code** (or enter a remote device's 9-digit code to connect).

### Linux (Ubuntu / Debian `.deb`, `.sh` Installer, or `AppImage`)

- **Option 1 — Ubuntu / Debian `.deb` (Recommended)**:
  ```bash
  sudo apt install ./DirectDesk-Linux-amd64.deb
  ```
  Then open **DirectDesk** from the Applications menu or run `directdesk`.
- **Option 2 — One-command `.sh` installer (auto-verifies SHA-256)**:
  ```bash
  curl -fsSL https://raw.githubusercontent.com/waricgo/DirectDesk/main/tools/install-linux.sh | bash
  ```
  *(Or download `DirectDesk-Linux-Install.sh` from Releases and run `bash DirectDesk-Linux-Install.sh`.)*
- **Option 3 — Portable `AppImage`**:
  ```bash
  chmod +x DirectDesk-Linux-x86_64.AppImage
  ./DirectDesk-Linux-x86_64.AppImage
  # Without FUSE2 (e.g. Ubuntu 22.04/24.04/Arch):
  ./DirectDesk-Linux-x86_64.AppImage --appimage-extract-and-run
  ```
- **Wayland**: On the first incoming session, approve screen/input sharing in the system XDG Desktop Portal dialog (DirectDesk saves the `restore_token` so future sessions reconnect automatically). Ensure `pipewire` and `gstreamer` (`gst-launch-1.0` + `pipewiresrc`) are installed for Wayland host capture (installed automatically by `.deb`).
- **Audio**: System audio capture on Linux uses `parec @DEFAULT_MONITOR@` (PulseAudio / PipeWire-Pulse).

### macOS
1. Open `DirectDesk-macOS-Universal.dmg` and drag **DirectDesk** to Applications.
2. On first launch, grant **Screen Recording** and **Accessibility** permissions using the quick-open buttons on the home screen.
3. For cross-OS sessions (macOS ↔ Windows/Linux), toggle **`⌘ ↔ Ctrl`** in the viewer toolbar.

### Android / Android TV
1. Install `DirectDesk-Android-Universal.apk`.
2. Enable **Accessibility Service** for DirectDesk (for remote touch / D-Pad control), optionally set a permanent password, and tap **Start Hosting**.
3. For unattended Android TV boxes, see `tools/tv-setup-helper.bat`.

---

## Emergency Disconnect

- **Windows / macOS / Linux**: Click **End Session** on the green host banner or press **`Ctrl + Alt + Shift + Esc`** globally.
- **Android / Android TV**: Tap **Stop** in the active notification or **Stop Hosting** in the app.

---

## Building from Source

### Desktop (`desktop-rust/`)
Requires Rust stable (`1.80+`) and static `libopus` (`tools/build-opus.sh` on macOS/Linux, or MinGW64 CMake on Windows — see [.github/workflows/release.yml](.github/workflows/release.yml) for exact CI build steps):
```bash
cd desktop-rust
cargo test
cargo build --release
```

### Android (`android-app/`)
Requires JDK 17, Android SDK (API 34), and Gradle 8.7:
```bash
cd android-app
gradle testDebugUnitTest assembleRelease
```

---

## Security, Privacy & Legal

- **Authorized Use Only**: DirectDesk is intended strictly for authorized remote access and personal device assistance with explicit owner consent. See [SECURITY.md](SECURITY.md) for our cryptographic architecture, privacy guarantee (zero telemetry / zero central servers), and vulnerability reporting policy.
- **License**: Released under the **[MIT License](LICENSE)**.
- **Third-Party Notices**: See [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) for attributions and license notices (`webrtc-util`, `libopus`, `OpenH264`, `libwebrtc`, Rust & Android dependencies).
- **Contributing**: Pull requests and platform feedback are welcome — see [CONTRIBUTING.md](CONTRIBUTING.md).
