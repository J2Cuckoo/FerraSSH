#!/usr/bin/env bash
set -euo pipefail

ROOT="${1:-$(cd "$(dirname "$0")/../.." && pwd)}"
BIN="${2:-$ROOT/target/release/ferrassh}"
UPDATE_BASE="${UPDATE_BASE:-http://39.97.184.134:9000/updates/ferrassh/mac/}"

VERSION=$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "$ROOT/Cargo.toml")
[ -n "$VERSION" ] || { echo "Failed to read version from Cargo.toml" >&2; exit 1; }
[ -f "$BIN" ] || { echo "Binary not found: $BIN (run cargo build --release -p ferrassh first)" >&2; exit 1; }

ARCH_RAW=$(uname -m)
case "$ARCH_RAW" in
  arm64|aarch64) ARCH="arm64" ;;
  x86_64|amd64) ARCH="x64" ;;
  *) ARCH="$ARCH_RAW" ;;
esac

OUT_DIR="$ROOT/dist/mac"
STAGE_DIR="$OUT_DIR/.stage"
APP_DIR="$STAGE_DIR/FerraSSH.app"

rm -rf "$OUT_DIR"
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"

cp "$BIN" "$APP_DIR/Contents/MacOS/ferrassh"
chmod +x "$APP_DIR/Contents/MacOS/ferrassh"
sed "s/<string>0\.[0-9.]*<\/string>/<string>$VERSION<\/string>/g" "$ROOT/packaging/macos/Info.plist" > "$APP_DIR/Contents/Info.plist"

if [ -f "$ROOT/crates/ferrassh/icons/128x128.png" ] && command -v iconutil >/dev/null 2>&1 && command -v sips >/dev/null 2>&1; then
  ICONSET="$STAGE_DIR/AppIcon.iconset"
  mkdir -p "$ICONSET"
  SRC_PNG="$ROOT/crates/ferrassh/icons/128x128.png"
  for sz in 16 32 64 128; do
    sips -z "$sz" "$sz" "$SRC_PNG" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
  done
  cp "$ICONSET/icon_32x32.png" "$ICONSET/icon_16x16@2x.png"
  cp "$ICONSET/icon_64x64.png" "$ICONSET/icon_32x32@2x.png"
  cp "$ICONSET/icon_128x128.png" "$ICONSET/icon_64x64@2x.png"
  iconutil -c icns "$ICONSET" -o "$APP_DIR/Contents/Resources/AppIcon.icns"
  rm -rf "$ICONSET"
fi

if command -v hdiutil >/dev/null 2>&1; then
  PKG_NAME="FerraSSH-$VERSION-macos-$ARCH.dmg"
  PKG_PATH="$OUT_DIR/$PKG_NAME"
  ln -s /Applications "$STAGE_DIR/Applications"
  hdiutil create -volname "FerraSSH" -srcfolder "$STAGE_DIR" -ov -format UDZO "$PKG_PATH" >/dev/null
else
  PKG_NAME="FerraSSH-$VERSION-macos-$ARCH.tar.gz"
  PKG_PATH="$OUT_DIR/$PKG_NAME"
  tar -C "$STAGE_DIR" -czf "$PKG_PATH" "FerraSSH.app"
fi
rm -rf "$STAGE_DIR"

SHA256=$(shasum -a 256 "$PKG_PATH" | awk '{print tolower($1)}')
SIZE=$(wc -c < "$PKG_PATH" | tr -d ' ')
PUBLISHED_AT=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
BASE_URL="${UPDATE_BASE%/}/"
DOWNLOAD_URL="${BASE_URL}${PKG_NAME}"
NOTES_FILE="$ROOT/scripts/update-notes.txt"

python3 - "$OUT_DIR/latest.json" "$VERSION" "$ARCH" "$PKG_NAME" "$DOWNLOAD_URL" "$SHA256" "$SIZE" "$PUBLISHED_AT" "$NOTES_FILE" <<'PY'
import json, os, sys
out, ver, arch, fname, url, sha, size, pub, notes_path = sys.argv[1:]
notes = open(notes_path, encoding="utf-8").read().strip() if os.path.isfile(notes_path) else f"FerraSSH {ver}"
data = {
    "version": ver,
    "tag": f"v{ver}",
    "platform": "mac",
    "arch": arch,
    "file": fname,
    "url": url,
    "sha256": sha,
    "size": int(size),
    "publishedAt": pub,
    "notes": notes,
    "mac": {
        "file": fname,
        "url": url,
        "sha256": sha,
        "size": int(size),
    },
}
with open(out, "w", encoding="utf-8") as f:
    json.dump(data, f, ensure_ascii=False, indent=2)
    f.write("\n")
PY

echo "installer=$PKG_PATH"
echo "manifest=$OUT_DIR/latest.json"
echo "sha256=$SHA256"
