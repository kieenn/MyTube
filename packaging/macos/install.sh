#!/usr/bin/env bash
set -euo pipefail

REPO="kieenn/MyTube"
ARCH="$(uname -m)"
if [ "$ARCH" != "arm64" ] && [ "$ARCH" != "aarch64" ]; then
  echo "error: MyTube macOS builds currently target Apple Silicon (arm64)." >&2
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

echo "Fetching latest MyTube release info..."
DMG_URL="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
  | grep -oE 'https://[^"]+macos-arm64\.dmg' | head -n1)"

if [ -z "$DMG_URL" ]; then
  echo "error: could not find macos-arm64.dmg in latest release" >&2
  exit 1
fi

echo "Downloading $(basename "$DMG_URL")..."
curl -fL --progress-bar "$DMG_URL" -o "$TMP_DIR/MyTube.dmg"

echo "Installing MyTube.app to /Applications..."
mkdir -p "$TMP_DIR/mnt"
hdiutil attach "$TMP_DIR/MyTube.dmg" -nobrowse -readonly -mountpoint "$TMP_DIR/mnt" -quiet
rm -rf /Applications/MyTube.app
cp -R "$TMP_DIR/mnt/MyTube.app" /Applications/MyTube.app
xattr -cr /Applications/MyTube.app 2>/dev/null || true

echo "MyTube installed! Opening MyTube..."
open /Applications/MyTube.app
