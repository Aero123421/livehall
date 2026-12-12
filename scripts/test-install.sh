#!/bin/sh
# Offline Linux installer regression. Only the download is stubbed.
set -eu
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
export LIVEHALL_VERSION=v0.5.1 LIVEHALL_INSTALL_DIR="$root/bin dir"
export FIXTURES="$root/downloads"
export PATH="$root:$PATH"
base="livehall-$LIVEHALL_VERSION-$(uname -m)-unknown-linux-gnu"
mkdir -p "$LIVEHALL_INSTALL_DIR" "$FIXTURES/$base"
cat > "$root/curl" <<'CURL'
#!/bin/sh
set -eu
test "$2" = -o
cp "$FIXTURES/${4##*/}" "$3"
CURL
bin="$LIVEHALL_INSTALL_DIR/livehall"
printf '#!/bin/sh\necho original\n' > "$bin"
chmod +x "$root/curl" "$bin"
before=$(sha256sum "$bin")
candidate="$FIXTURES/$base/livehall"
package_release() {
  (cd "$FIXTURES" && tar -czf "$base.tar.gz" "$base" && sha256sum "$base.tar.gz" > SHA256SUMS.txt)
}
printf '#!/bin/sh\nexit 1\n' > "$candidate"
package_release
if sh install.sh >"$root/log" 2>&1; then
  echo "installed a binary that cannot run" >&2
  exit 1
fi
grep -q "cannot run here" "$root/log"
test "$before" = "$(sha256sum "$bin")"
test "$("$bin")" = original
printf '#!/bin/sh\ntest "$1" = --help || exit 1\necho new\n' > "$candidate"
package_release
sh install.sh
test "$("$bin" --help)" = new
test "$(ls -A "$LIVEHALL_INSTALL_DIR")" = livehall
