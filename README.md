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
- **Symbol Addressing (`read`, `replace`, `insert`, `delete`):** Target symbols by qualified ID (e.g. `AuthService::validate_token`, `Calculator.add`, `Server.Start`) with actionable disambiguation errors.
- **Atomic Multi-File Transactions (`apply --tx`):** Apply edits across multiple files in memory, syntax-verify every modified file via `tree-sitter`, and commit atomically—or roll back cleanly if any file has a syntax error.
- **Instant Syntax Verification (`check`):** Sub-20ms structural syntax check across repositories.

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

## Usage

```bash
cargo build --release

# 1. Structural outline of a file or directory
symedit outline src/ --json

# 2. Read a single symbol's full implementation
symedit read src/symbols.rs --symbol resolve_symbol --json

# 3. Search symbols across a repository
symedit search src/ --query resolve_symbol --kind fn --json

# 4. Replace a symbol atomically with pre-commit syntax verification
symedit replace src/auth.rs --symbol AuthService::validate_token --code-file /tmp/new_fn.rs --json

# 5. Apply an atomic multi-file JSON transaction
symedit apply --tx edits.json --json

# 6. Fast syntax verification
symedit check src/ --json
```

## Testing

```bash
cargo test
./bench/benchmark.sh
```
