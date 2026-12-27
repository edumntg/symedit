use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use ignore::WalkBuilder;
use rayon::prelude::*;
use serde::Serialize;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use symedit::editor::{execute_transaction, EditOp, FileEditBatch, Transaction};
use symedit::lang::SupportedLang;
use symedit::symbols::{extract_symbols, flatten_symbols, resolve_symbol, Symbol};
use symedit::verify::{check_syntax, SyntaxDiagnostic};

#[derive(Parser)]
#[command(
    name = "symedit",
    version,
    about = "Semantic AST code explorer and atomic editor built for AI agents"
)]
struct Cli {
    /// Emit machine-readable compact JSON
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Extract structural symbol outline for a file or directory
    Outline {
        path: PathBuf,
    },
    /// Read a specific symbol's full source code
    Read {
        file: PathBuf,
        #[arg(long)]
        symbol: String,
    },
    /// Replace a symbol's definition atomically
    Replace {
        file: PathBuf,
        #[arg(long)]
        symbol: String,
        #[arg(long)]
        code: Option<String>,
        #[arg(long)]
        code_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        no_verify: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Insert code before or after a symbol
    Insert {
        file: PathBuf,
        #[arg(long, conflicts_with = "after")]
        before: Option<String>,
        #[arg(long, conflicts_with = "before")]
        after: Option<String>,
        #[arg(long)]
        code: Option<String>,
        #[arg(long)]
        code_file: Option<PathBuf>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        no_verify: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Delete a symbol atomically
    Delete {
        file: PathBuf,
        #[arg(long)]
        symbol: String,
        #[arg(long)]
        no_verify: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply an atomic multi-file JSON transaction
    Apply {
        #[arg(long)]
        tx: PathBuf,
        #[arg(long)]
        no_verify: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Search symbols across a file or repository
    Search {
        path: PathBuf,
        #[arg(long)]
        query: String,
        #[arg(long)]
        kind: Option<String>,
    },
    /// Fast tree-sitter syntax verification on a file or directory
    Check {
        path: PathBuf,
    },
}

#[derive(Serialize)]
struct FileOutline {
    file: String,
    lang: SupportedLang,
    symbols: Vec<Symbol>,
}

#[derive(Serialize)]
struct SymbolReadOut {
    file: String,
    id: String,
    kind: String,
    start_line: usize,
    end_line: usize,
    code: String,
}

#[derive(Serialize)]
struct SearchHit {
    file: String,
    id: String,
    kind: String,
    signature: String,
    start_line: usize,
    end_line: usize,
}

#[derive(Serialize)]
struct FileCheckResult {
    file: String,
    ok: bool,
    diagnostics: Vec<SyntaxDiagnostic>,
}

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {:#}", err);
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let json = cli.json;

    match cli.command {
        Commands::Outline { path } => {
            let files = collect_supported_files(&path)?;
            let mut outlines: Vec<FileOutline> = files
                .par_iter()
                .filter_map(|p| {
                    let lang = SupportedLang::from_path(p)?;
                    let src = fs::read_to_string(p).ok()?;
                    let symbols = extract_symbols(lang, &src).ok()?;
                    Some(FileOutline {
                        file: p.display().to_string(),
                        lang,
                        symbols,
                    })
                })
                .collect();
            outlines.sort_by(|a, b| a.file.cmp(&b.file));

            if json {
                println!("{}", serde_json::to_string(&outlines)?);
            } else {
                for fo in &outlines {
                    println!("== {} ==", fo.file);
                    print_symbols(&fo.symbols, 0);
                }
            }
        }
        Commands::Read { file, symbol } => {
            let lang = SupportedLang::require_from_path(&file)?;
            let src = fs::read_to_string(&file)
                .with_context(|| format!("Failed to read '{}'", file.display()))?;
            let symbols = extract_symbols(lang, &src)?;
            let sym = resolve_symbol(&symbols, &symbol)?;
            let code = src[sym.start_byte..sym.end_byte].to_string();

            if json {
                let out = SymbolReadOut {
                    file: file.display().to_string(),
                    id: sym.id.clone(),
                    kind: sym.kind.clone(),
                    start_line: sym.start_line,
                    end_line: sym.end_line,
                    code,
                };
                println!("{}", serde_json::to_string(&out)?);
            } else {
                println!("{}", code);
            }
        }
        Commands::Replace {
            file,
            symbol,
            code,
            code_file,
            stdin,
            no_verify,
            dry_run,
        } => {
            let new_code = load_code(code, code_file, stdin)?;
            let tx = Transaction {
                edits: vec![FileEditBatch {
                    file,
                    ops: vec![EditOp::Replace {
                        symbol,
                        code: new_code,
                    }],
                }],
            };
            let res = execute_transaction(&tx, !no_verify, dry_run)?;
            emit_tx_result(&res, json)?;
            if !res.committed && !dry_run {
                std::process::exit(2);
            }
        }
        Commands::Insert {
            file,
            before,
            after,
            code,
            code_file,
            stdin,
            no_verify,
            dry_run,
        } => {
            let new_code = load_code(code, code_file, stdin)?;
            let op = match (before, after) {
                (Some(sym), None) => EditOp::InsertBefore {
                    symbol: sym,
                    code: new_code,
                },
                (None, Some(sym)) => EditOp::InsertAfter {
                    symbol: sym,
                    code: new_code,
                },
                _ => bail!("Specify either --before <symbol> or --after <symbol>"),
            };
            let tx = Transaction {
                edits: vec![FileEditBatch {
                    file,
                    ops: vec![op],
                }],
            };
            let res = execute_transaction(&tx, !no_verify, dry_run)?;
            emit_tx_result(&res, json)?;
            if !res.committed && !dry_run {
                std::process::exit(2);
            }
        }
        Commands::Delete {
            file,
            symbol,
            no_verify,
            dry_run,
        } => {
            let tx = Transaction {
                edits: vec![FileEditBatch {
                    file,
                    ops: vec![EditOp::Delete { symbol }],
                }],
            };
            let res = execute_transaction(&tx, !no_verify, dry_run)?;
            emit_tx_result(&res, json)?;
            if !res.committed && !dry_run {
                std::process::exit(2);
            }
        }
        Commands::Apply {
            tx,
            no_verify,
            dry_run,
        } => {
            let raw_json = fs::read_to_string(&tx)
                .with_context(|| format!("Failed to read transaction '{}'", tx.display()))?;
            let parsed: Transaction = serde_json::from_str(&raw_json)
                .with_context(|| format!("Invalid transaction JSON in '{}'", tx.display()))?;
            let res = execute_transaction(&parsed, !no_verify, dry_run)?;
            emit_tx_result(&res, json)?;
            if !res.committed && !dry_run {
                std::process::exit(2);
            }
        }
        Commands::Search { path, query, kind } => {
            let q = query.to_ascii_lowercase();
            let files = collect_supported_files(&path)?;
            let mut hits: Vec<SearchHit> = files
                .par_iter()
                .flat_map(|p| {
                    let Some(lang) = SupportedLang::from_path(p) else {
                        return vec![];
                    };
                    let Ok(src) = fs::read_to_string(p) else {
                        return vec![];
                    };
                    let Ok(syms) = extract_symbols(lang, &src) else {
                        return vec![];
                    };
                    flatten_symbols(&syms)
                        .into_iter()
                        .filter(|s| {
                            let kind_ok = kind.as_deref().map(|k| s.kind == k).unwrap_or(true);
                            let name_ok = s.id.to_ascii_lowercase().contains(&q)
                                || s.signature.to_ascii_lowercase().contains(&q);
                            kind_ok && name_ok
                        })
                        .map(|s| SearchHit {
                            file: p.display().to_string(),
                            id: s.id.clone(),
                            kind: s.kind.clone(),
                            signature: s.signature.clone(),
                            start_line: s.start_line,
                            end_line: s.end_line,
                        })
                        .collect::<Vec<_>>()
                })
                .collect();
            hits.sort_by(|a, b| a.file.cmp(&b.file).then(a.start_line.cmp(&b.start_line)));

            if json {
                println!("{}", serde_json::to_string(&hits)?);
            } else {
                for h in &hits {
                    println!(
                        "{}:{}-{} [{}] {} | {}",
                        h.file, h.start_line, h.end_line, h.kind, h.id, h.signature
                    );
                }
            }
        }
        Commands::Check { path } => {
            let files = collect_supported_files(&path)?;
            let mut results: Vec<FileCheckResult> = files
                .par_iter()
                .filter_map(|p| {
                    let lang = SupportedLang::from_path(p)?;
                    let src = fs::read_to_string(p).ok()?;
                    let diagnostics = check_syntax(lang, &src).ok()?;
                    Some(FileCheckResult {
                        file: p.display().to_string(),
                        ok: diagnostics.is_empty(),
                        diagnostics,
                    })
                })
                .collect();
            results.sort_by(|a, b| a.file.cmp(&b.file));
            let has_errors = results.iter().any(|r| !r.ok);

            if json {
                println!("{}", serde_json::to_string(&results)?);
            } else {
                for r in &results {
                    if !r.ok {
                        for d in &r.diagnostics {
                            println!("{}:{}:{} [{}] {}", r.file, d.line, d.column, d.kind, d.message);
                        }
                    }
                }
                if !has_errors {
                    println!("ok ({} files checked)", results.len());
                }
            }
            if has_errors {
                std::process::exit(2);
            }
        }
    }

    Ok(())
}

fn load_code(code: Option<String>, code_file: Option<PathBuf>, use_stdin: bool) -> Result<String> {
    if let Some(c) = code {
        return Ok(c);
    }
    if let Some(p) = code_file {
        return fs::read_to_string(&p)
            .with_context(|| format!("Failed to read code file '{}'", p.display()));
    }
    if use_stdin {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        return Ok(buf);
    }
    bail!("Provide code via --code, --code-file, or --stdin")
}

fn collect_supported_files(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        SupportedLang::require_from_path(path)?;
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        bail!("Path '{}' does not exist", path.display());
    }
    let mut files = Vec::new();
    for entry in WalkBuilder::new(path).build().flatten() {
        let p = entry.path();
        if p.is_file() && SupportedLang::from_path(p).is_some() {
            files.push(p.to_path_buf());
        }
    }
    Ok(files)
}

fn print_symbols(symbols: &[Symbol], indent: usize) {
    let pad = "  ".repeat(indent);
    for s in symbols {
        println!(
            "{}[{}] {} (L{}-L{}): {}",
            pad, s.kind, s.id, s.start_line, s.end_line, s.signature
        );
        if !s.children.is_empty() {
            print_symbols(&s.children, indent + 1);
        }
    }
}

fn emit_tx_result(res: &symedit::editor::TransactionResult, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(res)?);
    } else if res.committed {
        for f in &res.files {
            println!(
                "committed {} ({} ops, {} -> {} bytes)",
                f.file, f.ops_applied, f.bytes_before, f.bytes_after
            );
        }
    } else if res.dry_run {
        for f in &res.files {
            println!(
                "dry-run {} ({} ops, verified={}, diagnostics={})",
                f.file,
                f.ops_applied,
                f.verified,
                f.diagnostics.len()
            );
        }
    } else {
        for f in &res.files {
            for d in &f.diagnostics {
                eprintln!(
                    "rejected {}:{}:{} [{}] {}",
                    f.file, d.line, d.column, d.kind, d.message
                );
            }
        }
    }
    Ok(())
}
