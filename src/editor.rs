use crate::lang::SupportedLang;
use crate::symbols::{extract_symbols_opts, resolve_symbol};
use crate::verify::{check_syntax, SyntaxDiagnostic};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    Replace { symbol: String, code: String },
    InsertBefore { symbol: String, code: String },
    InsertAfter { symbol: String, code: String },
    Delete { symbol: String },
    ReplaceLines { start_line: usize, end_line: usize, code: String },
    DeleteLines { start_line: usize, end_line: usize },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEditBatch {
    pub file: PathBuf,
    pub ops: Vec<EditOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    pub edits: Vec<FileEditBatch>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEditResult {
    pub file: String,
    pub ops_applied: usize,
    pub verified: bool,
    pub diagnostics: Vec<SyntaxDiagnostic>,
    pub bytes_before: usize,
    pub bytes_after: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionResult {
    pub committed: bool,
    pub dry_run: bool,
    pub files: Vec<FileEditResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineRangeOut {
    pub file: String,
    pub start_line: usize,
    pub end_line: usize,
    pub total_lines: usize,
    pub code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveResult {
    pub committed: bool,
    pub dry_run: bool,
    pub from: String,
    pub to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub verified: bool,
    pub diagnostics: Vec<SyntaxDiagnostic>,
}

/// Compute exact byte offsets `(start_byte, end_byte, total_lines)` for 1-indexed inclusive `[start_line..=end_line]`.
pub fn line_range_bytes(source: &str, start_line: usize, end_line: usize) -> Result<(usize, usize, usize)> {
    if start_line == 0 || end_line < start_line {
        bail!(
            "Invalid line range {}..={}: lines are 1-indexed and end_line must be >= start_line",
            start_line,
            end_line
        );
    }

    let bytes = source.as_bytes();
    let mut line_starts = Vec::with_capacity(128);
    line_starts.push(0usize);
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' && idx + 1 < bytes.len() {
            line_starts.push(idx + 1);
        }
    }
    let total_lines = if source.is_empty() { 0 } else { line_starts.len() };
    if total_lines == 0 {
        bail!("File is empty (0 lines)");
    }
    if start_line > total_lines || end_line > total_lines {
        bail!(
            "Line range {}..={} out of bounds (file has {} lines)",
            start_line,
            end_line,
            total_lines
        );
    }

    let start_byte = line_starts[start_line - 1];
    let end_byte = if end_line < total_lines {
        line_starts[end_line]
    } else {
        source.len()
    };

    Ok((start_byte, end_byte, total_lines))
}

pub fn read_lines_range(path: &Path, start_line: usize, end_line: usize) -> Result<LineRangeOut> {
    let source = fs::read_to_string(path)
        .with_context(|| format!("Failed to read '{}'", path.display()))?;
    let (start_byte, end_byte, total_lines) = line_range_bytes(&source, start_line, end_line)?;
    let slice = source[start_byte..end_byte].trim_end_matches('\n').trim_end_matches('\r');
    Ok(LineRangeOut {
        file: path.display().to_string(),
        start_line,
        end_line,
        total_lines,
        code: slice.to_string(),
    })
}

pub fn apply_ops_in_memory(lang: SupportedLang, source: &str, ops: &[EditOp]) -> Result<String> {
    let mut current = source.to_string();

    for op in ops {
        match op {
            EditOp::Replace { symbol, code } => {
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let mut next = String::with_capacity(current.len() + code.len());
                next.push_str(&current[..target.start_byte]);
                next.push_str(code);
                next.push_str(&current[target.end_byte..]);
                current = next;
            }
            EditOp::InsertBefore { symbol, code } => {
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let mut next = String::with_capacity(current.len() + code.len() + 2);
                next.push_str(&current[..target.start_byte]);
                next.push_str(code);
                if !code.ends_with('\n') {
                    next.push('\n');
                }
                next.push('\n');
                next.push_str(&current[target.start_byte..]);
                current = next;
            }
            EditOp::InsertAfter { symbol, code } => {
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let mut next = String::with_capacity(current.len() + code.len() + 2);
                next.push_str(&current[..target.end_byte]);
                next.push_str("\n\n");
                next.push_str(code);
                next.push_str(&current[target.end_byte..]);
                current = next;
            }
            EditOp::Delete { symbol } => {
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let mut end = target.end_byte;
                if current[end..].starts_with("\r\n") {
                    end += 2;
                } else if current[end..].starts_with('\n') {
                    end += 1;
                }
                let mut next = String::with_capacity(current.len());
                next.push_str(&current[..target.start_byte]);
                next.push_str(&current[end..]);
                current = next;
            }
            EditOp::ReplaceLines {
                start_line,
                end_line,
                code,
            } => {
                let (sb, eb, _) = line_range_bytes(&current, *start_line, *end_line)?;
                let had_trailing_nl = current[sb..eb].ends_with('\n');
                let mut next = String::with_capacity(current.len() + code.len() + 1);
                next.push_str(&current[..sb]);
                next.push_str(code);
                if had_trailing_nl && !code.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(&current[eb..]);
                current = next;
            }
            EditOp::DeleteLines {
                start_line,
                end_line,
            } => {
                let (sb, eb, _) = line_range_bytes(&current, *start_line, *end_line)?;
                let mut next = String::with_capacity(current.len().saturating_sub(eb - sb));
                next.push_str(&current[..sb]);
                next.push_str(&current[eb..]);
                current = next;
            }
        }
    }

    Ok(current)
}

pub fn execute_transaction(
    tx: &Transaction,
    verify: bool,
    dry_run: bool,
) -> Result<TransactionResult> {
    if tx.edits.is_empty() {
        bail!("Transaction contains no edits");
    }

    let mut grouped: BTreeMap<PathBuf, Vec<EditOp>> = BTreeMap::new();
    for batch in &tx.edits {
        grouped
            .entry(batch.file.clone())
            .or_default()
            .extend(batch.ops.clone());
    }

    struct StagedFile {
        path: PathBuf,
        original: String,
        updated: String,
        result: FileEditResult,
    }

    let mut staged = Vec::new();
    let mut verification_failed = false;

    for (path, ops) in grouped {
        let lang = SupportedLang::require_from_path(&path)?;
        let original = fs::read_to_string(&path)
            .with_context(|| format!("Failed to read '{}'", path.display()))?;
        let updated = apply_ops_in_memory(lang, &original, &ops)
            .with_context(|| format!("Failed applying edits to '{}'", path.display()))?;

        let diagnostics = if verify {
            check_syntax(lang, &updated)?
        } else {
            Vec::new()
        };

        if verify && !diagnostics.is_empty() {
            verification_failed = true;
        }

        staged.push(StagedFile {
            result: FileEditResult {
                file: path.display().to_string(),
                ops_applied: ops.len(),
                verified: verify && diagnostics.is_empty(),
                diagnostics,
                bytes_before: original.len(),
                bytes_after: updated.len(),
            },
            path,
            original,
            updated,
        });
    }

    if verification_failed || dry_run {
        return Ok(TransactionResult {
            committed: false,
            dry_run,
            files: staged.into_iter().map(|s| s.result).collect(),
        });
    }

    for item in &staged {
        ensure_unchanged(&item.path, &item.original)?;
    }
    for (index, item) in staged.iter().enumerate() {
        if let Err(err) = replace_checked(&item.path, &item.original, &item.updated) {
            let mut failed = Vec::new();
            for prev in staged[..index].iter().rev() {
                if replace_checked(&prev.path, &prev.updated, &prev.original).is_err() {
                    failed.push(prev.path.display().to_string());
                }
            }
            if !failed.is_empty() {
                return Err(err).context(format!("Rollback incomplete for {}", failed.join(", ")));
            }
            return Err(err).context(format!(
                "Failed committing '{}', prior edits rolled back",
                item.path.display()
            ));
        }
    }

    Ok(TransactionResult {
        committed: true,
        dry_run: false,
        files: staged.into_iter().map(|s| s.result).collect(),
    })
}

/// Move an entire file OR move a specific symbol from `src` to `dst` atomically with syntax verification.
pub fn execute_move(
    src: &Path,
    dst: &Path,
    symbol: Option<&str>,
    verify: bool,
    dry_run: bool,
) -> Result<MoveResult> {
    if !src.exists() {
        bail!("Source file '{}' does not exist", src.display());
    }
    if src == dst {
        bail!("Source and destination paths are identical");
    }

    if src.is_symlink() || dst.is_symlink() {
        bail!("Refusing to move through a symbolic link");
    }
    if dst.try_exists()? && src.canonicalize()? == dst.canonicalize()? {
        bail!("Source and destination refer to the same file");
    }
    match symbol {
        None => {
            if dst.try_exists()? {
                bail!("Destination '{}' already exists", dst.display());
            }
            // Whole-file move/rename
            let content = fs::read_to_string(src)
                .with_context(|| format!("Failed to read '{}'", src.display()))?;
            let mut diagnostics = Vec::new();
            let target_lang = SupportedLang::from_path(dst).or_else(|| SupportedLang::from_path(src));
            if verify {
                if let Some(lang) = target_lang {
                    diagnostics = check_syntax(lang, &content)?;
                }
            }
            if verify && !diagnostics.is_empty() {
                return Ok(MoveResult {
                    committed: false,
                    dry_run,
                    from: src.display().to_string(),
                    to: dst.display().to_string(),
                    symbol: None,
                    verified: false,
                    diagnostics,
                });
            }
            if !dry_run {
                if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent)?;
                }
                // A no-clobber persist also works across filesystems.
                ensure_unchanged(src, &content)?;
                create_new(dst, &content, Some(fs::metadata(src)?.permissions()))?;
                if let Err(err) = fs::remove_file(src) {
                    fs::remove_file(dst).context("Move failed and destination rollback failed")?;
                    return Err(err.into());
                }
            }
            Ok(MoveResult {
                committed: !dry_run,
                dry_run,
                from: src.display().to_string(),
                to: dst.display().to_string(),
                symbol: None,
                verified: verify,
                diagnostics,
            })
        }
        Some(sym_id) => {
            // Cross-file atomic symbol move
            let src_lang = SupportedLang::require_from_path(src)?;
            let dst_lang = SupportedLang::require_from_path(dst)?;
            let src_orig = fs::read_to_string(src)
                .with_context(|| format!("Failed to read '{}'", src.display()))?;
            let dst_exs = dst.exists();
            let dst_orig = if dst_exs {
                fs::read_to_string(dst)
                    .with_context(|| format!("Failed to read '{}'", dst.display()))?
            } else {
                String::new()
            };

            // Extract full symbol including any leading doc comments
            let syms = extract_symbols_opts(src_lang, &src_orig, false)?;
            let target = resolve_symbol(&syms, sym_id)?;
            let sym_code = src_orig[target.start_byte..target.end_byte].to_string();

            let src_updated = apply_ops_in_memory(
                src_lang,
                &src_orig,
                &[EditOp::Delete {
                    symbol: sym_id.to_string(),
                }],
            )?;

            let mut dst_updated = dst_orig.clone();
            if !dst_updated.is_empty() && !dst_updated.ends_with('\n') {
                dst_updated.push('\n');
            }
            if !dst_updated.is_empty() {
                dst_updated.push('\n');
            }
            dst_updated.push_str(&sym_code);
            if !dst_updated.ends_with('\n') {
                dst_updated.push('\n');
            }

            let mut diagnostics = Vec::new();
            if verify {
                diagnostics.extend(check_syntax(src_lang, &src_updated)?);
                diagnostics.extend(check_syntax(dst_lang, &dst_updated)?);
            }

            if (verify && !diagnostics.is_empty()) || dry_run {
                return Ok(MoveResult {
                    committed: false,
                    dry_run,
                    from: src.display().to_string(),
                    to: dst.display().to_string(),
                    symbol: Some(sym_id.to_string()),
                    verified: verify && diagnostics.is_empty(),
                    diagnostics,
                });
            }

            if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
                fs::create_dir_all(parent)?;
            }
            ensure_unchanged(src, &src_orig)?;
            if dst_exs {
                replace_checked(dst, &dst_orig, &dst_updated)?;
            } else {
                create_new(dst, &dst_updated, None)?;
            }
            if let Err(err) = replace_checked(src, &src_orig, &src_updated) {
                if dst_exs {
                    replace_checked(dst, &dst_updated, &dst_orig)
                        .context("Move failed and destination rollback failed")?;
                } else {
                    ensure_unchanged(dst, &dst_updated)?;
                    fs::remove_file(dst).context("Move failed and destination rollback failed")?;
                }
                return Err(err).context(
                    "Failed committing source file during symbol move; rolled back destination",
                );
            }

            Ok(MoveResult {
                committed: true,
                dry_run: false,
                from: src.display().to_string(),
                to: dst.display().to_string(),
                symbol: Some(sym_id.to_string()),
                verified: verify,
                diagnostics,
            })
        }
    }
}

fn create_new(path: &Path, content: &str, mode: Option<fs::Permissions>) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(parent_dir(path))?;
    tmp.write_all(content.as_bytes())?;
    if let Some(mode) = mode {
        tmp.as_file().set_permissions(mode)?;
    }
    tmp.persist_noclobber(path).map_err(|e| e.error)?;
    Ok(())
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn ensure_unchanged(path: &Path, expected: &str) -> Result<()> {
    if path.is_symlink() || fs::read(path)? != expected.as_bytes() {
        bail!(
            "File changed during edit or is a symlink: {}",
            path.display()
        );
    }
    Ok(())
}

fn replace_checked(path: &Path, original: &str, updated: &str) -> Result<()> {
    write_file(path, updated, Some(original))
}

pub fn atomic_write(path: &Path, content: &str) -> Result<()> {
    write_file(path, content, None)
}

fn write_file(path: &Path, content: &str, expected: Option<&str>) -> Result<()> {
    if path.is_symlink() {
        bail!("Refusing to replace symbolic link '{}'", path.display());
    }
    let mut tmp = NamedTempFile::new_in(parent_dir(path))?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    if let Some(original) = expected {
        ensure_unchanged(path, original)?;
    }
    if path.try_exists()? {
        tmp.as_file()
            .set_permissions(fs::metadata(path)?.permissions())?;
        tmp.persist(path).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_snapshot_does_not_overwrite_newer_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.py");
        fs::write(&file, "newer").unwrap();
        assert!(replace_checked(&file, "older", "ours").is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "newer");
    }
}
