#!/bin/sh
# Install esp32sim from GitHub releases:  curl -fsSL .../install.sh | sh
# Options: --version X.Y.Z | --bin-dir DIR | --check
# Mirrors release.yml asset naming: esp32sim-<version>-<platform>.tar.gz
# with a top-level esp32sim-<version>-<platform>/ directory of binaries.
set -eu

REPO=danish9661/esp32-emu
VERSION=""
BIN_DIR="$HOME/.local/bin"
CHECK=0

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION=$2; shift 2 ;;
    --bin-dir) BIN_DIR=$2; shift 2 ;;
    --check) CHECK=1; shift ;;
    -h|--help) echo "usage: install.sh [--version X.Y.Z] [--bin-dir DIR] [--check]"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux) os_key=linux ;;
  Darwin) os_key=macos ;;
  *) echo "unsupported OS: $os (use a release tarball from github.com/$REPO/releases)" >&2; exit 1 ;;
esac
case "$arch" in
  x86_64|amd64) arch_key=x86_64 ;;
  arm64|aarch64) arch_key=$([ "$os_key" = macos ] && echo aarch64 || echo arm64) ;;
  *) echo "unsupported arch: $arch" >&2; exit 1 ;;
esac
PLATFORM="${os_key}-${arch_key}"

if [ -z "$VERSION" ]; then
  VERSION=$(curl -fsSL "https://api.github.com/repos/$REPO/releases/latest" \
    | sed -n 's/.*"tag_name": *"v\([^"]*\)".*/\1/p' | head -1)
fi
[ -n "$VERSION" ] || { echo "could not resolve latest release version" >&2; exit 1; }
VERSION=${VERSION#v}

ASSET="esp32sim-${VERSION}-${PLATFORM}.tar.gz"
URL="https://github.com/${REPO}/releases/download/v${VERSION}/${ASSET}"
echo "esp32sim ${VERSION} (${PLATFORM})"
echo "  $URL"

if [ "$CHECK" = 1 ]; then exit 0; fi

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
curl -fsSL --retry 3 -o "$TMP/$ASSET" "$URL"

# Verify against the release SHA256SUMS when available (non-fatal if absent).
if curl -fsSL --retry 3 -o "$TMP/SHA256SUMS" "https://github.com/${REPO}/releases/download/v${VERSION}/SHA256SUMS" 2>/dev/null; then
  if command -v sha256sum >/dev/null 2>&1; then
    (cd "$TMP" && grep " $ASSET\$" SHA256SUMS | sha256sum -c - >/dev/null) && echo "checksum OK" || { echo "checksum FAILED" >&2; exit 1; }
  elif command -v shasum >/dev/null 2>&1; then
    (cd "$TMP" && grep " $ASSET\$" SHA256SUMS | shasum -a 256 -c - >/dev/null) && echo "checksum OK" || { echo "checksum FAILED" >&2; exit 1; }
  fi
fi

tar -xzf "$TMP/$ASSET" -C "$TMP"
SRC=$(find "$TMP" -maxdepth 1 -type d -name "esp32sim-${VERSION}-${PLATFORM}" | head -1)
[ -n "$SRC" ] || SRC="$TMP"
mkdir -p "$BIN_DIR"
n=0
for f in "$SRC"/esp32sim*; do
  [ -f "$f" ] || continue
  case "$(basename "$f")" in *.tar.gz|*.txt) continue ;; esac
  cp "$f" "$BIN_DIR/$(basename "$f")"
  chmod +x "$BIN_DIR/$(basename "$f")"
  n=$((n + 1))
done
[ "$n" -gt 0 ] || { echo "no esp32sim binaries found in $ASSET" >&2; exit 1; }
echo "installed $n binaries into $BIN_DIR"
case ":$PATH:" in *":$BIN_DIR:"*) ;; *) echo "note: add $BIN_DIR to your PATH" ;; esac
