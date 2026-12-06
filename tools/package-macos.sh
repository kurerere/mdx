#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "Usage: $0 <binary_path> <version> <tag> <matrix_id> <out_dir>" >&2
  exit 1
fi

BINARY_PATH="$1"
VERSION="$2"
TAG="$3"
MATRIX_ID="$4"
OUT_DIR="$5"

if [ ! -f "$BINARY_PATH" ]; then
  echo "Binary not found: $BINARY_PATH" >&2
  exit 1
fi

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLIST_TEMPLATE="$REPO_ROOT/assets/macos/Info.plist.in"
ICON_PNG="$REPO_ROOT/assets/icon-light.png"

mkdir -p "$OUT_DIR"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

APP="$WORK/mdx.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"

cp "$BINARY_PATH" "$APP/Contents/MacOS/mdx"
chmod 755 "$APP/Contents/MacOS/mdx"

ESCAPED_VERSION="${VERSION//&/\\&}"
sed "s/__VERSION__/${ESCAPED_VERSION}/g" "$PLIST_TEMPLATE" > "$APP/Contents/Info.plist"

ICONSET="$WORK/mdx.iconset"
mkdir -p "$ICONSET"
sips -z 16 16     "$ICON_PNG" --out "$ICONSET/icon_16x16.png" >/dev/null
sips -z 32 32     "$ICON_PNG" --out "$ICONSET/icon_16x16@2x.png" >/dev/null
sips -z 32 32     "$ICON_PNG" --out "$ICONSET/icon_32x32.png" >/dev/null
sips -z 64 64     "$ICON_PNG" --out "$ICONSET/icon_32x32@2x.png" >/dev/null
sips -z 128 128   "$ICON_PNG" --out "$ICONSET/icon_128x128.png" >/dev/null
sips -z 256 256   "$ICON_PNG" --out "$ICONSET/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "$ICON_PNG" --out "$ICONSET/icon_256x256.png" >/dev/null
sips -z 512 512   "$ICON_PNG" --out "$ICONSET/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "$ICON_PNG" --out "$ICONSET/icon_512x512.png" >/dev/null
sips -z 1024 1024 "$ICON_PNG" --out "$ICONSET/icon_512x512@2x.png" >/dev/null
iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/mdx.icns"

codesign --force --deep --sign - "$APP"

TAR_OUT="$OUT_DIR/mdx-${TAG}-${MATRIX_ID}.tar.gz"
tar -C "$WORK" -czf "$TAR_OUT" mdx.app

DMG_ROOT="$WORK/dmg-root"
mkdir -p "$DMG_ROOT"
ditto "$APP" "$DMG_ROOT/mdx.app"
ln -s /Applications "$DMG_ROOT/Applications"

DMG_OUT="$OUT_DIR/mdx-${TAG}-${MATRIX_ID}.dmg"
rm -f "$DMG_OUT"
hdiutil create -volname "mdx" -srcfolder "$DMG_ROOT" -ov -format UDZO "$DMG_OUT" >/dev/null

echo "Created $TAR_OUT and $DMG_OUT"
