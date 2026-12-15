#!/bin/sh
set -eu

export PATH="$HOME/.cargo/bin:$PATH"
HERE="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
CARGO_HOME_DIR="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME_DIR="${RUSTUP_HOME:-$HOME/.rustup}"

mkdir -p "$HERE/.cargo"
cat > "$HERE/.cargo/config.toml" <<TOML
[build]
rustflags = [
  "--remap-path-prefix=$CARGO_HOME_DIR=/cargo",
  "--remap-path-prefix=$RUSTUP_HOME_DIR=/rustup",
  "--remap-path-prefix=$HERE=/src",
  "--remap-path-prefix=$HOME=/home",
]
TOML
trap 'rm -rf "$HERE/.cargo"' EXIT HUP INT TERM

(cd "$HERE" && cargo component build --release --offline)
BUILT="$HERE/target/wasm32-wasip1/release/dedup_read.wasm"
if [ ! -f "$BUILT" ]; then
  echo "error: expected Wasm component not found: $BUILT" >&2
  exit 1
fi
if command -v strings >/dev/null 2>&1 && strings -a "$BUILT" | grep -F "$HOME" >/dev/null 2>&1; then
  echo "error: local home path leaked into Wasm component" >&2
  exit 1
fi
cp "$BUILT" "$HERE/dedup_read.wasm"
(cd "$HERE" && shasum -a 256 manifest.toml dedup_read.wasm > SHA256SUMS)
echo "Built clean component: $HERE/dedup_read.wasm ($(wc -c < "$HERE/dedup_read.wasm" | tr -d ' ') bytes)"
