---
name: symedit
description: Semantic AST code exploration, line-range inspection, syntax-verified editing, and checked file/symbol moves for Rust, Python, JS/TS, and Go. Use instead of full-file reads or brittle search/replace.
---

# symedit

Inspect code structure cheaply and apply syntax-verified atomic edits by symbol ID or line range.

Use `--dry-run` before a multi-file change. Re-read after a conflict. Run project checks after syntax validation.

Use `read --fuzzy --json` on a miss, then verify the ID. For a unique fragment use `replace FILE --symbol ID --old TEXT --code NEW`. Pass the revision from `read --json` to `--if-match` (MCP `if_match`). If a snippet repeats, inspect it before adding `--at-line N` (MCP `at_line`). Use `--old` with `--lines-json` for indented fragments. For multiline edits pipe real line breaks with `--stdin`. For a whole definition use `--lines-json` with a JSON array of lines relative to the first line. For local MCP use `symedit_read` and `symedit_preview` for read-only work. Only `symedit_replace` can commit (explicit `dry_run: false`, subject to client approval).

## Commands

1. **Outline before reading**:
   ```bash
   symedit outline <file-or-dir> --json
   ```
2. **Read target symbol or specific line range**:
   ```bash
   symedit read  <file> --symbol <QualifiedId> --json
   symedit lines <file> --start 10 --end 40 [--number] --json
   ```
   Separators: `::` for Rust (`AuthService::validate_token`), `.` for Python/JS/TS/Go (`Calculator.add`).
3. **Search symbols across a repo**:
   ```bash
   symedit search <dir> --query <substring> [--kind fn|method|struct|class|impl|interface] --json
   ```
4. **Edit by symbol or line range (syntax-verified before disk write)**:
   ```bash
   symedit replace       <file> --symbol <Id> --code '<new symbol>' --json
   symedit insert        <file> --after <Id>  --code '<new symbol>' --json
   symedit insert        <file> --before <Id> --code '<new symbol>' --json
   symedit delete        <file> --symbol <Id> --json
   symedit replace-lines <file> --start 10 --end 15 --code '<new lines>' --json
   symedit delete-lines  <file> --start 10 --end 15 --json
   ```
   Pass `--code-file <path>` or `--stdin` for multiline payloads, `--dry-run` to validate only.
5. **Move file or move symbol across files**:
   ```bash
   symedit move <src-file> <dst-file> --json
   symedit move <src-file> <dst-file> --symbol <Id> --json
   ```
6. **Staged multi-file transaction** (rolls back all files on any syntax error):
   ```bash
   symedit apply --tx edits.json --json
   ```
   Ops: `replace`, `replace_within`, `scoped_replace`, `insert_before`, `insert_after`, `delete`, `replace_lines`, `delete_lines`.
7. **Fast syntax check**:
   ```bash
   symedit check <file-or-dir> [--no-cache] --json
   ```

If a pending transaction blocks edits, inspect your own trusted coordinator with `symedit recover <dir> --dry-run --json`. Review paths and conflicts before `symedit recover <dir> --json`. Keep journals private. Recovery can restore multiple files. Other readers may see intermediate states.

## Exit Codes

- `0`: Success (`"committed": true` for writes).
- `1`: CLI/IO/symbol resolution error (lists candidate/available symbol IDs).
- `2`: Syntax verification failed (`"committed": false`, disk untouched, `diagnostics` populated).
