use crate::lang::SupportedLang;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use tree_sitter::{Node, Tree};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyntaxDiagnostic {
    pub line: usize,
    pub column: usize,
    pub kind: String,
    pub message: String,
    pub snippet: String,
}

#[inline]
pub fn parse_source(lang: SupportedLang, source: &str) -> Result<Tree> {
    lang.parse_pooled(source)
}

pub fn check_syntax(lang: SupportedLang, source: &str) -> Result<Vec<SyntaxDiagnostic>> {
    let tree = lang.parse_pooled(source)?;
    let root = tree.root_node();
    if !root.has_error() {
        return Ok(Vec::new());
    }
    let mut diagnostics = Vec::new();
    collect_errors(root, source, &mut diagnostics);
    Ok(diagnostics)
}

fn collect_errors(node: Node, source: &str, out: &mut Vec<SyntaxDiagnostic>) {
    if node.is_error() {
        let start = node.start_position();
        let snippet = snippet_for_node(node, source);
        out.push(SyntaxDiagnostic {
            line: start.row + 1,
            column: start.column + 1,
            kind: "syntax_error".to_string(),
            message: format!("Unexpected syntax near '{}'", snippet),
            snippet,
        });
        return;
    }

    if node.is_missing() {
        let start = node.start_position();
        out.push(SyntaxDiagnostic {
            line: start.row + 1,
            column: start.column + 1,
            kind: "missing_token".to_string(),
            message: format!("Missing expected token '{}'", node.kind()),
            snippet: line_at(source, start.row),
        });
        return;
    }

    if node.has_error() {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.has_error() || child.is_error() || child.is_missing() {
                collect_errors(child, source, out);
            }
        }
    }
}

fn snippet_for_node(node: Node, source: &str) -> String {
    let text = node.utf8_text(source.as_bytes()).unwrap_or("");
    let mut compact = String::with_capacity(text.len().min(84));
    for word in text.split_whitespace() {
        if !compact.is_empty() {
            compact.push(' ');
        }
        compact.push_str(word);
        if compact.len() > 80 {
            let mut cut = 80;
            while cut > 0 && !compact.is_char_boundary(cut) {
                cut -= 1;
            }
            compact.truncate(cut);
            compact.push_str("...");
            return compact;
        }
    }
    if compact.is_empty() {
        line_at(source, node.start_position().row)
    } else {
        compact
    }
}

fn line_at(source: &str, row: usize) -> String {
    source
        .lines()
        .nth(row)
        .unwrap_or("")
        .trim()
        .chars()
        .take(80)
        .collect()
}
