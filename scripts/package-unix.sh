#!/usr/bin/env bash
# Packs the release archives of one Unix target (macOS or Linux) into dist/:
#   livehall-<version>-<target>.tar.gz       the command-line tool
#   liblivehall_c-<version>-<target>.tar.gz  the C library with its header
# These are the names install.sh asks for.
#
# usage: scripts/package-unix.sh <version, e.g. v0.5.1> <target>
# needs: the release build in target/<target>/release/
set -euo pipefail

VERSION="${1:?usage: package-unix.sh <version> <target>}"
TARGET="${2:?usage: package-unix.sh <version> <target>}"
OUT_DIR="target/${TARGET}/release"
mkdir -p dist

# 1. CLI archive
CLI_DIR="livehall-${VERSION}-${TARGET}"
mkdir -p "${CLI_DIR}"
cp "${OUT_DIR}/livehall" "${CLI_DIR}/"
cp LICENSE README.md "${CLI_DIR}/"
tar -czf "dist/${CLI_DIR}.tar.gz" "${CLI_DIR}"

# 2. C/C++ library (SDK) archive
LIB_DIR="liblivehall_c-${VERSION}-${TARGET}"
mkdir -p "${LIB_DIR}/include" "${LIB_DIR}/lib"
cp crates/livehall-ffi/include/livehall.h "${LIB_DIR}/include/"
for f in liblivehall_c.dylib liblivehall_c.so liblivehall_c.a; do
  if [ -f "${OUT_DIR}/${f}" ]; then
    cp "${OUT_DIR}/${f}" "${LIB_DIR}/lib/"
  fi
done
cp LICENSE README.md "${LIB_DIR}/"
tar -czf "dist/${LIB_DIR}.tar.gz" "${LIB_DIR}"

ls -lh dist/
