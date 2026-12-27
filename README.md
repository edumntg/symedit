# symedit

**A semantic AST + LSP code explorer and atomic editor built exclusively for AI agents, written in Rust.**

---

## Why This Exists

Today's AI coding agents interact with codebases through tools designed for humans: `cat`, `grep`, line-range reads, and literal string-matching `search/replace`. This creates three massive bottlenecks:

1. **Token Waste:** Agents routinely read hundreds of lines of implementation details just to find a function signature, struct definition, or import path.
2. **Fragile Edits:** Text-based patching fails over trivial whitespace mismatches, indentation shifts, or stale line numbers—forcing expensive retry loops.
3. **Delayed Feedback:** Agents write broken syntax or invalid types to disk and only discover the mistake several tool calls later when running a full build or test suite.

## The Solution

`symedit` replaces raw text manipulation with **structural, symbol-aware operations** backed by `tree-sitter` and LSP diagnostics, exposed via a zero-decoration, token-dense CLI and JSON interface:

- **Progressive Disclosure (Outline First):** Inspect a file or directory by returning only symbol signatures, types, visibility, and docstrings—cutting context usage by up to 10x before expanding specific function bodies on demand.
- **Symbol & AST-Node Addressing:** Read, replace, insert, or delete code by symbol path (e.g. `AuthService::validate_token`) or AST node ID rather than brittle line numbers or exact whitespace matching.
- **Atomic Multi-File Transactions:** Apply edits across multiple files in a single operation. If any edit fails to parse or introduces a syntax error, the entire transaction rolls back cleanly.
- **Instant Pre-Commit Validation:** Run fast `tree-sitter` parse checks (and optional LSP diagnostics) before/immediately after writing, returning compact, actionable error payloads instead of raw compiler walls of text.

## Planned Interface

```bash
# 1. Structural outline of a file or directory (signatures only)
symedit outline src/auth.rs --json

# 2. Read a single symbol's full implementation
symedit read src/auth.rs --symbol AuthService::validate_token --json

# 3. Replace a symbol's body atomically with syntax verification
symedit replace src/auth.rs --symbol AuthService::validate_token --body-file /tmp/new_fn.rs --verify

# 4. Batch multi-file atomic edit from a JSON transaction
symedit apply --tx edits.json --atomic --verify
```

## Why Rust

- **Single Static Binary:** Deploys instantly into ephemeral containers, CI runners, and sandboxes without Python/Node runtime dependencies.
- **Millisecond Latency:** `tree-sitter`, `ignore`, and `rayon` enable sub-10ms structural queries even on large repositories.
- **Memory & Concurrency Safety:** Ideal for parallel multi-file parsing, transactional diffing, and long-running LSP/daemon modes.

## Roadmap

- [ ] **Phase 1 (MVP):** CLI with `outline`, `read`, `replace`, `insert`, `delete`, and `apply` (atomic multi-file transactions) supporting Rust, TypeScript/JavaScript, Python, and Go via `tree-sitter`.
- [ ] **Phase 2:** Structured JSON error reporting, symbol-level search across repositories, and MCP (Model Context Protocol) stdio server mode.
- [ ] **Phase 3:** Optional LSP integration (`rust-analyzer`, `typescript-language-server`, `pyright`) for type-checked pre-commit verification and cross-file reference updates.
