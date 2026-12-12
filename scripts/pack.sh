#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET="${1:-auto}"

if [ "$TARGET" = "auto" ]; then
  case "$(uname -s)" in
    Darwin) TARGET="mac" ;;
    Linux) TARGET="linux" ;;
    *) echo "Unsupported OS for pack.sh (use scripts/pack.ps1 on Windows)" >&2; exit 1 ;;
  esac
fi

cd "$ROOT"
cargo build --release -p ferrassh

case "$TARGET" in
  linux)
    bash "$ROOT/packaging/linux/build-package.sh" "$ROOT" "$ROOT/target/release/ferrassh"
    ;;
  mac|macos)
    bash "$ROOT/packaging/macos/build-package.sh" "$ROOT" "$ROOT/target/release/ferrassh"
    ;;
  *)
    echo "Usage: $0 [auto|linux|mac]" >&2
    exit 1
    ;;
esac
