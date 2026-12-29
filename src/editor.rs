use crate::lang::SupportedLang;
use crate::symbols::{extract_symbols_opts, resolve_symbol};
use crate::transaction::{commit, Change};
use crate::verify::{check_syntax, SyntaxDiagnostic};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EditOp {
    Replace {
        symbol: String,
        code: String,
    },
    ReplaceIndented {
        symbol: String,
        lines: Vec<String>,
    },
    ReplaceWithin {
        symbol: String,
        old: String,
        code: String,
    },
    InsertBefore {
        symbol: String,
        code: String,
    },
    InsertAfter {
        symbol: String,
        code: String,
    },
    Delete {
        symbol: String,
    },
    ReplaceLines {
        start_line: usize,
        end_line: usize,
        code: String,
    },
    DeleteLines {
        start_line: usize,
        end_line: usize,
    },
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
            EditOp::ReplaceIndented { symbol, lines } => {
                anyhow::ensure!(!lines.is_empty() && lines.iter().all(|s| !s.contains(['\n','\r'])),
                    "Provide a nonempty array, one string per line");
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let prefix = current[..target.start_byte].rsplit('\n').next().unwrap();
                anyhow::ensure!(prefix.trim().is_empty(), "Target starts mid-line. Use --old or literal --code instead");
                let nl = if current.split_once('\n').is_some_and(|(line,_)| line.ends_with('\r')) { "\r\n" } else { "\n" };
                let mut code = lines[0].clone();
                for line in &lines[1..] {
                    code.push_str(nl);
                    if !line.is_empty() {
                        code.push_str(prefix);
                        code.push_str(line);
                    }
                }
                current.replace_range(target.start_byte..target.end_byte, &code);
            }
            EditOp::ReplaceWithin { symbol, old, code } => {
                anyhow::ensure!(!old.is_empty(), "The target snippet cannot be empty");
                let symbols = extract_symbols_opts(lang, &current, false)?;
                let target = resolve_symbol(&symbols, symbol)?;
                let body = &current[target.start_byte..target.end_byte];
                let index = body
                    .find(old)
                    .context("Snippet missing from target symbol")?;
                anyhow::ensure!(
                    body.rfind(old) == Some(index),
                    "Snippet is ambiguous within {}",
                    target.id
                );
                let start = target.start_byte + index;
                current.replace_range(start..start + old.len(), code);
            }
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

    // Each file keeps its ordered operations. Collect all preflight results
    // in path order so the same input always reports the same first error.
    let prepare = |(path, ops): (PathBuf, Vec<EditOp>)| -> Result<StagedFile> {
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

        Ok(StagedFile {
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
        })
    };

    let mut staged = if grouped.len() == 1 {
        vec![prepare(grouped.into_iter().next().unwrap())?]
    } else {
        let ordered: Vec<_> = grouped.into_iter().collect();
        ordered
            .into_par_iter()
            .map(prepare)
            .collect::<Vec<_>>()
            .into_iter()
            .collect::<Result<Vec<_>>>()?
    };

    if dry_run || staged.iter().any(|s| !s.result.diagnostics.is_empty()) {
        return Ok(TransactionResult {
            committed: false,
            dry_run,
            files: staged.into_iter().map(|s| s.result).collect(),
        });
    }

    let changes = staged
        .iter_mut()
        .map(|item| {
            Change::new(
                &item.path,
                Some(std::mem::take(&mut item.original)),
                Some(std::mem::take(&mut item.updated)),
                None,
            )
        })
        .collect::<Result<Vec<_>>>()?;
    commit(changes)?;

    Ok(TransactionResult {
        committed: true,
        dry_run: false,
        files: staged.into_iter().map(|s| s.result).collect(),
    })
}

/// Move an entire file OR move a specific symbol from `src` to `dst` with syntax verification and recovery.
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
                commit(vec![
                    Change::new(dst, None, Some(content.clone()), Some(src))?,
                    Change::new(src, Some(content), None, None)?,
                ])?;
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
            // Recoverable cross-file symbol move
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
            commit(vec![
                Change::new(dst, dst_exs.then_some(dst_orig), Some(dst_updated), None)?,
                Change::new(src, Some(src_orig), Some(src_updated), None)?,
            ])?;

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

pub fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let original = if path.try_exists()? {
        Some(fs::read_to_string(path)?)
    } else {
        None
    };
    commit(vec![Change::new(
        path,
        original,
        Some(content.into()),
        None,
    )?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_preflight_preserves_file_and_operation_order() {
        let dir = tempfile::tempdir().unwrap();
        let edit = |name: &str, code: &str| FileEditBatch {
            file: dir.path().join(name),
            ops: vec![EditOp::ReplaceLines {
                start_line: 1,
                end_line: 1,
                code: code.to_owned(),
            }],
        };
        for name in ["a.py", "z.py"] {
            fs::write(dir.path().join(name), "x = 1\n").unwrap();
        }
        let mut tx = Transaction {
            edits: vec![edit("z.py", "x = 2"), edit("a.py", "x = ("), edit("z.py", "x = (")],
        };
        let result = execute_transaction(&tx, true, false).unwrap();
        assert!(!result.committed);
        assert!(result.files[0].file.ends_with("a.py"));
        assert_eq!(result.files[1].ops_applied, 2);
        assert!(result.files.iter().all(|f| !f.diagnostics.is_empty()));
        for name in ["a.py", "z.py"] {
            assert_eq!(fs::read_to_string(dir.path().join(name)).unwrap(), "x = 1\n");
        }
        tx.edits.extend([edit("a.py", "x = 3"), edit("z.py", "x = 4")]);
        assert!(execute_transaction(&tx, true, false).unwrap().committed);
        assert_eq!(fs::read_to_string(dir.path().join("z.py")).unwrap(), "x = 4\n");
    }

    #[test]
    fn stale_snapshot_does_not_overwrite_newer_content() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file.py");
        fs::write(&file, "newer").unwrap();
        let edit = Change::new(&file, Some("older".into()), Some("ours".into()), None).unwrap();
        assert!(commit(vec![edit]).is_err());
        assert_eq!(fs::read_to_string(file).unwrap(), "newer");
    }
}
