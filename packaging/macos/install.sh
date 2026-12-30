#!/usr/bin/env bash
set -euo pipefail

REPO="kieenn/NetTube"
ARCH="$(uname -m)"
if [ "$ARCH" != "arm64" ] && [ "$ARCH" != "aarch64" ]; then
  echo "error: NetTube macOS builds currently target Apple Silicon (arm64)." >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
  if [ -d "$TMP_DIR/mnt" ]; then
    hdiutil detach "$TMP_DIR/mnt" -quiet 2>/dev/null || true
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT

echo "Fetching latest NetTube release info..."
DMG_URL="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
  | grep -oE 'https://[^"]+NetTube[^"]+macos-arm64\.dmg' | head -n1)"

if [ -z "$DMG_URL" ]; then
  echo "error: could not find NetTube macos-arm64.dmg in latest release" >&2
  exit 1
fi

echo "Downloading $(basename "$DMG_URL")..."
curl -fL --progress-bar "$DMG_URL" -o "$TMP_DIR/NetTube.dmg"

echo "Installing NetTube.app to /Applications..."
mkdir -p "$TMP_DIR/mnt"
hdiutil attach "$TMP_DIR/NetTube.dmg" -nobrowse -readonly -mountpoint "$TMP_DIR/mnt" -quiet
rm -rf /Applications/NetTube.app
cp -R "$TMP_DIR/mnt/NetTube.app" /Applications/NetTube.app
xattr -cr /Applications/NetTube.app 2>/dev/null || true

echo "NetTube installed! Opening NetTube..."
open /Applications/NetTube.app
