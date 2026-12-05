#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
RUST_DIR="${ROOT_DIR}/desktop-rust"
STAGE_DIR="${ROOT_DIR}/dist-macos"
APP_BUNDLE="${STAGE_DIR}/DirectDesk.app"
DMG_ROOT="${STAGE_DIR}/dmg-root"
OUT_DMG="${ROOT_DIR}/DirectDesk-macOS-Universal.dmg"

export MACOSX_DEPLOYMENT_TARGET=11.0
export OPUS_LIB_DIR="${OPUS_LIB_DIR:-/tmp/opus-install/lib}"

cd "${RUST_DIR}"
cargo build --release --target aarch64-apple-darwin
cargo build --release --target x86_64-apple-darwin

rm -rf "${STAGE_DIR}" "${OUT_DMG}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Resources" "${DMG_ROOT}"

lipo -create \
  "${RUST_DIR}/target/aarch64-apple-darwin/release/directdesk" \
  "${RUST_DIR}/target/x86_64-apple-darwin/release/directdesk" \
  -output "${APP_BUNDLE}/Contents/MacOS/directdesk"
chmod +x "${APP_BUNDLE}/Contents/MacOS/directdesk"
lipo -info "${APP_BUNDLE}/Contents/MacOS/directdesk"

# Build DirectDesk.icns from assets/icon.png
ICONSET="${STAGE_DIR}/DirectDesk.iconset"
mkdir -p "${ICONSET}"
SRC_PNG="${RUST_DIR}/assets/icon.png"
sips -z 16 16     "${SRC_PNG}" --out "${ICONSET}/icon_16x16.png"      >/dev/null
sips -z 32 32     "${SRC_PNG}" --out "${ICONSET}/icon_16x16@2x.png"   >/dev/null
sips -z 32 32     "${SRC_PNG}" --out "${ICONSET}/icon_32x32.png"      >/dev/null
sips -z 64 64     "${SRC_PNG}" --out "${ICONSET}/icon_32x32@2x.png"   >/dev/null
sips -z 128 128   "${SRC_PNG}" --out "${ICONSET}/icon_128x128.png"    >/dev/null
sips -z 256 256   "${SRC_PNG}" --out "${ICONSET}/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "${SRC_PNG}" --out "${ICONSET}/icon_256x256.png"    >/dev/null
sips -z 512 512   "${SRC_PNG}" --out "${ICONSET}/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "${SRC_PNG}" --out "${ICONSET}/icon_512x512.png"    >/dev/null
sips -z 1024 1024 "${SRC_PNG}" --out "${ICONSET}/icon_512x512@2x.png" >/dev/null
iconutil -c icns "${ICONSET}" -o "${APP_BUNDLE}/Contents/Resources/DirectDesk.icns"

cat > "${APP_BUNDLE}/Contents/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>
  <string>DirectDesk</string>
  <key>CFBundleDisplayName</key>
  <string>DirectDesk</string>
  <key>CFBundleIdentifier</key>
  <string>com.directdesk.p2p</string>
  <key>CFBundleVersion</key>
  <string>2.1.1</string>
  <key>CFBundleShortVersionString</key>
  <string>2.1.1-alpha</string>
  <key>CFBundleExecutable</key>
  <string>directdesk</string>
  <key>CFBundleIconFile</key>
  <string>DirectDesk</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSScreenCaptureUsageDescription</key>
  <string>DirectDesk requires Screen Recording permission to share your Mac display over encrypted P2P.</string>
</dict>
</plist>
EOF

codesign --force --deep --sign - "${APP_BUNDLE}"

mv "${APP_BUNDLE}" "${DMG_ROOT}/DirectDesk.app"
ln -s /Applications "${DMG_ROOT}/Applications"

hdiutil create \
  -volname "DirectDesk" \
  -srcfolder "${DMG_ROOT}" \
  -ov \
  -format UDZO \
  "${OUT_DMG}"

rm -rf "${STAGE_DIR}"
ls -lh "${OUT_DMG}"
