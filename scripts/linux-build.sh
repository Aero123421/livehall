#!/usr/bin/env bash
# Builds the Linux release binaries (command-line tool and C library) inside
# the manylinux_2_28 image, so that they run on every distribution with glibc
# 2.28 or newer, and then checks what they ask for.
#
# The glibc of the build machine must not decide this. The x86_64 binary of
# v0.5.0 was built directly on the CI runner and needed glibc 2.43: it did not
# start on Debian 13 (issue #1).
#
# usage: scripts/linux-build.sh <x86_64-unknown-linux-gnu | aarch64-unknown-linux-gnu>
# needs: docker, objdump; a machine of the target's own architecture.
# leaves: target/<target>/release/{livehall, liblivehall_c.so, liblivehall_c.a}
set -euo pipefail

TARGET="${1:?usage: linux-build.sh <target>}"
# Oldest glibc the binaries may ask for (that of the build image).
FLOOR="${LIVEHALL_GLIBC_FLOOR:-2.28}"

case "$TARGET" in
  x86_64-unknown-linux-gnu)  ARCH=x86_64 ;;
  aarch64-unknown-linux-gnu) ARCH=aarch64 ;;
  *) echo "error: unsupported target: $TARGET" >&2; exit 2 ;;
esac
if [ "$(uname -m)" != "$ARCH" ]; then
  echo "error: this machine is $(uname -m); build $TARGET on a $ARCH machine" >&2
  exit 2
fi
IMAGE="quay.io/pypa/manylinux_2_28_${ARCH}"

docker run --rm -v "$PWD":/work -w /work -e TARGET="$TARGET" "$IMAGE" bash -euo pipefail -c '
  echo "build image: $(cat /etc/redhat-release 2>/dev/null || echo unknown), $(ldd --version | head -n 1)"
  curl --proto "=https" --tlsv1.2 -sSf https://sh.rustup.rs \
    | sh -s -- -y --profile minimal --default-toolchain stable
  . "$HOME/.cargo/env"
  rustc --version
  cargo build --release --locked --target "$TARGET" -p livehall-cli -p livehall-ffi
'

# What the binaries ask of the system they run on.
OUT="target/${TARGET}/release"
status=0
for f in "$OUT/livehall" "$OUT/liblivehall_c.so"; do
  if [ ! -f "$f" ]; then
    echo "error: not built: $f" >&2
    exit 1
  fi
  need="$(objdump -T "$f" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/^GLIBC_//' | sort -uV | tail -n 1)"
  if [ -z "$need" ]; then
    echo "error: no glibc symbol versions found in $f" >&2
    exit 1
  fi
  if [ "$(printf '%s\n%s\n' "$need" "$FLOOR" | sort -V | tail -n 1)" != "$FLOOR" ]; then
    echo "error: $f needs glibc $need, newer than the supported $FLOOR:" >&2
    objdump -T "$f" | grep "GLIBC_${need}" >&2 || true
    status=1
  else
    echo "$f: needs glibc $need (supported from $FLOOR)"
  fi
done
exit "$status"
