//! Small, local MCP stdio server. Only existing files under the configured
//! directory may be read or edited. No shell, network or arbitrary paths.
use anyhow::{bail, ensure, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Component, Path, PathBuf},
};
use symedit::{
    editor::{apply_ops_in_memory, execute_transaction, EditOp, FileEditBatch, Transaction},
    lang::SupportedLang,
    symbols::{extract_symbols_opts, resolve_read, suggestions},
};

fn schemas() -> Value {
    let common = json!({"file":{"type":"string","description":"Workspace-relative source file"},"symbol":{"type":"string","description":"Qualified symbol id"}});
    let mut read = common.clone();
    read["fuzzy"] = json!({"type":"boolean","default":false});
    let mut edit = common;
    edit["code"] = json!({"type":"string","description":"New content, with real line breaks"});
    edit["old"] = json!({"type":"string","minLength":1,"description":"Unique literal within the definition. Omit to replace the whole definition."});
    edit["at_line"] = json!({"type":"integer","minimum":1,"description":"Absolute start line of the exact old snippet"});
    edit["if_match"] =
        json!({"type":"string","description":"Require revision returned by read or preview"});
    let preview_args = edit.clone();
    edit["dry_run"] = json!({"type":"boolean","default":true});
    json!({"tools":[
        {"name":"symedit_read","description":"Read a symbol. A missing symbol returns ranked suggestions.","inputSchema":{"type":"object","properties":read,"required":["file","symbol"],"additionalProperties":false},"annotations":{"readOnlyHint":true}},
        {"name":"symedit_preview","description":"Validate an exact edit in memory. Returns original and replacement text for review. Never writes.","inputSchema":{"type":"object","properties":preview_args,"required":["file","symbol","code"],"additionalProperties":false},"annotations":{"readOnlyHint":true,"openWorldHint":false}},
        {"name":"symedit_replace","description":"Preview a syntax-checked exact symbol or snippet edit. Set dry_run to false to write.","inputSchema":{"type":"object","properties":edit,"required":["file","symbol","code"],"additionalProperties":false},"annotations":{"readOnlyHint":false,"destructiveHint":true,"openWorldHint":false}}
    ]})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    file: PathBuf,
    symbol: String,
    #[serde(default)]
    fuzzy: bool,
}
fn preview() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    file: PathBuf,
    symbol: String,
    code: String,
    old: Option<String>,
    at_line: Option<usize>,
    if_match: Option<String>,
    #[serde(default = "preview")]
    dry_run: bool,
}

fn local(root: &Path, file: &Path) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in file.components() {
        match part {
            Component::Normal(p) => {
                ensure!(
                    !p.eq_ignore_ascii_case(".git"),
                    "Repository metadata is out of scope"
                );
                path.push(p);
                ensure!(
                    !fs::symlink_metadata(&path)?.is_symlink(),
                    "Refusing a symlink"
                );
            }
            Component::CurDir => (),
            _ => bail!("Expected a relative workspace path"),
        }
    }
    let path = path.canonicalize()?;
    ensure!(
        path.starts_with(root) && path.is_file(),
        "Outside workspace or not a file"
    );
    Ok(path)
}

fn invoke(root: &Path, params: &Value) -> Result<(Value, bool)> {
    let args = params["arguments"].clone();
    match params["name"].as_str() {
        Some("symedit_read") => {
            let a: ReadArgs = serde_json::from_value(args)?;
            let path = local(root, &a.file)?;
            let lang = SupportedLang::require_from_path(&path)?;
            let src = fs::read_to_string(path)?;
            let syms = extract_symbols_opts(lang, &src, false)?;
            match resolve_read(&syms, &a.symbol, a.fuzzy) {
                Ok(s) => Ok((
                    json!({"id":s.id,"revision":symedit::replacement::revision(&src[s.start_byte..s.end_byte]),"start_line":s.start_line,"end_line":s.end_line,"code":&src[s.start_byte..s.end_byte]}),
                    false,
                )),
                Err(err) => Ok((
                    json!({"error":err.to_string(),"suggestions":suggestions(&syms,&a.symbol).iter().map(|s|&s.id).collect::<Vec<_>>()}),
                    true,
                )),
            }
        }
        Some(tool @ ("symedit_preview" | "symedit_replace")) => {
            let readonly = tool == "symedit_preview";
            ensure!(
                !readonly || args.get("dry_run").is_none(),
                "Preview never accepts dry_run"
            );
            ensure!(
                !args.get("old").is_some_and(Value::is_null),
                "Omit old or specify a non-empty string"
            );
            ensure!(
                ["at_line", "if_match"]
                    .iter()
                    .all(|k| !args.get(k).is_some_and(Value::is_null)),
                "Omit unused selectors instead of null"
            );
            let EditArgs {
                file,
                symbol,
                code,
                old,
                at_line,
                if_match,
                dry_run,
            } = serde_json::from_value(args)?;
            let file = local(root, &file)?;
            let lookup = readonly.then(|| symbol.clone());
            use symedit::replacement::{Content, ScopedReplace};
            let op = EditOp::ScopedReplace(ScopedReplace {
                symbol,
                old,
                at_line,
                if_match,
                code: Content::Text(code),
            });
            if let Some(lookup) = lookup {
                // This tool has no path to a filesystem write, even on invalid input.
                let lang = SupportedLang::require_from_path(&file)?;
                let src = fs::read_to_string(&file)?;
                let updated = apply_ops_in_memory(lang, &src, std::slice::from_ref(&op))?;
                let diagnostics = symedit::verify::check_syntax(lang, &updated)?;
                let syms = extract_symbols_opts(lang, &src, false)?;
                let target = symedit::symbols::resolve_symbol(&syms, &lookup)?;
                let before = &src[target.start_byte..target.end_byte];
                let after =
                    &updated[target.start_byte..updated.len() - (src.len() - target.end_byte)];
                return Ok((
                    json!({"id":target.id, "start_line":target.start_line, "before":before,"revision":symedit::replacement::revision(before),"after":after,
                    "verified":diagnostics.is_empty(),"diagnostics":diagnostics,"committed":false}),
                    !diagnostics.is_empty(),
                ));
            }
            let tx = Transaction {
                edits: vec![FileEditBatch {
                    file,
                    ops: vec![op],
                }],
            };
            let result = execute_transaction(&tx, true, dry_run)?;
            Ok((serde_json::to_value(&result)?, !result.files[0].verified))
        }
        _ => bail!("Unknown tool"),
    }
}
fn error(id: &Value, code: i64, msg: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":msg}})
}
fn dispatch(root: &Path, line: &str, ready: &mut bool) -> Option<Value> {
    let Ok(q) = serde_json::from_str::<Value>(line) else {
        return Some(error(&Value::Null, -32700, "Parse error"));
    };
    let id = &q["id"];
    if q["jsonrpc"] != "2.0"
        || !q["method"].is_string()
        || !(id.is_null() || id.is_string() || id.is_number())
    {
        return Some(error(&Value::Null, -32600, "Invalid request"));
    }
    // Notifications are never allowed to trigger mutations.
    if id.is_null() {
        return None;
    }
    let result = match q["method"].as_str()? {
        "initialize" => {
            let version = match q["params"]["protocolVersion"].as_str() {
                Some("2025-06-18") => "2025-06-18",
                _ => "2025-11-25",
            };
            *ready = true;
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"symedit","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        _ if !*ready => return Some(error(id, -32002, "Initialize first")),
        "tools/list" => schemas(),
        "tools/call" => {
            let (body, failed) = invoke(root, &q["params"])
                .unwrap_or_else(|e| (json!({"error":format!("{e:#}")}), true));
            json!({"isError":failed,"content":[{"type":"text","text":body.to_string()}],"structuredContent":body})
        }
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}

pub fn serve(root: &Path) -> Result<()> {
    let root = root.canonicalize()?;
    ensure!(root.is_dir(), "Workspace must be a directory");
    let mut out = io::stdout().lock();
    let mut ready = false;
    for line in io::stdin().lock().lines() {
        if let Some(answer) = dispatch(&root, &line?, &mut ready) {
            writeln!(out, "{answer}")?;
            out.flush()?;
        }
    }
    Ok(())
}
