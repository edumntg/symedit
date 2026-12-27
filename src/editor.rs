use crate::lang::SupportedLang;
use crate::symbols::{extract_symbols, resolve_symbol};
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

pub fn apply_ops_in_memory(lang: SupportedLang, source: &str, ops: &[EditOp]) -> Result<String> {
    let mut current = source.to_string();

    for op in ops {
        let symbols = extract_symbols(lang, &current)?;
        match op {
            EditOp::Replace { symbol, code } => {
                let target = resolve_symbol(&symbols, symbol)?;
                let mut next = String::with_capacity(current.len() + code.len());
                next.push_str(&current[..target.start_byte]);
                next.push_str(code);
                next.push_str(&current[target.end_byte..]);
                current = next;
            }
            EditOp::InsertBefore { symbol, code } => {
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
                let target = resolve_symbol(&symbols, symbol)?;
                let mut next = String::with_capacity(current.len() + code.len() + 2);
                next.push_str(&current[..target.end_byte]);
                next.push_str("\n\n");
                next.push_str(code);
                next.push_str(&current[target.end_byte..]);
                current = next;
            }
            EditOp::Delete { symbol } => {
                let target = resolve_symbol(&symbols, symbol)?;
                let mut end = target.end_byte;
                // Trim a single trailing newline to avoid leaving awkward blank gaps
                if current[end..].starts_with('\n') {
                    end += 1;
                }
                let mut next = String::with_capacity(current.len());
                next.push_str(&current[..target.start_byte]);
                next.push_str(&current[end..]);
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

    // Group batches targeting the same file so sequential edits compose cleanly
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

    if verification_failed {
        return Ok(TransactionResult {
            committed: false,
            dry_run,
            files: staged.into_iter().map(|s| s.result).collect(),
        });
    }

    if dry_run {
        return Ok(TransactionResult {
            committed: false,
            dry_run: true,
            files: staged.into_iter().map(|s| s.result).collect(),
        });
    }

    // Atomic commit with rollback on partial I/O failure
    let mut written: Vec<(&Path, &str)> = Vec::new();
    for item in &staged {
        if let Err(err) = atomic_write(&item.path, &item.updated) {
            for (prev_path, prev_content) in written.into_iter().rev() {
                let _ = atomic_write(prev_path, prev_content);
            }
            return Err(err).with_context(|| {
                format!(
                    "Atomic commit failed on '{}'; rolled back previous files",
                    item.path.display()
                )
            });
        }
        written.push((&item.path, &item.original));
    }

    Ok(TransactionResult {
        committed: true,
        dry_run: false,
        files: staged.into_iter().map(|s| s.result).collect(),
    })
}

fn atomic_write(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = NamedTempFile::new_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    tmp.persist(path).map_err(|e| anyhow::anyhow!(e.error))?;
    Ok(())
}
