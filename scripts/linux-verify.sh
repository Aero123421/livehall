#!/usr/bin/env bash
# Runs the packed Linux archives on a plain AlmaLinux 8 (glibc 2.28), an image
# other than the one they were built in: the tool prints its version and
# renders a short file, and the C library finds every symbol it needs.
# A release is not published before this has passed (issue #1).
#
# usage: scripts/linux-verify.sh <target> [dist dir] [expected version, e.g. 0.5.1]
# needs: docker; the archives of scripts/package-unix.sh
set -euo pipefail

TARGET="${1:?usage: linux-verify.sh <target> [dist dir] [expected version]}"
DIST="$(cd "${2:-dist}" && pwd)"
EXPECT="${3:-}"
IMAGE="almalinux:8"

cli=("$DIST"/livehall-*-"$TARGET".tar.gz)
lib=("$DIST"/liblivehall_c-*-"$TARGET".tar.gz)
if [ "${#cli[@]}" -ne 1 ] || [ ! -f "${cli[0]}" ]; then
  echo "error: expected exactly one CLI archive for $TARGET in $DIST" >&2
  exit 1
fi
if [ "${#lib[@]}" -ne 1 ] || [ ! -f "${lib[0]}" ]; then
  echo "error: expected exactly one library archive for $TARGET in $DIST" >&2
  exit 1
fi

docker run --rm -v "$DIST":/dist:ro \
  -e CLI="$(basename "${cli[0]}")" -e LIB="$(basename "${lib[0]}")" -e EXPECT="$EXPECT" \
  "$IMAGE" bash -euo pipefail -c '
  echo "baseline: $(cat /etc/redhat-release 2>/dev/null || echo unknown), $(ldd --version | head -n 1)"
  cd "$(mktemp -d)"

  tar -xzf "/dist/$CLI"
  bin="$PWD/${CLI%.tar.gz}/livehall"
  version="$("$bin" --version)"
  echo "$version"
  if [ -n "$EXPECT" ] && [ "$version" != "livehall $EXPECT" ]; then
    echo "error: expected \"livehall $EXPECT\"" >&2
    exit 1
  fi
  "$bin" demo-signal dry.wav --seconds 2
  "$bin" render dry.wav wet.wav --preset club --bits 16
  test -s wet.wav

  tar -xzf "/dist/$LIB"
  so="$PWD/${LIB%.tar.gz}/lib/liblivehall_c.so"
  out="$(ldd -r "$so" 2>&1)" || true
  echo "$out"
  if echo "$out" | grep -Eq "not found|undefined symbol"; then
    echo "error: the C library does not resolve on this system" >&2
    exit 1
  fi
  echo "baseline check passed: $CLI, $LIB"
'
