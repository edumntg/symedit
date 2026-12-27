---
name: symedit
description: Semantic AST code exploration and atomic symbol-level editing for Rust, Python, JS/TS, and Go. Use instead of raw full-file reads or brittle search/replace edits.
---

# symedit

Use `symedit` to inspect code structure cheaply and apply syntax-verified edits by symbol ID.

## Workflow

1. **Outline before reading**: Get signatures and line ranges first instead of reading whole files.
   ```bash
   symedit outline <file-or-dir> --json
   ```
2. **Read only the target symbol**:
   ```bash
   symedit read <file> --symbol <QualifiedId> --json
   ```
   - Rust separator: `::` (e.g. `AuthService::validate_token`)
   - Python/JS/TS/Go separator: `.` (e.g. `Calculator.add`, `Server.Start`)
3. **Search symbols across a repo**:
   ```bash
   symedit search <dir> --query <substring> [--kind fn|method|struct|class|impl|interface] --json
   ```
4. **Edit atomically with syntax verification** (enabled by default; rejects broken syntax without modifying disk):
   ```bash
   symedit replace <file> --symbol <Id> --code '<full new symbol>' --json
   symedit insert  <file> --after <Id>  --code '<new symbol>' --json
   symedit insert  <file> --before <Id> --code '<new symbol>' --json
   symedit delete  <file> --symbol <Id> --json
   ```
   Use `--code-file <path>` or `--stdin` for multiline code. Add `--dry-run` to validate without writing.
5. **Multi-file atomic transaction** (all-or-nothing rollback on any syntax error):
   ```bash
   symedit apply --tx edits.json --json
   ```
   Schema: `{"edits":[{"file":"path","ops":[{"op":"replace","symbol":"Id","code":"..."}]}]}`
   Valid `op`: `replace`, `insert_before`, `insert_after`, `delete`.
6. **Fast syntax check**:
   ```bash
   symedit check <file-or-dir> --json
   ```

## Exit Codes

- `0`: Success (`"committed": true` for writes).
- `1`: CLI/IO/symbol resolution error (error message lists matching or available symbol IDs).
- `2`: Syntax verification failed (`"committed": false`, disk untouched, `diagnostics` contains line/col/message).
