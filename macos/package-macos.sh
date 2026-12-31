#!/usr/bin/env bash
set -euo pipefail

VERSION="$1"
ARM64_BIN="$2"
X64_BIN="$3"
ICON_ICO="$4"
OUT_DIR="$5"

APP_NAME="Wi-Fi Switcheroo.app"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

APP_DIR="$STAGE/$APP_NAME"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources" "$OUT_DIR"

# Combine Apple Silicon + Intel binaries into a single Universal Mach-O executable.
lipo -create "$ARM64_BIN" "$X64_BIN" -output "$APP_DIR/Contents/MacOS/wifi-switcheroo"
chmod +x "$APP_DIR/Contents/MacOS/wifi-switcheroo"

# Render Info.plist with the workspace version.
sed "s/__VERSION__/${VERSION}/g" macos/Info.plist.in > "$APP_DIR/Contents/Info.plist"

# Convert the shared Windows .ico asset into a macOS .icns iconset.
ICONSET="$STAGE/AppIcon.iconset"
BASE_PNG="$STAGE/base.png"
mkdir -p "$ICONSET"
if sips -s format png "$ICON_ICO" --out "$BASE_PNG" >/dev/null 2>&1; then
  for sz in 16 32 128 256 512; do
    sips -z "$sz" "$sz" "$BASE_PNG" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
    sz2=$((sz * 2))
    sips -z "$sz2" "$sz2" "$BASE_PNG" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
fi

# Ad-hoc sign so Apple Silicon macOS accepts the Universal Mach-O bundle.
codesign --force --deep --sign - "$APP_DIR"

# 1. Zip bundle (easy to share over chat/WhatsApp while preserving macOS metadata).
ZIP_NAME="wifi-switcheroo-macos-universal.zip"
ditto -c -k --sequesterRsrc --keepParent "$APP_DIR" "$OUT_DIR/$ZIP_NAME"

# 2. Drag-to-Applications DMG installer.
DMG_NAME="wifi-switcheroo-macos-universal.dmg"
DMG_STAGE="$STAGE/dmg"
mkdir -p "$DMG_STAGE"
cp -R "$APP_DIR" "$DMG_STAGE/"
ln -s /Applications "$DMG_STAGE/Applications"
hdiutil create -volname "Wi-Fi Switcheroo" -srcfolder "$DMG_STAGE" -ov -format UDZO "$OUT_DIR/$DMG_NAME"

# SHA-256 checksums matching Windows release format.
(
  cd "$OUT_DIR"
  shasum -a 256 "$ZIP_NAME" > "${ZIP_NAME}.sha256"
  shasum -a 256 "$DMG_NAME" > "${DMG_NAME}.sha256"
  cat "${ZIP_NAME}.sha256" "${DMG_NAME}.sha256"
)
