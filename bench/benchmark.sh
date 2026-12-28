#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-${CARGO_TARGET_DIR:-./target}/release/symedit}"
TARGET_DIR="${2:-src}"
TARGET_FILE="${3:-src/symbols.rs}"
TARGET_SYM="${4:-resolve_symbol}"

if [ ! -x "$BIN" ]; then
  echo "Building release binary..."
  cargo build --release --quiet
fi

measure() {
  python3 "$(dirname "$0")/measure.py" "$@"
}

echo "=== symedit Before/After Benchmark ==="
echo "Metric                             | Latency   | Output Size   | Est. Tokens (~4B/tok)"
echo "-----------------------------------|-----------|---------------|----------------------"

measure "Before: cat all src/*.rs"         cat "$TARGET_DIR"/*.rs
measure "After:  symedit outline src/"     "$BIN" outline "$TARGET_DIR"

measure "Before: cat $TARGET_FILE"         cat "$TARGET_FILE"
measure "Targeted: grep declaration" grep -n -A 12 -F "$TARGET_SYM" "$TARGET_FILE"
measure "After:  symedit read --symbol"    "$BIN" read "$TARGET_FILE" --symbol "$TARGET_SYM"

measure "Type checking: cargo check"       cargo check --quiet --message-format=short
measure "Syntax only: symedit check src/"       "$BIN" check "$TARGET_DIR"
