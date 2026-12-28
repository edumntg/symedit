# symedit

**A semantic AST code explorer and atomic editor built exclusively for AI agents, written in Rust.**

> **For AI Agents:** See [`SKILL.md`](./SKILL.md) for compact, zero-fluff usage instructions.

---

## Why This Exists

Today's AI coding agents interact with codebases through tools designed for humans: `cat`, `grep`, line-range reads, and literal string-matching `search/replace`. This creates three massive bottlenecks:

1. **Token Waste:** Agents routinely read hundreds of lines of implementation details just to find a function signature, struct definition, or import path.
2. **Fragile Edits:** Text-based patching fails over trivial whitespace mismatches, indentation shifts, or stale line numbers—forcing expensive retry loops.
3. **Delayed Feedback:** Agents write broken syntax to disk and only discover the mistake several tool calls later when running a full build or test suite.

## The Solution

`symedit` replaces raw text manipulation with **structural, symbol-aware operations** backed by `tree-sitter` (Rust, Python, JavaScript, TypeScript/TSX, Go), exposed via a zero-decoration, token-dense CLI and JSON interface:

- **Progressive Disclosure (`outline`):** Return only symbol signatures, kinds, and line ranges before expanding specific bodies on demand.
- **Symbol & Line-Range Addressing (`read`, `lines`, `replace`, `replace-lines`, `delete-lines`, `insert`, `delete`):** Target symbols by qualified ID (`AuthService::validate_token`, `Calculator.add`, `Server.Start`) or exact 1-indexed line ranges—all syntax-verified via `tree-sitter` before touching disk.
- **Atomic File & Cross-File Symbol Moves (`move`):** Move/rename files or move a specific symbol from one file into another atomically, verifying syntax on both source and destination files.
- **Atomic Multi-File Transactions (`apply --tx`):** Compose symbol and line-range edits across multiple files; rolls back all files cleanly if any file has a syntax error.
- **Instant Syntax Verification (`check`):** Incremental mtime/inode-cached + parallel `-O3` `tree-sitter` verification across repositories.

## v0.2 Speed Optimizations (v0.1 → v0.2)

`v0.2` introduces thread-local `TSParser` pooling, `set_included_ranges` leaf-body skeleton skipping (with lossless full-parse fallback), `memchr` SIMD pre-filtering for `search`, largest-file-first Rayon work-stealing, 64 KB buffered stdout, `-O3 -march=native` C grammar builds, and full LTO.

Measured on [`BurntSushi/ripgrep`](https://github.com/BurntSushi/ripgrep) (`crates/`, median of 7 runs):

| Operation | `v0.1` Latency | `v0.2` Latency | Speedup |
| --- | --- | --- | --- |
| `symedit outline crates/` (cold, 100% identical output) | 104.21 ms | **42.85 ms** | **2.43x faster** |
| `symedit search crates/ --query search_slice` (cold) | 110.47 ms | **11.94 ms** | **9.25x faster** |
| `symedit check crates/` (incremental mtime/inode cache) | 88.05 ms | **7.56 ms** | **11.65x faster** |
| `symedit read searcher/mod.rs --symbol Searcher::search_slice` | 7.93 ms | **4.24 ms** | **1.87x faster** |

## Benchmarks (Before vs. After)

### 1. Real-World Open-Source Benchmark (`BurntSushi/ripgrep`)

Measured using [`bench/benchmark_real.sh`](./bench/benchmark_real.sh) against [`BurntSushi/ripgrep`](https://github.com/BurntSushi/ripgrep) (commit `496a9db`, release binary, estimated tokens at ~4 bytes/token):

| Task | Before (Naive) | After (`symedit`) | Savings |
| --- | --- | --- | --- |
| Explore all `crates/**/*.rs` (`cat` vs `symedit outline`) | 49 ms, ~444,016 tokens | **129 ms, ~87,024 tokens** | **80.4% fewer tokens (5.1x)** |
| Read `Searcher::search_slice` (`cat searcher/mod.rs` vs `symedit read`) | 11 ms, ~10,921 tokens | **25 ms, ~237 tokens** | **97.8% fewer tokens (46.1x)** |
| Repo-wide symbol search (`symedit search 'search_slice'`) | — | **142 ms, ~96 tokens** | Targeted symbol hits only |
| Full-repo AST syntax check (`symedit check crates/`) | — | **133 ms, ~6 tokens** | Instant syntax validation |

### 2. Local Repo Benchmark (`symedit/src`)

Measured on this repository's own `src/` directory using [`bench/benchmark.sh`](./bench/benchmark.sh):

| Task | Before (Naive) | After (`symedit`) | Savings / Speedup |
| --- | --- | --- | --- |
| Explore `src/` (`cat src/*.rs` vs `symedit outline src/`) | 16 ms, ~11,401 tokens | **26 ms, ~1,140 tokens** | **90.0% fewer tokens (10.0x)** |
| Inspect 1 function (`cat src/symbols.rs` vs `symedit read --symbol`) | 8 ms, ~4,956 tokens | **14 ms, ~325 tokens** | **93.4% fewer tokens (15.2x)** |
| Syntax feedback (`cargo check` vs `symedit check src/`) | 8,287 ms | **16 ms** | **517x faster** |

## Installation

Requires Rust (`rustc` / `cargo` 1.75+).

```bash
git clone https://github.com/edumntg/symedit.git
cd symedit

# Option A: install directly into Cargo's bin directory (~/.cargo/bin)
cargo install --path .

# Option B: build release binary and copy into PATH
cargo build --release
install -m 755 target/release/symedit ~/.local/bin/symedit

# Verify installation
symedit --version
```

## Usage

```bash
# 1. Structural outline of a file or directory
symedit outline src/ --json

# 2. Read a single symbol OR a specific 1-indexed line range
symedit read src/symbols.rs --symbol resolve_symbol --json
symedit lines src/symbols.rs --start 1 --end 35 --number

# 3. Search symbols across a repository
symedit search src/ --query resolve_symbol --kind fn --json

# 4. Replace by symbol OR by line range (both syntax-verified before commit)
symedit replace src/auth.rs --symbol AuthService::validate_token --code-file /tmp/new_fn.rs --json
symedit replace-lines src/auth.rs --start 10 --end 14 --code 'const TIMEOUT: u64 = 30;' --json
symedit delete-lines src/auth.rs --start 15 --end 18 --json

# 5. Move an entire file OR move a specific symbol between two files atomically
symedit move src/old_helpers.rs src/utils/helpers.rs --json
symedit move src/monolith.rs src/utils/helpers.rs --symbol shared_helper --json

# 5. Apply an atomic multi-file JSON transaction
symedit apply --tx edits.json --json

# 6. Fast syntax verification
symedit check src/ --json
```

## Testing & Verification

```bash
# Run unit & integration test suite (Rust, Python, TS, Go + atomic rollback tests)
cargo test

# Quick live smoke test on this repository
symedit outline src/
symedit read src/symbols.rs --symbol resolve_symbol
symedit check src/

# Run reproducible benchmarks (local + real open-source BurntSushi/ripgrep)
./bench/benchmark.sh
./bench/benchmark_real.sh
```

## Integrating with AI Agents & Harnesses

### 1. Skills-Compatible Agents (Antigravity, Claude Code, Codex CLI)

Install the compact [`SKILL.md`](./SKILL.md) (~45 lines, zero fluff) into your agent's skills directory once `symedit` is on `PATH`:

```bash
# Antigravity (global)
mkdir -p ~/.gemini/antigravity/skills/symedit && cp SKILL.md ~/.gemini/antigravity/skills/symedit/

# Claude Code (global or project-local .claude/skills/symedit/)
mkdir -p ~/.claude/skills/symedit && cp SKILL.md ~/.claude/skills/symedit/

# Codex CLI
mkdir -p ~/.codex/skills/symedit && cp SKILL.md ~/.codex/skills/symedit/
```

### 2. Instruction-File Harnesses (`AGENTS.md`, `CLAUDE.md`, Cursor, Windsurf, Cline)

Add a concise directive to your project's `AGENTS.md`, `CLAUDE.md`, or `.cursorrules`:

```markdown
- Use `symedit outline <path> --json` before reading whole source files.
- Use `symedit read <file> --symbol <Id>` to inspect specific functions/methods.
- Use `symedit replace|insert|delete|apply` for syntax-verified atomic edits (see `SKILL.md`).
```

### 3. Custom Agent Harnesses (Python / TypeScript)

Call `symedit` directly with `--json` as a structured tool:

```python
import json, subprocess

def symedit_outline(path: str) -> list[dict]:
    res = subprocess.run(
        ["symedit", "outline", path, "--json"],
        capture_output=True, text=True, check=True,
    )
    return json.loads(res.stdout)
```

> **Exit-code contract for harnesses:** `0` = committed/ok, `1` = CLI/symbol resolution error, `2` = syntax verification failed (`"committed": false`, disk untouched, `diagnostics` populated).
