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

# Generate crisp, centered 1024x1024 macOS AppIcon.icns using CoreGraphics
ICONSET_DIR="$STAGE_DIR/AppIcon.iconset"
mkdir -p "$ICONSET_DIR"
BASE_PNG="$STAGE_DIR/logo-1024.png"

swift - "$BASE_PNG" <<'SWIFT'
import AppKit

let outPath = CommandLine.arguments[1]
let size = 1024
let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: size,
    pixelsHigh: size,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
)!
rep.size = NSSize(width: size, height: size)

NSGraphicsContext.saveGraphicsState()
NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
let ctx = NSGraphicsContext.current!.cgContext

// Clear background
ctx.clear(CGRect(x: 0, y: 0, width: size, height: size))

// macOS squircle background (824x824 centered in 1024x1024)
let cardRect = CGRect(x: 100, y: 100, width: 824, height: 824)
let cardPath = NSBezierPath(roundedRect: cardRect, xRadius: 185, yRadius: 185)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -14), blur: 28, color: NSColor(white: 0, alpha: 0.22).cgColor)
NSColor.white.setFill()
cardPath.fill()
ctx.restoreGState()

// Subtle light gradient inside the squircle
ctx.saveGState()
cardPath.addClip()
let bgGrad = NSGradient(
    starting: NSColor(srgbRed: 1.0, green: 1.0, blue: 1.0, alpha: 1.0),
    ending: NSColor(srgbRed: 0.93, green: 0.93, blue: 0.95, alpha: 1.0)
)!
bgGrad.draw(in: cardRect, angle: -90)
ctx.restoreGState()

// Centered MyTube red rounded badge (600x430 centered at 512,512)
let badgeW: CGFloat = 600
let badgeH: CGFloat = 430
let badgeRect = CGRect(
    x: (CGFloat(size) - badgeW) / 2.0,
    y: (CGFloat(size) - badgeH) / 2.0,
    width: badgeW,
    height: badgeH
)
let badgePath = NSBezierPath(roundedRect: badgeRect, xRadius: 122, yRadius: 122)
ctx.saveGState()
badgePath.addClip()
let redGrad = NSGradient(
    starting: NSColor(srgbRed: 1.0, green: 0.118, blue: 0.259, alpha: 1.0),
    ending: NSColor(srgbRed: 0.898, green: 0.0, blue: 0.153, alpha: 1.0)
)!
redGrad.draw(in: badgeRect, angle: -45)
ctx.restoreGState()

// Centered white play triangle (optically centered slightly right inside badge)
let tri = NSBezierPath()
let cx = CGFloat(size) / 2.0 + 14.0
let cy = CGFloat(size) / 2.0
let triH: CGFloat = 176.0
let triW: CGFloat = 152.0
let r: CGFloat = 14.0

let p1 = CGPoint(x: cx - triW * 0.5, y: cy + triH * 0.5)
let p2 = CGPoint(x: cx - triW * 0.5, y: cy - triH * 0.5)
let p3 = CGPoint(x: cx + triW * 0.5, y: cy)

func lerp(_ a: CGPoint, _ b: CGPoint, _ d: CGFloat) -> CGPoint {
    let dx = b.x - a.x, dy = b.y - a.y
    let len = hypot(dx, dy)
    return CGPoint(x: a.x + dx / len * d, y: a.y + dy / len * d)
}

tri.move(to: lerp(p1, p2, r))
tri.line(to: lerp(p2, p1, r))
tri.curve(to: lerp(p2, p3, r), controlPoint1: p2, controlPoint2: p2)
tri.line(to: lerp(p3, p2, r))
tri.curve(to: lerp(p3, p1, r), controlPoint1: p3, controlPoint2: p3)
tri.line(to: lerp(p1, p3, r))
tri.curve(to: lerp(p1, p2, r), controlPoint1: p1, controlPoint2: p1)
tri.close()

NSColor.white.setFill()
tri.fill()

NSGraphicsContext.restoreGraphicsState()

let pngData = rep.representation(using: .png, properties: [:])!
try! pngData.write(to: URL(fileURLWithPath: outPath))
SWIFT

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
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
EOF

# Bundle libmpv.2.dylib and its non-system dylib dependencies
PREBUILT_MPV_DIR="$ROOT_DIR/third_party/mpv/macos-${ARCH_LABEL}"
if [ -f "$PREBUILT_MPV_DIR/libmpv.2.dylib" ]; then
  echo "Bundling prebuilt macOS 11+ libmpv from $PREBUILT_MPV_DIR..."
  cp -L "$PREBUILT_MPV_DIR/"*.dylib "$APP_DIR/Contents/Frameworks/"
  chmod 755 "$APP_DIR/Contents/Frameworks/"*.dylib
  # Ensure both mytube and libmpv resolve @rpath inside Contents/Frameworks without duplicates
  if ! otool -l "$APP_DIR/Contents/MacOS/mytube" | awk '/cmd LC_RPATH/{f=1;next} f && /path /{print $2; f=0}' | grep -Fxq "@executable_path/../Frameworks"; then
    install_name_tool -add_rpath "@executable_path/../Frameworks" "$APP_DIR/Contents/MacOS/mytube"
  fi
  if ! otool -l "$APP_DIR/Contents/Frameworks/libmpv.2.dylib" | awk '/cmd LC_RPATH/{f=1;next} f && /path /{print $2; f=0}' | grep -Fxq "@loader_path"; then
    install_name_tool -add_rpath "@loader_path" "$APP_DIR/Contents/Frameworks/libmpv.2.dylib"
  fi
else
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

# Create macOS Installer (.pkg) with postinstall script that clears quarantine
PKG_NAME="MyTube-${VERSION}-macos-${ARCH_LABEL}.pkg"
PKG_PATH="$DIST_DIR/$PKG_NAME"
PKG_ROOT="$STAGE_DIR/pkg-root"
PKG_SCRIPTS="$STAGE_DIR/pkg-scripts"
COMPONENT_PKG="$STAGE_DIR/MyTube-component.pkg"

rm -rf "$PKG_ROOT" "$PKG_SCRIPTS" "$COMPONENT_PKG" "$PKG_PATH"
mkdir -p "$PKG_ROOT/Applications" "$PKG_SCRIPTS"
cp -R "$APP_DIR" "$PKG_ROOT/Applications/"

cat > "$PKG_SCRIPTS/postinstall" <<'POSTINSTALL'
#!/bin/sh
xattr -cr "/Applications/MyTube.app" 2>/dev/null || true
exit 0
POSTINSTALL
chmod +x "$PKG_SCRIPTS/postinstall"

pkgbuild \
  --root "$PKG_ROOT" \
  --identifier "com.kieenn.mytube" \
  --version "$VERSION" \
  --scripts "$PKG_SCRIPTS" \
  --install-location "/" \
  "$COMPONENT_PKG"

productbuild \
  --package "$COMPONENT_PKG" \
  "$PKG_PATH"

echo "Built: $DMG_PATH"
echo "Built: $PKG_PATH"
ls -lh "$DMG_PATH" "$PKG_PATH"
