#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
RUST_DIR="${ROOT_DIR}/desktop-rust"
STAGE_DIR="${ROOT_DIR}/dist-linux"
APPDIR="${STAGE_DIR}/DirectDesk.AppDir"
OUT_APPIMAGE="${ROOT_DIR}/DirectDesk-Linux-x86_64.AppImage"

export OPUS_LIB_DIR="${OPUS_LIB_DIR:-/tmp/opus-install/lib}"

cd "${RUST_DIR}"
cargo build --release --target x86_64-unknown-linux-gnu

BIN_PATH="${RUST_DIR}/target/x86_64-unknown-linux-gnu/release/directdesk"
ldd "${BIN_PATH}" || true

rm -rf "${STAGE_DIR}" "${OUT_APPIMAGE}"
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

rm -rf "${STAGE_DIR}"
ls -lh "${OUT_APPIMAGE}"
