#!/usr/bin/env bash
set -euo pipefail

OPUS_VER="1.5.2"
OPUS_PREFIX="${OPUS_PREFIX:-/tmp/opus-install}"
SRC_ROOT="/tmp/opus-src-${OPUS_VER}"
TARBALL="/tmp/opus-${OPUS_VER}.tar.gz"

mkdir -p "${OPUS_PREFIX}/lib" /tmp
if [ ! -f "${TARBALL}" ]; then
  curl -fsSL "https://downloads.xiph.org/releases/opus/opus-${OPUS_VER}.tar.gz" -o "${TARBALL}" \
    || curl -fsSL "https://github.com/xiph/opus/releases/download/v${OPUS_VER}/opus-${OPUS_VER}.tar.gz" -o "${TARBALL}"
fi

rm -rf "${SRC_ROOT}"
mkdir -p "${SRC_ROOT}"
tar -xzf "${TARBALL}" -C "${SRC_ROOT}" --strip-components=1

OS_NAME="$(uname -s)"
if [ "${OS_NAME}" = "Darwin" ]; then
  JOBS="$(sysctl -n hw.ncpu)"
  rm -rf /tmp/opus-build-arm64 /tmp/opus-build-x86_64 /tmp/opus-arm64 /tmp/opus-x86_64
  mkdir -p /tmp/opus-build-arm64 /tmp/opus-build-x86_64

  (
    cd /tmp/opus-build-arm64
    CC="clang -arch arm64 -mmacosx-version-min=11.0" CFLAGS="-O3" "${SRC_ROOT}/configure" \
      --host=aarch64-apple-darwin \
      --disable-shared \
      --enable-static \
      --disable-doc \
      --disable-extra-programs \
      --prefix=/tmp/opus-arm64
    make -j"${JOBS}"
    make install
  )

  (
    cd /tmp/opus-build-x86_64
    CC="clang -arch x86_64 -mmacosx-version-min=11.0" CFLAGS="-O3" "${SRC_ROOT}/configure" \
      --host=x86_64-apple-darwin \
      --disable-shared \
      --enable-static \
      --disable-doc \
      --disable-extra-programs \
      --prefix=/tmp/opus-x86_64
    make -j"${JOBS}"
    make install
  )

  lipo -create \
    /tmp/opus-arm64/lib/libopus.a \
    /tmp/opus-x86_64/lib/libopus.a \
    -output "${OPUS_PREFIX}/lib/libopus.a"
  lipo -info "${OPUS_PREFIX}/lib/libopus.a"
else
  JOBS="$(nproc)"
  rm -rf /tmp/opus-build
  mkdir -p /tmp/opus-build
  (
    cd /tmp/opus-build
    CFLAGS="-O3 -fPIC" "${SRC_ROOT}/configure" \
      --disable-shared \
      --enable-static \
      --disable-doc \
      --disable-extra-programs \
      --prefix="${OPUS_PREFIX}"
    make -j"${JOBS}"
    make install
  )
fi

ls -lh "${OPUS_PREFIX}/lib/libopus.a"
