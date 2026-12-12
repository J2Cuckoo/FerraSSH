#!/usr/bin/env bash
set -euo pipefail

ROOT="${1:-$(cd "$(dirname "$0")/../.." && pwd)}"
BIN="${2:-$ROOT/target/release/ferrassh}"
UPDATE_BASE="${UPDATE_BASE:-http://39.97.184.134:9000/updates/ferrassh/linux/}"

VERSION=$(awk -F'"' '/^version[[:space:]]*=/{print $2; exit}' "$ROOT/Cargo.toml")
[ -n "$VERSION" ] || { echo "Failed to read version from Cargo.toml" >&2; exit 1; }
[ -f "$BIN" ] || { echo "Binary not found: $BIN (run cargo build --release -p ferrassh first)" >&2; exit 1; }

ARCH_RAW=$(uname -m)
case "$ARCH_RAW" in
  x86_64|amd64) ARCH="x64" ;;
  aarch64|arm64) ARCH="arm64" ;;
  *) ARCH="$ARCH_RAW" ;;
esac

OUT_DIR="$ROOT/dist/linux"
STAGE_DIR="$OUT_DIR/.stage/FerraSSH-$VERSION-linux-$ARCH"
PKG_NAME="FerraSSH-$VERSION-linux-$ARCH.tar.gz"
PKG_PATH="$OUT_DIR/$PKG_NAME"

rm -rf "$OUT_DIR"
mkdir -p "$STAGE_DIR"

cp "$BIN" "$STAGE_DIR/ferrassh"
chmod +x "$STAGE_DIR/ferrassh"
if [ -f "$ROOT/crates/ferrassh/icons/128x128.png" ]; then
  cp "$ROOT/crates/ferrassh/icons/128x128.png" "$STAGE_DIR/ferrassh.png"
fi

cat > "$STAGE_DIR/ferrassh.desktop" <<EOF
[Desktop Entry]
Name=FerraSSH
Comment=Pure Rust Native SSH / SFTP Client
Exec=/usr/local/bin/ferrassh
Icon=/usr/local/share/icons/hicolor/128x128/apps/ferrassh.png
Terminal=false
Type=Application
Categories=Network;Utility;System;
StartupWMClass=com.ferra.ssh
EOF

cat > "$STAGE_DIR/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "$0")" && pwd)"
install -Dm755 "$DIR/ferrassh" /usr/local/bin/ferrassh
if [ -f "$DIR/ferrassh.png" ]; then
  install -Dm644 "$DIR/ferrassh.png" /usr/local/share/icons/hicolor/128x128/apps/ferrassh.png
fi
install -Dm644 "$DIR/ferrassh.desktop" /usr/local/share/applications/ferrassh.desktop
echo "Installed FerraSSH to /usr/local/bin/ferrassh"
EOF
chmod +x "$STAGE_DIR/install.sh"

tar -C "$OUT_DIR/.stage" -czf "$PKG_PATH" "FerraSSH-$VERSION-linux-$ARCH"
rm -rf "$OUT_DIR/.stage"

SHA256=$(sha256sum "$PKG_PATH" | awk '{print tolower($1)}')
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
    "platform": "linux",
    "arch": arch,
    "file": fname,
    "url": url,
    "sha256": sha,
    "size": int(size),
    "publishedAt": pub,
    "notes": notes,
    "linux": {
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
