#!/bin/sh
# Install the `livehall` CLI from GitHub Releases.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/Aero123421/livehall/main/install.sh | sh
#
# Optional environment variables:
#   LIVEHALL_VERSION      Release tag to install (e.g. v0.5.1). Defaults to latest.
#   LIVEHALL_INSTALL_DIR  Destination directory. Defaults to "$HOME/.local/bin".

set -eu

REPO="Aero123421/livehall"
BIN_NAME="livehall"

tmp_dir=""
tmp_dest=""

cleanup() {
  if [ -n "$tmp_dest" ] && [ -e "$tmp_dest" ]; then
    rm -f "$tmp_dest"
  fi
  if [ -n "$tmp_dir" ] && [ -d "$tmp_dir" ]; then
    rm -rf "$tmp_dir"
  fi
}

trap 'cleanup' EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

say() {
  printf '%s\n' "$*"
}

warn() {
  printf 'warning: %s\n' "$*" >&2
}

err() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

need_cmd() {
  if ! command -v "$1" >/dev/null 2>&1; then
    err "required command not found: $1"
  fi
}

detect_target() {
  os="$(uname -s)"
  arch="$(uname -m)"

  case "$os" in
    Darwin)
      # Prefer native Apple Silicon binary when running under Rosetta 2.
      if [ "$arch" = "x86_64" ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || printf '0')" = "1" ]; then
        arch="arm64"
      fi
      case "$arch" in
        arm64|aarch64) printf '%s\n' "aarch64-apple-darwin" ;;
        x86_64)        printf '%s\n' "x86_64-apple-darwin" ;;
        *) err "unsupported macOS architecture: $arch" ;;
      esac
      ;;
    Linux)
      if command -v ldd >/dev/null 2>&1 && ldd --version 2>&1 | grep -qi musl; then
        warn "musl libc detected; pre-built Linux binaries target glibc (use 'cargo install' if execution fails)"
      fi
      # The pre-built binaries are built against glibc 2.28.
      glibc="$(getconf GNU_LIBC_VERSION 2>/dev/null | awk '{ print $2 }')" || glibc=""
      case "$glibc" in
        2.[0-9]|2.1[0-9]|2.2[0-7])
          warn "glibc ${glibc} detected; pre-built Linux binaries need glibc 2.28 or newer (use 'cargo install' instead)"
          ;;
      esac
      case "$arch" in
        x86_64|amd64)  printf '%s\n' "x86_64-unknown-linux-gnu" ;;
        aarch64|arm64) printf '%s\n' "aarch64-unknown-linux-gnu" ;;
        *) err "unsupported Linux architecture: $arch" ;;
      esac
      ;;
    *)
      err "unsupported OS: $os (on Windows, use install.ps1)"
      ;;
  esac
}

resolve_version() {
  if [ -n "${LIVEHALL_VERSION:-}" ]; then
    ver="$LIVEHALL_VERSION"
    case "$ver" in
      v*) ;;
      *)  ver="v$ver" ;;
    esac
  else
    # Resolve the latest release tag via redirect (avoids GitHub API rate limits).
    effective_url="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")" \
      || err "failed to resolve latest release version"
    case "$effective_url" in
      */releases/tag/*)
        ver="${effective_url##*/releases/tag/}"
        ver="${ver%%\?*}"
        ver="${ver%%/}"
        ;;
      *)
        err "could not determine latest release tag from: $effective_url"
        ;;
    esac
  fi

  # Guard against malformed versions or path traversal.
  case "$ver" in
    v*[!0-9A-Za-z._-]*|v|""|*".."*)
      err "invalid version tag: $ver"
      ;;
    v?*)
      ;;
    *)
      err "invalid version tag: $ver"
      ;;
  esac

  printf '%s\n' "$ver"
}

verify_sha256() {
  file="$1"
  sums_file="$2"
  archive_name="$3"

  expected="$(awk -v name="$archive_name" '
    { sub(/\r$/, "") }
    $2 == name || $2 == ("*" name) { print tolower($1); exit }
  ' "$sums_file")"

  case "$expected" in
    ""|*[!0-9a-f]*)
      err "valid SHA-256 checksum for ${archive_name} not found in SHA256SUMS.txt"
      ;;
  esac
  if [ "${#expected}" -ne 64 ]; then
    err "malformed SHA-256 checksum for ${archive_name}: ${expected}"
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    actual="$(sha256sum "$file" | awk '{ print tolower($1) }')"
  elif command -v shasum >/dev/null 2>&1; then
    actual="$(shasum -a 256 "$file" | awk '{ print tolower($1) }')"
  elif command -v openssl >/dev/null 2>&1; then
    actual="$(openssl dgst -sha256 "$file" | awk '{ print tolower($NF) }')"
  else
    err "no SHA-256 tool found (need sha256sum, shasum, or openssl)"
  fi

  if [ "$actual" != "$expected" ]; then
    err "checksum mismatch for ${archive_name} (expected ${expected}, got ${actual})"
  fi
}

main() {
  need_cmd curl
  need_cmd tar
  need_cmd awk
  need_cmd mktemp

  if [ -z "${LIVEHALL_INSTALL_DIR:-}" ] && [ -z "${HOME:-}" ]; then
    err "HOME is not set; specify LIVEHALL_INSTALL_DIR explicitly"
  fi

  target="$(detect_target)"
  version="$(resolve_version)"
  install_dir="${LIVEHALL_INSTALL_DIR:-${HOME}/.local/bin}"

  while [ "$install_dir" != "/" ] && [ "${install_dir%/}" != "$install_dir" ]; do
    install_dir="${install_dir%/}"
  done

  archive_base="${BIN_NAME}-${version}-${target}"
  archive_name="${archive_base}.tar.gz"
  base_url="https://github.com/${REPO}/releases/download/${version}"

  tmp_dir="$(mktemp -d)"

  say "Installing ${BIN_NAME} ${version} (${target})..."

  curl -fsSL -o "${tmp_dir}/${archive_name}" "${base_url}/${archive_name}" \
    || err "failed to download ${base_url}/${archive_name}"
  curl -fsSL -o "${tmp_dir}/SHA256SUMS.txt" "${base_url}/SHA256SUMS.txt" \
    || err "failed to download ${base_url}/SHA256SUMS.txt"

  verify_sha256 "${tmp_dir}/${archive_name}" "${tmp_dir}/SHA256SUMS.txt" "${archive_name}"

  tar -xzf "${tmp_dir}/${archive_name}" -C "${tmp_dir}"

  src_bin="${tmp_dir}/${archive_base}/${BIN_NAME}"
  if [ ! -f "$src_bin" ]; then
    err "extracted archive did not contain expected binary: ${archive_base}/${BIN_NAME}"
  fi

  mkdir -p "$install_dir"
  tmp_dest="$(mktemp "${install_dir}/.${BIN_NAME}.XXXXXXXX")"
  cp "$src_bin" "$tmp_dest"
  chmod 755 "$tmp_dest"
  # Older releases also understand --help. Exercise the candidate from
  # the destination filesystem before replacing an installed executable.
  "$tmp_dest" --help </dev/null >/dev/null || err "the downloaded binary cannot run here. Existing installation left unchanged."
  mv -f "$tmp_dest" "${install_dir}/${BIN_NAME}"
  tmp_dest=""

  say "Installed ${BIN_NAME} to ${install_dir}/${BIN_NAME}"

  case ":${PATH:-}:" in
    *":${install_dir}:"*)
      say "Run '${BIN_NAME} help' to get started."
      ;;
    *)
      say ""
      say "NOTE: ${install_dir} is not in your PATH."
      say "Add it to your shell profile, e.g.:"
      say "  export PATH=\"${install_dir}:\$PATH\""
      ;;
  esac
}

main "$@"
