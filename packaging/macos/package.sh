#!/usr/bin/env bash
set -euo pipefail

if [ ! -w "${TMPDIR:-/tmp}" ]; then
  export TMPDIR=/tmp
fi

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
VERSION="$(grep -m1 '^version' "$ROOT_DIR/Cargo.toml" | cut -d'"' -f2)"
ARCH="$(uname -m)"
case "$ARCH" in
  arm64|aarch64) ARCH_LABEL="arm64" ;;
  x86_64)        ARCH_LABEL="x64" ;;
  *)             ARCH_LABEL="$ARCH" ;;
esac

BIN_PATH="$ROOT_DIR/target/release/mytube"
if [ ! -f "$BIN_PATH" ]; then
  echo "error: release binary not found at $BIN_PATH (run 'cargo build --release' first)" >&2
  exit 1
fi

STAGE_DIR="$ROOT_DIR/target/macos-stage"
DIST_DIR="$ROOT_DIR/dist"
APP_DIR="$STAGE_DIR/MyTube.app"
DMG_STAGING="$STAGE_DIR/dmg"

rm -rf "$STAGE_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$APP_DIR/Contents/Frameworks" "$DIST_DIR"

cp "$BIN_PATH" "$APP_DIR/Contents/MacOS/mytube"
chmod +x "$APP_DIR/Contents/MacOS/mytube"

# Generate AppIcon.icns from assets/logo.svg (fallback to assets/logo.png)
ICONSET_DIR="$STAGE_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"
BASE_PNG="$STAGE_DIR/logo-1024.png"
if command -v qlmanage >/dev/null 2>&1 && [ -f "$ROOT_DIR/assets/logo.svg" ]; then
  qlmanage -t -s 1024 -o "$STAGE_DIR" "$ROOT_DIR/assets/logo.svg" >/dev/null 2>&1 || true
  if [ -f "$STAGE_DIR/logo.svg.png" ]; then
    mv "$STAGE_DIR/logo.svg.png" "$BASE_PNG"
  fi
fi
if [ ! -f "$BASE_PNG" ]; then
  cp "$ROOT_DIR/assets/logo.png" "$BASE_PNG"
fi

for size in 16 32 128 256 512; do
  sips -z "$size" "$size" "$BASE_PNG" --out "$ICONSET_DIR/icon_${size}x${size}.png" >/dev/null
  size2=$((size * 2))
  sips -z "$size2" "$size2" "$BASE_PNG" --out "$ICONSET_DIR/icon_${size}x${size}@2x.png" >/dev/null
done
iconutil -c icns "$ICONSET_DIR" -o "$APP_DIR/Contents/Resources/AppIcon.icns"

# Write Info.plist
cat > "$APP_DIR/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>MyTube</string>
  <key>CFBundleExecutable</key>
  <string>mytube</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.kieenn.mytube</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>MyTube</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.video</string>
  <key>LSMinimumSystemVersion</key>
  <string>13.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
EOF

# Bundle libmpv.2.dylib and its non-system dylib dependencies
BREW_PREFIX="$(brew --prefix 2>/dev/null || echo /opt/homebrew)"
MPV_DYLIB=""
for candidate in \
  "$BREW_PREFIX/lib/libmpv.2.dylib" \
  "/opt/homebrew/lib/libmpv.2.dylib" \
  "/usr/local/lib/libmpv.2.dylib"; do
  if [ -f "$candidate" ]; then
    MPV_DYLIB="$candidate"
    break
  fi
done

if [ -n "$MPV_DYLIB" ]; then
  echo "Bundling libmpv from $MPV_DYLIB..."
  cp -L "$MPV_DYLIB" "$APP_DIR/Contents/Frameworks/libmpv.2.dylib"
  chmod 755 "$APP_DIR/Contents/Frameworks/libmpv.2.dylib"
  install_name_tool -id "@loader_path/libmpv.2.dylib" "$APP_DIR/Contents/Frameworks/libmpv.2.dylib"
  if command -v dylibbundler >/dev/null 2>&1; then
    dylibbundler -of -b \
      -x "$APP_DIR/Contents/Frameworks/libmpv.2.dylib" \
      -d "$APP_DIR/Contents/Frameworks" \
      -p "@loader_path/" \
      -s "$BREW_PREFIX/lib" >/dev/null
    # macOS 15+ dyld rejects dylibs with duplicate LC_RPATH entries
    for dylib in "$APP_DIR/Contents/Frameworks/"*.dylib; do
      [ -f "$dylib" ] || continue
      rpaths="$(otool -l "$dylib" | awk '/cmd LC_RPATH/{f=1;next} f && /path /{print $2; f=0}')"
      if [ -n "$rpaths" ]; then
        dups="$(printf '%s\n' "$rpaths" | sort | uniq -d)"
        if [ -n "$dups" ]; then
          while IFS= read -r rp; do
            [ -n "$rp" ] || continue
            # Delete all copies, then re-add one clean copy
            while otool -l "$dylib" | awk '/cmd LC_RPATH/{f=1;next} f && /path /{print $2; f=0}' | grep -Fxq "$rp"; do
              install_name_tool -delete_rpath "$rp" "$dylib" 2>/dev/null || break
            done
            install_name_tool -add_rpath "$rp" "$dylib" 2>/dev/null || true
          done <<< "$dups"
        fi
      fi
    done
  else
    echo "warning: dylibbundler not found; transitive dylibs were not bundled" >&2
  fi
else
  echo "warning: libmpv.2.dylib not found; users will need 'brew install mpv'" >&2
fi

# Ad-hoc sign all dylibs and the app bundle (required for arm64 macOS)
find "$APP_DIR/Contents/Frameworks" -type f -name '*.dylib' -exec codesign --force --sign - {} \;
codesign --force --deep --sign - "$APP_DIR"

# Create DMG
DMG_NAME="MyTube-${VERSION}-macos-${ARCH_LABEL}.dmg"
DMG_PATH="$DIST_DIR/$DMG_NAME"
rm -rf "$DMG_STAGING" "$DMG_PATH"
mkdir -p "$DMG_STAGING"
cp -R "$APP_DIR" "$DMG_STAGING/"
ln -s /Applications "$DMG_STAGING/Applications"

hdiutil create \
  -volname "MyTube ${VERSION}" \
  -srcfolder "$DMG_STAGING" \
  -ov -format UDZO \
  "$DMG_PATH"

echo "Built: $DMG_PATH"
ls -lh "$DMG_PATH"
