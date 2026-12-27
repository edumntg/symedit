#!/usr/bin/env bash
set -euo pipefail

BIN="${1:-./target/release/symedit}"
TARGET_DIR="${2:-src}"
TARGET_FILE="${3:-src/symbols.rs}"
TARGET_SYM="${4:-resolve_symbol}"

if [ ! -x "$BIN" ]; then
  echo "Building release binary..."
  cargo build --release --quiet
fi

measure() {
  local label="$1"
  shift
  local start end elapsed_ms bytes tokens
  start=$(date +%s%3N)
  local out
  out=$("$@" 2>&1 || true)
  end=$(date +%s%3N)
  elapsed_ms=$((end - start))
  bytes=${#out}
  tokens=$(( (bytes + 3) / 4 ))
  printf "%-34s | %6d ms | %7d bytes | ~%6d tokens\n" "$label" "$elapsed_ms" "$bytes" "$tokens"
}

echo "=== symedit Before/After Benchmark ==="
echo "Metric                             | Latency   | Output Size   | Est. Tokens (~4B/tok)"
echo "-----------------------------------|-----------|---------------|----------------------"

measure "Before: cat all src/*.rs"         bash -c "cat $TARGET_DIR/*.rs"
measure "After:  symedit outline src/"     "$BIN" outline "$TARGET_DIR"

measure "Before: cat $TARGET_FILE"         cat "$TARGET_FILE"
measure "After:  symedit read --symbol"    "$BIN" read "$TARGET_FILE" --symbol "$TARGET_SYM"

measure "Before: cargo check (warm)"       cargo check --quiet --message-format=short
measure "After:  symedit check src/"       "$BIN" check "$TARGET_DIR"
