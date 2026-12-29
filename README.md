# symedit

**A semantic AST code explorer and atomic editor built exclusively for AI agents, written in Rust.**

> **For AI Agents:** See [`SKILL.md`](./SKILL.md) for compact, zero-fluff usage instructions.

---

## Editing with an agent

Read-only lookups accept `--fuzzy` for a unique close match. Inspect the returned ID before writing. A missing symbol now suggests up to five names. Edits always require an exact ID or an unambiguous short name.

```bash
symedit read app.py --symbol Calculator.totl --fuzzy --json
symedit replace app.py --symbol Calculator.total --old 'return x' --code 'return x + tax' --dry-run
symedit replace app.py --symbol calculate --stdin <<'PY'
def calculate(value):
    return value * 2
PY
```

Use one input source. `--code` preserves literal backslashes. Prefer `--stdin`, `--code-file -` or `--code-file patch.py` for multiple lines. Partial replacement requires exactly one occurrence inside the symbol (or on the selected start line), including any indentation in the matched text. The transaction equivalent is `{"op":"replace_within","symbol":"Calculator.total","old":"return x","code":"return x + tax"}`.

For a whole definition, pass one JSON string per line to avoid shell newline escapes. Keep the first line flush left. Further lines are relative to its original indentation. Blank lines stay empty. A CRLF file retains CRLF.

```bash
symedit replace app.py --symbol Calculator.total --lines-json '["def total(self):","    return sum(self.items)"]' --dry-run
```

When a fragment repeats, inspect the reported lines. Select its absolute start line after reviewing the source. Pin the symbol to the revision you inspected to prevent a stale edit.

```sh
rev=$(symedit read throttle.js --symbol throttle --json | jq -er .revision)
symedit replace throttle.js --symbol throttle --if-match "$rev" \
  --old 'invoke(lastArgs);' --at-line 33 \
  --lines-json '["if (lastArgs) {","  invoke(lastArgs);","}"]' --dry-run
```

Change 33 to the actual line in your file. Multiple matches on that line still fail. With `--old`, continuation lines inherit the line's leading whitespace before the match. Use `--escaped` with `--code` only when **both** arguments use escaped input (`\n`, `\t`, `\r`, `\\`). Unknown escapes fail. For transactions use `{"op":"scoped_replace","symbol":"throttle","old":"invoke(lastArgs);","at_line":33,"if_match":"<revision>","code":["deliver(lastArgs);"]}`. The code accepts a string or an array. Omit unused selectors. Unexpected operation fields are rejected to prevent ignored guards.

The revision covers the exact symbol bytes, including internal line endings. It does not cover other definitions. Each operation checks the current staged text, so an earlier operation can invalidate a later revision.

Whole-definition line arrays require a symbol starting on its own line. The transaction operation is `replace_indented` with a `lines` array. In JS and TS declarations such as `export const a = () => 1, b = () => 2`, a symbol covers its own declarator only. Use `--old` for an inline fragment.

### MCP over stdio

Register `symedit mcp --root /absolute/path/to/project` as a local stdio server. Use a trusted checkout. The server rejects absolute paths, parent traversal and symlinks. It runs with your operating system permissions.

```json
{"mcpServers":{"symedit":{"command":"symedit","args":["mcp","--root","/absolute/path/to/project"]}}}
```

Use `symedit_preview` to review a change in a read-only client. Pass `file`, `symbol`, `code` and optionally `old`. Both read and preview return the original `revision`. Send it back as `if_match` on preview or replace. Both accept `at_line` with `old`. Preview returns `before`, `after`, `verified` and diagnostics without writing or accepting a write flag. Syntax checks do not replace project tests.

The `symedit_read` tool accepts `file`, `symbol` and optional `fuzzy`. Use `symedit_replace` with `file`, `symbol`, `code` and optional `old`. Writes default to a syntax-checked dry run. To commit, repeat the request with `"dry_run":false`. The client can require approval for this tool even on a dry run. Inspect `isError` and `structuredContent` before proceeding. Run the project tests after a successful edit.

[Agent workflow tests](tests/agents.rs) · [CI](https://github.com/edumntg/symedit/actions/workflows/test.yml)


## Why This Exists

Today's AI coding agents interact with codebases through tools designed for humans: `cat`, `grep`, line-range reads, and literal string-matching `search/replace`. This creates three massive bottlenecks:

1. **Token Waste:** Agents routinely read hundreds of lines of implementation details just to find a function signature, struct definition, or import path.
2. **Fragile Edits:** Text-based patching fails over trivial whitespace mismatches, indentation shifts, or stale line numbers—forcing expensive retry loops.
3. **Delayed Feedback:** Agents write broken syntax to disk and only discover the mistake several tool calls later when running a full build or test suite.

## The Solution

`symedit` replaces raw text manipulation with **structural, symbol-aware operations** backed by `tree-sitter` (Rust, Python, JavaScript, TypeScript/TSX, Go), exposed via a zero-decoration, token-dense CLI and JSON interface:

- **Progressive Disclosure (`outline`):** Return only symbol signatures, kinds, and line ranges before expanding specific bodies on demand.
- **Symbol & Line-Range Addressing (`read`, `lines`, `replace`, `replace-lines`, `delete-lines`, `insert`, `delete`):** Target symbols by qualified ID (`AuthService::validate_token`, `Calculator.add`, `Server.Start`) or exact 1-indexed line ranges—all syntax-verified via `tree-sitter` before touching disk.
- **Checked File & Cross-File Symbol Moves (`move`):** Move/rename files or move a specific symbol from one file into another, verifying syntax on both source and destination files.
- **Staged Multi-File Transactions (`apply --tx`):** Compose symbol and line-range edits across multiple files; validates every file before committing any edit.
- **Instant Syntax Verification (`check`):** Incremental mtime/inode-cached + parallel `-O3` `tree-sitter` verification across repositories.

## Current behavior

On Linux and macOS, writers lock affected directories in a consistent order, stage and sync the new contents, then recheck files before replacement. Writes preserve Unix rwx permissions, reject symlinks and hard links, and refuse to overwrite a whole-file move destination. Multi-file edits and moves journal the original and proposed contents before publishing. A failed write triggers rollback.

Each replacement is atomic. Readers can see intermediate states across files, and programs ignoring advisory locks can race a final check. Tree-sitter verifies syntax only. Run the compiler and tests after applying changes.

**Verification** · [Interruption and rollback tests](src/transaction.rs) · [Regression cases](tests/reliability.rs) · [CI runs](https://github.com/edumntg/symedit/actions/workflows/test.yml)

## Measuring output

The full source file produced 23,485 bytes, a grep with 12 context lines produced 597 and the complete symbol produced 1,833. A targeted grep returns a fragment. A symbol read returns the whole definition. Syntax checks and compiler type checks have different coverage.

These are sample output sizes from a macOS release build. The scripts use Python 3 to measure elapsed time and bytes, check exit codes and estimate tokens at four bytes each. Measure full tasks separately to evaluate cost or success rates. [Earlier measurements](https://github.com/edumntg/symedit/blob/61b0b4e2fe7c3216bfc4dc743abf3299642f88d8/README.md#benchmarks-before-vs-after)

## Installation

Requires a current stable Rust toolchain.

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

# 5. Move an entire file OR move a specific symbol between two files
symedit move src/old_helpers.rs src/utils/helpers.rs --json
symedit move src/monolith.rs src/utils/helpers.rs --symbol shared_helper --json

# 6. Preview and apply a multi-file JSON transaction
symedit apply --tx edits.json --dry-run --json
symedit apply --tx edits.json --json

# 7. Fast syntax verification
symedit check src/ --json
```

### Repeated edits and multi-file latency

When every requested change already matches disk, `apply` still checks locks, pending transactions, permissions and contents, then skips staging and replacement. For mixed batches all files participate in the conflict checks. Independent syntax checks, stages and peer markers are prepared in parallel, while publication and rollback retain deterministic order. A transaction confined to one directory can start directly in the durable applying phase because it has no peer markers.

For example, run `symedit apply --tx edits.json --json` twice with an idempotent replacement. The second call leaves the original file identity intact. This does not make insertions idempotent.

### Recovering after interruption

A pending `.symedit-transaction.json` blocks new writes in participating directories. A secondary directory points to the coordinator. Inspect only journals from your own trusted edits. They contain absolute paths and full file contents. Keep the journal and `.symedit-stage-*` files out of version control.

```bash
symedit recover src --dry-run --json
symedit recover src --json
```

Use the coordinator directory reported by the command. Recovery rolls back an interrupted publication and only cleans up a prepared, committed or already restored transaction. If any file differs from both recorded versions, recovery stops before replacing files. Preserve external edits separately and reconcile the conflict before retrying. A dry run checks the recovery plan without writing.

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
- Use `symedit replace|insert|delete|apply` for syntax-verified edits (see `SKILL.md`).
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
