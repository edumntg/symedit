mod mcp;
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use ignore::{WalkBuilder, WalkState};
use rayon::prelude::*;
use serde::Serialize;
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use symedit::editor::{
    execute_move, execute_transaction, read_lines_range, EditOp, FileEditBatch, Transaction,
};
use symedit::lang::SupportedLang;
use symedit::symbols::{
    extract_symbols_filtered, extract_symbols_opts, flatten_symbols, resolve_read, Symbol,
};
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
    /// Serve local JSON-RPC over stdio, restricted to a workspace
    Mcp {
        #[arg(long, default_value = ".")]
        root: PathBuf,
    },
    /// Extract structural symbol outline for a file or directory
    Outline {
        path: PathBuf,
    },
    /// Read a specific symbol's full source code
    Read {
        file: PathBuf,
        /// Permit an unambiguous close match for read-only lookup
        #[arg(long)]
        fuzzy: bool,
        #[arg(long)]
        symbol: String,
    },
    /// Read a specific 1-indexed inclusive line range from a file
    Lines {
        file: PathBuf,
        #[arg(long)]
        start: usize,
        #[arg(long)]
        end: usize,
        /// Prefix each line with its 1-indexed line number in text mode
        #[arg(long)]
        number: bool,
    },
    /// Replace a symbol's definition atomically
    Replace {
        file: PathBuf,
        /// Replace just one exact, unique snippet inside the target definition
        #[arg(long)]
        old: Option<String>,
        /// Require the symbol revision returned by read --json.
        #[arg(long)]
        if_match: Option<String>,
        /// Select the unique snippet starting on this absolute line (1-based).
        #[arg(long, requires="old")]
        at_line: Option<usize>,
        /// Decode \n, \r, \t and \\ in --code and --old. Literal by default.
        #[arg(long, requires="code")]
        escaped: bool,
        /// JSON array of lines, relative to the symbol indentation. Retains CRLF.
        #[arg(long, conflicts_with_all=["code","code_file","stdin"])]
        lines_json: Option<String>,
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
    /// Replace a specific 1-indexed inclusive line range atomically with syntax verification
    ReplaceLines {
        file: PathBuf,
        #[arg(long)]
        start: usize,
        #[arg(long)]
        end: usize,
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
    /// Delete a specific 1-indexed inclusive line range atomically with syntax verification
    DeleteLines {
        file: PathBuf,
        #[arg(long)]
        start: usize,
        #[arg(long)]
        end: usize,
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
    /// Move/rename a file OR move a specific symbol between two files with recovery
    Move {
        from: PathBuf,
        to: PathBuf,
        /// Optional qualified symbol ID to move from `from` into `to`
        #[arg(long)]
        symbol: Option<String>,
        #[arg(long)]
        no_verify: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Recover a trusted interrupted transaction from its coordinator directory
    Recover {
        #[arg(default_value = ".")]
        directory: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    /// Apply a recoverable multi-file JSON transaction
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
        /// Bypass incremental mtime/inode syntax cache and re-parse all files cold
        #[arg(long)]
        no_cache: bool,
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
    revision: String,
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
            let files = collect_supported_files_sorted_by_size(&path)?;
            // Only extract doc comments when --json is requested (text outline doesn't emit docs)
            let mut outlines: Vec<FileOutline> = files
                .par_iter()
                .with_max_len(1)
                .filter_map(|p| {
                    let lang = SupportedLang::from_path(p)?;
                    let src = fs::read_to_string(p).ok()?;
                    let symbols = extract_symbols_opts(lang, &src, json).ok()?;
                    Some(FileOutline {
                        file: p.display().to_string(),
                        lang,
                        symbols,
                    })
                })
                .collect();
            outlines.sort_unstable_by(|a, b| a.file.cmp(&b.file));

            let stdout = io::stdout();
            let mut out = BufWriter::with_capacity(65536, stdout.lock());
            if json {
                serde_json::to_writer(&mut out, &outlines)?;
                writeln!(out)?;
            } else {
                for fo in &outlines {
                    writeln!(out, "== {} ==", fo.file)?;
                    write_symbols(&mut out, &fo.symbols, 0)?;
                }
            }
            out.flush()?;
        }
        Commands::Mcp { root } => mcp::serve(&root)?,
        Commands::Read {
            file,
            symbol,
            fuzzy,
        } => {
            let lang = SupportedLang::require_from_path(&file)?;
            let src = fs::read_to_string(&file)
                .with_context(|| format!("Failed to read '{}'", file.display()))?;
            let leaf = symbol
                .rsplit("::")
                .next()
                .unwrap_or(&symbol)
                .rsplit('.')
                .next()
                .unwrap_or(&symbol);
            let symbols = extract_symbols_filtered(lang, &src, false, Some(leaf.as_bytes()))?;
            let all;
            let sym = match resolve_read(&symbols, &symbol, false) {
                Ok(s) => s,
                Err(_) => {
                    all = extract_symbols_opts(lang, &src, false)?;
                    resolve_read(&all, &symbol, fuzzy)?
                }
            };
            if fuzzy && !json && sym.id != symbol {
                eprintln!("Resolved to {}", sym.id);
            }
            let code = &src[sym.start_byte..sym.end_byte];

            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            if json {
                let payload = SymbolReadOut {
                    revision: symedit::replacement::revision(code),
                    file: file.display().to_string(),
                    id: sym.id.clone(),
                    kind: sym.kind.clone(),
                    start_line: sym.start_line,
                    end_line: sym.end_line,
                    code: code.to_string(),
                };
                serde_json::to_writer(&mut out, &payload)?;
                writeln!(out)?;
            } else {
                writeln!(out, "{}", code)?;
            }
            out.flush()?;
        }
        Commands::Lines {
            file,
            start,
            end,
            number,
        } => {
            let res = read_lines_range(&file, start, end)?;
            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            if json {
                serde_json::to_writer(&mut out, &res)?;
                writeln!(out)?;
            } else if number {
                for (offset, line) in res.code.lines().enumerate() {
                    writeln!(out, "{:>5} | {}", start + offset, line)?;
                }
            } else {
                writeln!(out, "{}", res.code)?;
            }
            out.flush()?;
        }
        Commands::Replace {
            file,
            old,
            lines_json,
            if_match,
            at_line,
            escaped,
            symbol,
            code,
            code_file,
            stdin,
            no_verify,
            dry_run,
        } => {
            use symedit::replacement::{decode, Content, ScopedReplace};
            let old = if escaped {
                old.as_deref().map(decode).transpose()?
            } else {
                if old.as_deref().is_some_and(|s| s.contains("\\n") && !s.contains('\n')) {
                    eprintln!("Hint: --old keeps literal backslashes. Use --escaped with --code to decode both arguments.");
                }
                old
            };
            let code = if let Some(json) = lines_json {
                Content::Lines(serde_json::from_str(&json).context("--lines-json expects an array of strings")?)
            } else if escaped {
                anyhow::ensure!(code_file.is_none() && !stdin, "Use only --code with --escaped");
                Content::Text(decode(&code.context("--escaped requires --code")?)?)
            } else {
                Content::Text(load_code(code, code_file, stdin)?)
            };
            let op = EditOp::ScopedReplace(ScopedReplace {symbol, old, at_line, if_match, code});
            let tx = Transaction {edits: vec![FileEditBatch {file, ops: vec![op]}]};
            let res = execute_transaction(&tx, !no_verify, dry_run)?;
            emit_tx_result(&res, json)?;
            if !res.committed && (!dry_run || res.files.iter().any(|f| !f.diagnostics.is_empty())) {
                std::process::exit(2);
            }
        }
        Commands::ReplaceLines {
            file,
            start,
            end,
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
                    ops: vec![EditOp::ReplaceLines {
                        start_line: start,
                        end_line: end,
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
        Commands::DeleteLines {
            file,
            start,
            end,
            no_verify,
            dry_run,
        } => {
            let tx = Transaction {
                edits: vec![FileEditBatch {
                    file,
                    ops: vec![EditOp::DeleteLines {
                        start_line: start,
                        end_line: end,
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
        Commands::Move {
            from,
            to,
            symbol,
            no_verify,
            dry_run,
        } => {
            let res = execute_move(&from, &to, symbol.as_deref(), !no_verify, dry_run)?;
            if json {
                println!("{}", serde_json::to_string(&res)?);
            } else if res.committed {
                match &res.symbol {
                    Some(s) => println!("moved symbol {} ({} -> {})", s, res.from, res.to),
                    None => println!("moved file {} -> {}", res.from, res.to),
                }
            } else if res.dry_run {
                println!("dry-run move {} -> {} (verified={})", res.from, res.to, res.verified);
            } else {
                for d in &res.diagnostics {
                    eprintln!("rejected move:{}:{} [{}] {}", d.line, d.column, d.kind, d.message);
                }
            }
            if !res.committed && !dry_run {
                std::process::exit(2);
            }
        }
        Commands::Recover { directory, dry_run } => {
            let report = symedit::transaction::recover(&directory, dry_run)?;
            if json {
                println!("{}", serde_json::to_string(&report)?);
            } else {
                println!("{} (dry_run={})", report.action, dry_run);
                for file in report.files {
                    println!("  {}", file.display());
                }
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
            let q_bytes = q.as_bytes();
            // Extract shortest identifier fragment for fast pre-AST byte scan
            let prefilter_token = q
                .split("::")
                .flat_map(|s| s.split('.'))
                .max_by_key(|s| s.len())
                .unwrap_or(&q)
                .as_bytes();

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
                    // Fast byte-level case-insensitive pre-filter skips AST parse on ~95% of files!
                    if !prefilter_token.is_empty()
                        && !contains_ascii_icase(src.as_bytes(), prefilter_token)
                    {
                        return vec![];
                    }
                    let Ok(syms) = extract_symbols_opts(lang, &src, false) else {
                        return vec![];
                    };
                    flatten_symbols(&syms)
                        .into_iter()
                        .filter(|s| {
                            let kind_ok = kind.as_deref().map(|k| s.kind == k).unwrap_or(true);
                            let name_ok = contains_ascii_icase(s.id.as_bytes(), q_bytes)
                                || contains_ascii_icase(s.signature.as_bytes(), q_bytes);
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
            hits.sort_unstable_by(|a, b| a.file.cmp(&b.file).then(a.start_line.cmp(&b.start_line)));

            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            if json {
                serde_json::to_writer(&mut out, &hits)?;
                writeln!(out)?;
            } else {
                for h in &hits {
                    writeln!(
                        out,
                        "{}:{}-{} [{}] {} | {}",
                        h.file, h.start_line, h.end_line, h.kind, h.id, h.signature
                    )?;
                }
            }
            out.flush()?;
        }
        Commands::Check { path, no_cache } => {
            let files = collect_supported_files_sorted_by_size(&path)?;
            let cache_path = std::env::temp_dir().join("symedit-check-cache-v2.json");
            let prev_cache: std::collections::HashMap<String, (u64, i64, i64) > = if !no_cache {
                fs::read_to_string(&cache_path)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default()
            } else {
                std::collections::HashMap::new()
            };
            let next_cache: Mutex<std::collections::HashMap<String, (u64, i64, i64)>> =
                Mutex::new(std::collections::HashMap::with_capacity(files.len()));

            let mut results: Vec<FileCheckResult> = files
                .par_iter()
                .with_max_len(1)
                .filter_map(|p| {
                    let lang = SupportedLang::from_path(p)?;
                    let key = p.display().to_string();
                    if !no_cache {
                        if let Ok(meta) = fs::metadata(p) {
                            let sig = file_meta_sig(&meta);
                            if prev_cache.get(&key) == Some(&sig) {
                                next_cache.lock().unwrap().insert(key.clone(), sig);
                                return Some(FileCheckResult {
                                    file: key,
                                    ok: true,
                                    diagnostics: Vec::new(),
                                });
                            }
                        }
                    }
                    let src = fs::read_to_string(p).ok()?;
                    let diagnostics = check_syntax(lang, &src).ok()?;
                    if !no_cache && diagnostics.is_empty() {
                        if let Ok(meta) = fs::metadata(p) {
                            next_cache.lock().unwrap().insert(key.clone(), file_meta_sig(&meta));
                        }
                    }
                    Some(FileCheckResult {
                        file: key,
                        ok: diagnostics.is_empty(),
                        diagnostics,
                    })
                })
                .collect();

            if !no_cache {
                if let Ok(serialized) = serde_json::to_string(&*next_cache.lock().unwrap()) {
                    let _ = fs::write(&cache_path, serialized);
                }
            }

            results.sort_unstable_by(|a, b| a.file.cmp(&b.file));
            let has_errors = results.iter().any(|r| !r.ok);

            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            if json {
                serde_json::to_writer(&mut out, &results)?;
                writeln!(out)?;
            } else {
                for r in &results {
                    if !r.ok {
                        for d in &r.diagnostics {
                            writeln!(
                                out,
                                "{}:{}:{} [{}] {}",
                                r.file, d.line, d.column, d.kind, d.message
                            )?;
                        }
                    }
                }
                if !has_errors {
                    writeln!(out, "ok ({} files checked)", results.len())?;
                }
            }
            out.flush()?;
            if has_errors {
                std::process::exit(2);
            }
        }
    }

    Ok(())
}

/// Fast zero-allocation ASCII case-insensitive substring check using `memchr2` on the first byte.
#[inline]
fn contains_ascii_icase(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    let first_lo = needle_lower[0];
    let first_hi = first_lo.to_ascii_uppercase();
    let rest = &needle_lower[1..];
    let last_start = haystack.len() - needle_lower.len();
    let mut pos = 0;
    while pos <= last_start {
        let Some(off) = memchr::memchr2(first_lo, first_hi, &haystack[pos..=last_start]) else {
            return false;
        };
        let idx = pos + off;
        if haystack[idx + 1..idx + 1 + rest.len()].eq_ignore_ascii_case(rest) {
            return true;
        }
        pos = idx + 1;
    }
    false
}

fn load_code(code: Option<String>, code_file: Option<PathBuf>, use_stdin: bool) -> Result<String> {
    if [code.is_some(), code_file.is_some(), use_stdin]
        .into_iter()
        .filter(|v| *v)
        .count()
        != 1
    {
        bail!("Choose exactly one input: --code, --code-file PATH, or --stdin")
    }
    if let Some(c) = code {
        if c.contains("\\n") && !c.contains('\n') {
            eprintln!("Hint: --code keeps literal backslashes. For multiple lines use --lines-json, --stdin with a quoted heredoc, or --code-file PATH.");
        }
        return Ok(c);
    }
    if let Some(p) = code_file.filter(|p| p != Path::new("-")) {
        return fs::read_to_string(&p)
            .with_context(|| format!("Failed to read code file '{}'", p.display()));
    }
    let mut buf = String::new();
    io::stdin().read_to_string(&mut buf)?;
    Ok(buf)
}

#[cfg(unix)]
fn file_meta_sig(meta: &fs::Metadata) -> (u64, i64, i64) {
    use std::os::unix::fs::MetadataExt;
    (meta.size(), meta.mtime(), meta.mtime_nsec())
}

#[cfg(not(unix))]
fn file_meta_sig(meta: &fs::Metadata) -> (u64, i64, i64) {
    (meta.len(), 0, 0)
}

fn collect_supported_files_sorted_by_size(path: &Path) -> Result<Vec<PathBuf>> {
    let files = collect_supported_files(path)?;
    if files.len() <= 4 {
        return Ok(files);
    }
    let mut sized: Vec<(u64, PathBuf)> = files
        .into_iter()
        .map(|p| {
            let len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            (len, p)
        })
        .collect();
    // Largest files first so Rayon threads start heavy parses immediately without tail stragglers
    sized.sort_unstable_by_key(|item| std::cmp::Reverse(item.0));
    Ok(sized.into_iter().map(|(_, p)| p).collect())
}

fn collect_supported_files(path: &Path) -> Result<Vec<PathBuf>> {
    if path.is_file() {
        SupportedLang::require_from_path(path)?;
        return Ok(vec![path.to_path_buf()]);
    }
    if !path.is_dir() {
        bail!("Path '{}' does not exist", path.display());
    }
    struct LocalBatch<'a> {
        shared: &'a Mutex<Vec<PathBuf>>,
        buf: Vec<PathBuf>,
    }
    impl Drop for LocalBatch<'_> {
        fn drop(&mut self) {
            if !self.buf.is_empty() {
                self.shared.lock().unwrap().append(&mut self.buf);
            }
        }
    }

    let collected: Mutex<Vec<PathBuf>> = Mutex::new(Vec::with_capacity(128));
    WalkBuilder::new(path)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .build_parallel()
        .run(|| {
            let mut batch = LocalBatch {
                shared: &collected,
                buf: Vec::with_capacity(32),
            };
            Box::new(move |entry| {
                if let Ok(e) = entry {
                    if e.file_type().map(|ft| ft.is_file()).unwrap_or(false)
                        && SupportedLang::from_path(e.path()).is_some()
                    {
                        batch.buf.push(e.into_path());
                        if batch.buf.len() >= 64 {
                            batch.shared.lock().unwrap().append(&mut batch.buf);
                        }
                    }
                }
                WalkState::Continue
            })
        });
    let mut files = collected.into_inner().unwrap();
    files.shrink_to_fit();
    Ok(files)
}

fn write_symbols(out: &mut impl Write, symbols: &[Symbol], indent: usize) -> io::Result<()> {
    const PADS: [&str; 6] = ["", "  ", "    ", "      ", "        ", "          "];
    let pad = PADS.get(indent).copied().unwrap_or("            ");
    for s in symbols {
        writeln!(
            out,
            "{}[{}] {} (L{}-L{}): {}",
            pad, s.kind, s.id, s.start_line, s.end_line, s.signature
        )?;
        if !s.children.is_empty() {
            write_symbols(out, &s.children, indent + 1)?;
        }
    }
    Ok(())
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
