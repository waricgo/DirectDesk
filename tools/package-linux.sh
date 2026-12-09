#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
RUST_DIR="${ROOT_DIR}/desktop-rust"
STAGE_DIR="${ROOT_DIR}/dist-linux"
APPDIR="${STAGE_DIR}/DirectDesk.AppDir"
DEB_DIR="${STAGE_DIR}/deb-pkg"

OUT_APPIMAGE="${ROOT_DIR}/DirectDesk-Linux-x86_64.AppImage"
OUT_DEB="${ROOT_DIR}/DirectDesk-Linux-amd64.deb"
OUT_SH="${ROOT_DIR}/DirectDesk-Linux-Install.sh"

export OPUS_LIB_DIR="${OPUS_LIB_DIR:-/tmp/opus-install/lib}"

cd "${RUST_DIR}"
PKG_VERSION="$(grep -m1 '^version' Cargo.toml | sed -E 's/.*"([^"]+)".*/\1/')"
DEB_VERSION="${PKG_VERSION//-/\~}"

cargo build --release --target x86_64-unknown-linux-gnu

BIN_PATH="${RUST_DIR}/target/x86_64-unknown-linux-gnu/release/directdesk"
ldd "${BIN_PATH}" || true

rm -rf "${STAGE_DIR}" "${OUT_APPIMAGE}" "${OUT_DEB}" "${OUT_SH}"

# ---------------------------------------------------------------------------
# 1. Build portable AppImage (DirectDesk-Linux-x86_64.AppImage)
# ---------------------------------------------------------------------------
mkdir -p "${APPDIR}/usr/bin"
cp "${BIN_PATH}" "${APPDIR}/usr/bin/directdesk"
chmod 0755 "${APPDIR}/usr/bin/directdesk"

cp "${RUST_DIR}/assets/icon.png" "${APPDIR}/directdesk.png"
ln -sf directdesk.png "${APPDIR}/.DirIcon"

cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
SELF=$(readlink -f "$0")
HERE=${SELF%/*}
exec "${HERE}/usr/bin/directdesk" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

cat > "${APPDIR}/DirectDesk.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=DirectDesk
Comment=Serverless P2P Remote Desktop
Exec=directdesk
Icon=directdesk
Categories=Network;RemoteAccess;Utility;
StartupWMClass=DirectDesk
Terminal=false
EOF

APPIMAGETOOL="/tmp/appimagetool-x86_64.AppImage"
if [ ! -f "${APPIMAGETOOL}" ]; then
  curl -fsSL \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage" \
    -o "${APPIMAGETOOL}"
  chmod +x "${APPIMAGETOOL}"
fi

ARCH=x86_64 "${APPIMAGETOOL}" --appimage-extract-and-run "${APPDIR}" "${OUT_APPIMAGE}"
chmod 0755 "${OUT_APPIMAGE}"

# ---------------------------------------------------------------------------
# 2. Build native Ubuntu/Debian .deb (DirectDesk-Linux-amd64.deb)
# ---------------------------------------------------------------------------
mkdir -p \
  "${DEB_DIR}/DEBIAN" \
  "${DEB_DIR}/usr/bin" \
  "${DEB_DIR}/usr/share/applications" \
  "${DEB_DIR}/usr/share/icons/hicolor/256x256/apps" \
  "${DEB_DIR}/usr/share/doc/directdesk"

cp "${BIN_PATH}" "${DEB_DIR}/usr/bin/directdesk"
chmod 0755 "${DEB_DIR}/usr/bin/directdesk"

cp "${RUST_DIR}/assets/icon.png" "${DEB_DIR}/usr/share/icons/hicolor/256x256/apps/directdesk.png"
chmod 0644 "${DEB_DIR}/usr/share/icons/hicolor/256x256/apps/directdesk.png"

if [ -f "${ROOT_DIR}/LICENSE" ]; then
  cp "${ROOT_DIR}/LICENSE" "${DEB_DIR}/usr/share/doc/directdesk/copyright"
  chmod 0644 "${DEB_DIR}/usr/share/doc/directdesk/copyright"
fi

cat > "${DEB_DIR}/usr/share/applications/directdesk.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=DirectDesk
Comment=Serverless P2P Remote Desktop
Exec=/usr/bin/directdesk
Icon=directdesk
Categories=Network;RemoteAccess;Utility;
StartupWMClass=DirectDesk
Terminal=false
EOF
chmod 0644 "${DEB_DIR}/usr/share/applications/directdesk.desktop"

INSTALLED_KB="$(du -sk "${DEB_DIR}/usr" | awk '{print $1}')"

cat > "${DEB_DIR}/DEBIAN/control" <<EOF
Package: directdesk
Version: ${DEB_VERSION}
Section: net
Priority: optional
Architecture: amd64
Installed-Size: ${INSTALLED_KB}
Maintainer: DirectDesk Contributors <https://github.com/waricgo/DirectDesk>
Depends: libc6 (>= 2.31), libgcc-s1, libgl1, libegl1, libx11-6, libxrandr2, libxi6, libxcursor1, libxkbcommon0, libwayland-client0, libasound2 | libasound2t64
Recommends: pipewire, gstreamer1.0-pipewire, gstreamer1.0-tools, gstreamer1.0-plugins-base, pulseaudio-utils, xdg-desktop-portal, fonts-droid-fallback, fonts-freefont-ttf, fonts-noto-core
Homepage: https://github.com/waricgo/DirectDesk
Description: Serverless P2P remote desktop & Android TV client
 DirectDesk is a lightweight peer-to-peer remote desktop and device support
 application written in Pure Rust with WebRTC DTLS-SRTP, Nostr E2EE
 signaling, and native X11 + Wayland support.
EOF
chmod 0644 "${DEB_DIR}/DEBIAN/control"

cat > "${DEB_DIR}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
exit 0
EOF
chmod 0755 "${DEB_DIR}/DEBIAN/postinst"

dpkg-deb --root-owner-group --build "${DEB_DIR}" "${OUT_DEB}"
dpkg-deb --info "${OUT_DEB}"
dpkg-deb --contents "${OUT_DEB}"

# ---------------------------------------------------------------------------
# 3. Stage universal .sh installer (DirectDesk-Linux-Install.sh)
# ---------------------------------------------------------------------------
cp "${ROOT_DIR}/tools/install-linux.sh" "${OUT_SH}"
chmod 0755 "${OUT_SH}"
bash -n "${OUT_SH}"

rm -rf "${STAGE_DIR}"
ls -lh "${OUT_APPIMAGE}" "${OUT_DEB}" "${OUT_SH}"
