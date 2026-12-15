#!/bin/sh
set -eu

HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
if [ ! -f "$HERE/dedup_read.wasm" ]; then
  echo "error: dedup_read.wasm not found; run ./build.sh first" >&2
  exit 1
fi

case "$(uname -s)" in
  Darwin) BASE="$HOME/Library/Application Support/ai.sakana.sakanacode/wasm_middleware/dedup-read" ;;
  *)      BASE="${XDG_CONFIG_HOME:-$HOME/.config}/ai.sakana.sakanacode/wasm_middleware/dedup-read" ;;
esac

mkdir -p "$BASE"
cp "$HERE/manifest.toml" "$HERE/dedup_read.wasm" "$BASE/"
echo "Installed @me/dedup-read to: $BASE"
echo "Verify with: sakana module list"
