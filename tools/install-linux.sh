#!/bin/sh
set -eu

# DirectDesk Linux Installer (.deb for Ubuntu/Debian, .AppImage fallback for other distros)
# Works with both `sh` (dash) and `bash`:
#   sh DirectDesk-Linux-Install.sh
#   bash DirectDesk-Linux-Install.sh
#   curl -fsSL https://raw.githubusercontent.com/waricgo/DirectDesk/main/tools/install-linux.sh | sh

REPO="waricgo/DirectDesk"
API_URL="https://api.github.com/repos/${REPO}/releases"
PORTABLE=0

for arg in "$@"; do
  case "$arg" in
    --portable) PORTABLE=1 ;;
    -h|--help)
      echo "DirectDesk Linux Installer"
      echo "Usage: $0 [--portable]"
      echo "  default    Install native .deb on Ubuntu/Debian (or AppImage on other distros)"
      echo "  --portable Always install AppImage to ~/.local/bin/directdesk"
      exit 0
      ;;
  esac
done

ARCH="$(uname -m)"
if [ "$ARCH" != "x86_64" ] && [ "$ARCH" != "amd64" ]; then
  echo "Error: Unsupported Linux architecture: ${ARCH} (only x86_64/amd64 is currently provided)." >&2
  exit 1
fi

fetch_to_file() {
  _url="$1"
  _dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fL --retry 3 --retry-delay 2 -A "DirectDesk-Installer" -o "$_dest" "$_url"
  elif command -v wget >/dev/null 2>&1; then
    wget -qO "$_dest" "$_url"
  else
    echo "Error: curl or wget is required." >&2
    exit 1
  fi
}

TMP_DIR="$(mktemp -d)"
chmod 755 "$TMP_DIR"
trap 'rm -rf "$TMP_DIR"' EXIT

USE_DEB=0
if [ "$PORTABLE" -eq 0 ] && command -v dpkg >/dev/null 2>&1 && command -v apt-get >/dev/null 2>&1; then
  USE_DEB=1
fi

TARGET_ASSET="DirectDesk-Linux-x86_64.AppImage"
if [ "$USE_DEB" -eq 1 ]; then
  TARGET_ASSET="DirectDesk-Linux-amd64.deb"
fi

echo "==> Checking latest DirectDesk release (${REPO})..."
RELEASES_JSON="${TMP_DIR}/releases.json"
fetch_to_file "$API_URL" "$RELEASES_JSON"

RELEASE_INFO=""
if command -v python3 >/dev/null 2>&1; then
  RELEASE_INFO="$(python3 - "$RELEASES_JSON" "$TARGET_ASSET" <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    releases = json.load(f)
target = sys.argv[2]
for rel in releases:
    if rel.get("draft"):
        continue
    assets = {a.get("name"): a.get("browser_download_url") for a in rel.get("assets", [])}
    if target in assets:
        print(rel.get("tag_name", ""))
        print(assets[target])
        print(assets.get("SHA256SUMS.txt", ""))
        sys.exit(0)
sys.exit(1)
PY
)" || true
fi

if [ -n "$RELEASE_INFO" ]; then
  TAG_NAME="$(printf '%s\n' "$RELEASE_INFO" | sed -n '1p')"
  ASSET_URL="$(printf '%s\n' "$RELEASE_INFO" | sed -n '2p')"
  SHA_URL="$(printf '%s\n' "$RELEASE_INFO" | sed -n '3p')"
else
  ASSET_URL="$(grep -oE "\"browser_download_url\"[[:space:]]*:[[:space:]]*\"[^\"]*/${TARGET_ASSET}\"" "$RELEASES_JSON" | head -n 1 | sed -E 's/.*"([^"]+)"$/\1/')"
  if [ -z "$ASSET_URL" ]; then
    echo "Error: Could not find ${TARGET_ASSET} in GitHub Releases." >&2
    exit 1
  fi
  TAG_NAME="$(printf '%s' "$ASSET_URL" | sed -E 's#.*/download/([^/]+)/.*#\1#')"
  SHA_URL="$(printf '%s' "$ASSET_URL" | sed -E "s#${TARGET_ASSET}\$#SHA256SUMS.txt#")"
fi

echo "==> Downloading ${TARGET_ASSET} (${TAG_NAME})..."
PKG_PATH="${TMP_DIR}/${TARGET_ASSET}"
fetch_to_file "$ASSET_URL" "$PKG_PATH"
chmod 644 "$PKG_PATH"

if [ -n "$SHA_URL" ]; then
  if command -v sha256sum >/dev/null 2>&1; then
    echo "==> Verifying SHA-256 checksum..."
    SHA_FILE="${TMP_DIR}/SHA256SUMS.txt"
    if fetch_to_file "$SHA_URL" "$SHA_FILE" 2>/dev/null; then
      EXPECTED_SHA="$(grep -i "$TARGET_ASSET" "$SHA_FILE" | head -n 1 | awk '{print $1}' | tr 'A-Z' 'a-z' || true)"
      if [ -n "$EXPECTED_SHA" ]; then
        ACTUAL_SHA="$(sha256sum "$PKG_PATH" | awk '{print $1}' | tr 'A-Z' 'a-z')"
        if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
          echo "Error: SHA-256 mismatch! Expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}" >&2
          exit 1
        fi
        echo "    SHA-256 OK (${ACTUAL_SHA})"
      fi
    fi
  fi
fi

if [ "$USE_DEB" -eq 1 ]; then
  echo "==> Installing ${TARGET_ASSET} via apt..."
  if [ "$(id -u)" -eq 0 ]; then
    apt-get update -qq || true
    apt-get install -y "$PKG_PATH"
  elif [ -r /dev/tty ]; then
    sudo apt-get update -qq </dev/tty || true
    sudo apt-get install -y "$PKG_PATH" </dev/tty
  else
    sudo apt-get update -qq || true
    sudo apt-get install -y "$PKG_PATH"
  fi
  echo ""
  echo "DirectDesk ${TAG_NAME} installed successfully!"
  echo "Launch it from your Applications menu or run: directdesk"
else
  BIN_DIR="${HOME}/.local/bin"
  APP_DIR="${HOME}/.local/share/applications"
  mkdir -p "$BIN_DIR" "$APP_DIR"
  cp "$PKG_PATH" "${BIN_DIR}/directdesk"
  chmod 0755 "${BIN_DIR}/directdesk"

  cat > "${APP_DIR}/directdesk.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=DirectDesk
Comment=Serverless P2P Remote Desktop
Exec=${BIN_DIR}/directdesk
Categories=Network;RemoteAccess;Utility;
StartupWMClass=DirectDesk
Terminal=false
EOF
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" || true
  fi

  echo ""
  echo "DirectDesk ${TAG_NAME} installed to ${BIN_DIR}/directdesk"
  echo "Run: ${BIN_DIR}/directdesk"
  echo "(If FUSE2 is missing on your distro, run: ${BIN_DIR}/directdesk --appimage-extract-and-run)"
fi
