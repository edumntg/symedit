#!/usr/bin/env bash
set -euo pipefail

# Real-world open-source benchmark against BurntSushi/ripgrep (https://github.com/BurntSushi/ripgrep)
BIN="${1:-./target/release/symedit}"
REPO_URL="https://github.com/BurntSushi/ripgrep.git"
WORKDIR="/tmp/bench-real-ripgrep"

if [ ! -x "$BIN" ]; then
  cargo build --release --quiet
fi

if [ ! -d "$WORKDIR/.git" ]; then
  git clone --depth 1 --quiet "$REPO_URL" "$WORKDIR"
fi

TARGET_FILE="$WORKDIR/crates/searcher/src/searcher/mod.rs"
TARGET_SYM="Searcher::search_slice"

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
  printf "%-40s | %6d ms | %8d bytes | ~%7d tokens\n" "$label" "$elapsed_ms" "$bytes" "$tokens"
}

echo "=== symedit Real-World Open-Source Benchmark (BurntSushi/ripgrep) ==="
echo "Source: $REPO_URL (commit $(git -C "$WORKDIR" rev-parse --short HEAD))"
echo "Metric                                   | Latency   | Output Size    | Est. Tokens (~4B/tok)"
echo "-----------------------------------------|-----------|----------------|----------------------"
measure "Before: cat all crates/**/*.rs"         bash -c "find '$WORKDIR/crates' -name '*.rs' -print0 | xargs -0 cat"
measure "After:  symedit outline crates/"        "$BIN" outline "$WORKDIR/crates"
measure "Before: cat searcher/mod.rs"            cat "$TARGET_FILE"
measure "After:  symedit read Searcher::search_slice" "$BIN" read "$TARGET_FILE" --symbol "$TARGET_SYM"
measure "After:  symedit search 'search_slice'"  "$BIN" search "$WORKDIR/crates" --query search_slice
measure "After:  symedit check crates/"          "$BIN" check "$WORKDIR/crates"
