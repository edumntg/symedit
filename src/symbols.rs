use crate::lang::SupportedLang;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Symbol {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub children: Vec<Symbol>,
}

pub fn extract_symbols(lang: SupportedLang, source: &str) -> Result<Vec<Symbol>> {
    extract_symbols_opts(lang, source, true)
}

pub fn extract_symbols_opts(
    lang: SupportedLang,
    source: &str,
    include_docs: bool,
) -> Result<Vec<Symbol>> {
    extract_symbols_filtered(lang, source, include_docs, None)
}

pub fn extract_symbols_filtered(
    lang: SupportedLang,
    source: &str,
    include_docs: bool,
    must_contain: Option<&[u8]>,
) -> Result<Vec<Symbol>> {
    let tree = lang.parse_skeleton(source, must_contain)?;
    let root = tree.root_node();
    let mut symbols = Vec::with_capacity(16);
    visit_node(lang, root, source, None, include_docs, &mut symbols);
    Ok(symbols)
}

pub fn flatten_symbols(symbols: &[Symbol]) -> Vec<&Symbol> {
    let mut out = Vec::with_capacity(symbols.len() * 2);
    flatten_into(symbols, &mut out);
    out
}

fn flatten_into<'a>(symbols: &'a [Symbol], out: &mut Vec<&'a Symbol>) {
    for s in symbols {
        out.push(s);
        if !s.children.is_empty() {
            flatten_into(&s.children, out);
        }
    }
}

#[inline]
fn ids_match_normalized(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    // Compare treating "::" and "." equivalently without heap allocation
    let mut ia = a.split("::").flat_map(|p| p.split('.'));
    let mut ib = b.split("::").flat_map(|p| p.split('.'));
    loop {
        match (ia.next(), ib.next()) {
            (Some(pa), Some(pb)) if pa == pb => continue,
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Rank likely targets without changing the identity used for mutations.
pub fn suggestions<'a>(symbols: &'a [Symbol], query: &str) -> Vec<&'a Symbol> {
    let mut ranked = ranked_candidates(symbols, query);
    ranked.truncate(5);
    ranked.into_iter().map(|(_, s)| s).collect()
}

fn ranked_candidates<'a>(symbols: &'a [Symbol], query: &str) -> Vec<(usize, &'a Symbol)> {
    let normalize = |s: &str| s.replace("::", ".").to_lowercase();
    if query.is_empty() || query.len() > 256 {
        return vec![];
    }
    let id = normalize(query);
    let leaf = id.rsplit('.').next().unwrap();
    let mut results: Vec<_> = flatten_symbols(symbols)
        .into_iter()
        .filter(|s| s.id.len() <= 512)
        .map(|s| {
            let by_id = strsim::levenshtein(&id, &normalize(&s.id));
            let by_name = strsim::levenshtein(leaf, &normalize(&s.name));
            (by_id.min(by_name), s)
        })
        .collect();
    results.sort_by(|(a, x), (b, y)| (a, &x.id, x.start_byte).cmp(&(b, &y.id, y.start_byte)));
    results
}

/// Approximation is opt-in for reads only. Never guess between equally likely definitions.
pub fn resolve_read<'a>(symbols: &'a [Symbol], query: &str, fuzzy: bool) -> Result<&'a Symbol> {
    let exact = resolve_symbol(symbols, query);
    if exact.is_ok() || !fuzzy {
        return exact;
    }
    let ranked = ranked_candidates(symbols, query);
    if let Some(&(distance, best)) = ranked.first() {
        if distance <= (best.name.chars().count() / 3).clamp(1, 3)
            && ranked.get(1).is_none_or(|(d, _)| *d > distance)
        {
            return Ok(best);
        }
    }
    exact
}

pub fn resolve_symbol<'a>(symbols: &'a [Symbol], query: &str) -> Result<&'a Symbol> {
    let flat = flatten_symbols(symbols);

    // 1. Exact or separator-normalized ID match
    let mut first_exact: Option<&Symbol> = None;
    let mut ambiguous_exact: Vec<&str> = Vec::new();
    for &s in &flat {
        if ids_match_normalized(&s.id, query) {
            if let Some(prev) = first_exact {
                if ambiguous_exact.is_empty() {
                    ambiguous_exact.push(&prev.id);
                }
                ambiguous_exact.push(&s.id);
            } else {
                first_exact = Some(s);
            }
        }
    }
    if !ambiguous_exact.is_empty() {
        bail!(
            "Ambiguous symbol '{}'. Matches: {}",
            query,
            ambiguous_exact.join(", ")
        );
    }
    if let Some(hit) = first_exact {
        return Ok(hit);
    }

    // 2. Short name match
    let mut first_name: Option<&Symbol> = None;
    let mut ambiguous_name: Vec<&str> = Vec::new();
    for &s in &flat {
        if s.name == query {
            if let Some(prev) = first_name {
                if ambiguous_name.is_empty() {
                    ambiguous_name.push(&prev.id);
                }
                ambiguous_name.push(&s.id);
            } else {
                first_name = Some(s);
            }
        }
    }
    if !ambiguous_name.is_empty() {
        bail!(
            "Ambiguous symbol '{}'. Specify qualified id from: {}",
            query,
            ambiguous_name.join(", ")
        );
    }
    if let Some(hit) = first_name {
        return Ok(hit);
    }

    let available: Vec<&str> = suggestions(symbols, query)
        .into_iter()
        .map(|s| s.id.as_str())
        .collect();
    bail!(
        "Symbol '{}' not found. Closest symbols: [{}]",
        query,
        available.join(", ")
    );
}

fn visit_node(
    lang: SupportedLang,
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    include_docs: bool,
    out: &mut Vec<Symbol>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match lang {
            SupportedLang::Rust => visit_rust_node(child, source, parent_id, include_docs, out),
            SupportedLang::Python => visit_python_node(child, source, parent_id, include_docs, out),
            SupportedLang::JavaScript | SupportedLang::TypeScript | SupportedLang::Tsx => {
                visit_js_ts_node(lang, child, source, parent_id, include_docs, out)
            }
            SupportedLang::Go => visit_go_node(child, source, parent_id, include_docs, out),
        }
    }
}

#[inline]
fn qualify(lang: SupportedLang, parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(p) => {
            let sep = lang.separator();
            let mut s = String::with_capacity(p.len() + sep.len() + name.len());
            s.push_str(p);
            s.push_str(sep);
            s.push_str(name);
            s
        }
        None => name.to_string(),
    }
}

#[inline]
fn text_of<'a>(node: Node, source: &'a str) -> &'a str {
    &source[node.start_byte()..node.end_byte()]
}

/// Collapse whitespace in a single pass with zero intermediate Vec allocations.
fn collapse_ws_trimmed(raw: &str, max_len: usize, strip_colon: bool) -> String {
    let mut out = String::with_capacity(raw.len().min(max_len + 4));
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() > max_len {
            let mut cut = max_len;
            while cut > 0 && !out.is_char_boundary(cut) {
                cut -= 1;
            }
            out.truncate(cut);
            out.push_str("...");
            return out;
        }
    }
    while out.ends_with('{') || out.ends_with(' ') || (strip_colon && out.ends_with(':')) {
        out.pop();
    }
    out
}

fn extract_signature(
    node: Node,
    source: &str,
    body_field: Option<&str>,
    strip_colon: bool,
) -> String {
    let raw = if let Some(field) = body_field {
        if let Some(body) = node.child_by_field_name(field) {
            &source[node.start_byte()..body.start_byte()]
        } else {
            text_of(node, source).lines().next().unwrap_or("")
        }
    } else {
        text_of(node, source).lines().next().unwrap_or("")
    };
    collapse_ws_trimmed(raw, 160, strip_colon)
}

fn extract_preceding_doc(node: Node, source: &str) -> Option<String> {
    let mut prev = node.prev_sibling();
    let mut earliest_doc: Option<&str> = None;
    while let Some(p) = prev {
        let k = p.kind();
        if k == "line_comment" || k == "block_comment" || k == "comment" {
            let t = text_of(p, source).trim();
            if t.starts_with("///")
                || t.starts_with("/**")
                || t.starts_with('#')
                || t.starts_with("//")
            {
                earliest_doc = Some(t);
                prev = p.prev_sibling();
                continue;
            }
        }
        break;
    }
    let raw = earliest_doc?;
    let first = raw
        .lines()
        .next()
        .unwrap_or("")
        .trim_start_matches("///")
        .trim_start_matches("//")
        .trim_start_matches("/**")
        .trim_start_matches('#')
        .trim_end_matches("*/")
        .trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn make_symbol(
    lang: SupportedLang,
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    name: String,
    kind: &str,
    signature: String,
    include_docs: bool,
    children: Vec<Symbol>,
) -> Symbol {
    let id = qualify(lang, parent_id, &name);
    Symbol {
        id,
        name,
        kind: kind.to_string(),
        signature,
        doc: if include_docs {
            extract_preceding_doc(node, source)
        } else {
            None
        },
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        children,
    }
}

fn visit_rust_node(
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    include_docs: bool,
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "function_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = if parent_id.is_some() { "method" } else { "fn" };
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    SupportedLang::Rust,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item" | "static_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = node.kind().trim_end_matches("_item");
                let sig = extract_signature(node, source, Some("body"), false);
                let mut children = Vec::new();
                if node.kind() == "trait_item" {
                    if let Some(body) = node.child_by_field_name("body") {
                        let id = qualify(SupportedLang::Rust, parent_id, &name);
                        visit_node(
                            SupportedLang::Rust,
                            body,
                            source,
                            Some(&id),
                            include_docs,
                            &mut children,
                        );
                    }
                }
                out.push(make_symbol(
                    SupportedLang::Rust,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    include_docs,
                    children,
                ));
            }
        }
        "mod_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), false);
                let mut children = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    let id = qualify(SupportedLang::Rust, parent_id, &name);
                    visit_node(
                        SupportedLang::Rust,
                        body,
                        source,
                        Some(&id),
                        include_docs,
                        &mut children,
                    );
                }
                out.push(make_symbol(
                    SupportedLang::Rust,
                    node,
                    source,
                    parent_id,
                    name,
                    "mod",
                    sig,
                    include_docs,
                    children,
                ));
            }
        }
        "impl_item" => {
            let type_name = node
                .child_by_field_name("type")
                .map(|n| collapse_ws_trimmed(text_of(n, source), 120, false))
                .unwrap_or_else(|| "impl".to_string());
            let trait_name = node
                .child_by_field_name("trait")
                .map(|n| collapse_ws_trimmed(text_of(n, source), 120, false));
            let display_name = match trait_name {
                Some(t) => format!("{} for {}", t, type_name),
                None => type_name.clone(),
            };
            let sig = extract_signature(node, source, Some("body"), false);
            let mut children = Vec::new();
            let child_parent = qualify(SupportedLang::Rust, parent_id, &type_name);
            if let Some(body) = node.child_by_field_name("body") {
                visit_node(
                    SupportedLang::Rust,
                    body,
                    source,
                    Some(&child_parent),
                    include_docs,
                    &mut children,
                );
            }
            out.push(make_symbol(
                SupportedLang::Rust,
                node,
                source,
                parent_id,
                display_name,
                "impl",
                sig,
                include_docs,
                children,
            ));
        }
        _ => {}
    }
}

fn visit_python_node(
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    include_docs: bool,
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "decorated_definition" => {
            if let Some(def) = node.child_by_field_name("definition") {
                let mut inner = Vec::new();
                visit_python_node(def, source, parent_id, include_docs, &mut inner);
                for mut sym in inner {
                    sym.start_byte = node.start_byte();
                    sym.start_line = node.start_position().row + 1;
                    out.push(sym);
                }
            }
        }
        "function_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = if parent_id.is_some() { "method" } else { "fn" };
                let sig = extract_signature(node, source, Some("body"), true);
                out.push(make_symbol(
                    SupportedLang::Python,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "class_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), true);
                let mut children = Vec::new();
                let id = qualify(SupportedLang::Python, parent_id, &name);
                if let Some(body) = node.child_by_field_name("body") {
                    visit_node(
                        SupportedLang::Python,
                        body,
                        source,
                        Some(&id),
                        include_docs,
                        &mut children,
                    );
                }
                out.push(make_symbol(
                    SupportedLang::Python,
                    node,
                    source,
                    parent_id,
                    name,
                    "class",
                    sig,
                    include_docs,
                    children,
                ));
            }
        }
        _ => {}
    }
}

fn visit_js_ts_node(
    lang: SupportedLang,
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    include_docs: bool,
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "export_statement" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                let mut inner = Vec::new();
                visit_js_ts_node(lang, child, source, parent_id, include_docs, &mut inner);
                for mut sym in inner {
                    // A single declaration owns its export. A declarator in a list
                    // must never consume the prefix or any of its siblings.
                    if sym.start_byte == child.start_byte() {
                        sym.start_byte = node.start_byte();
                        sym.start_line = node.start_position().row + 1;
                    }
                    out.push(sym);
                }
            }
        }
        "function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "fn",
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), false);
                let mut children = Vec::new();
                let id = qualify(lang, parent_id, &name);
                if let Some(body) = node.child_by_field_name("body") {
                    visit_node(lang, body, source, Some(&id), include_docs, &mut children);
                }
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "class",
                    sig,
                    include_docs,
                    children,
                ));
            }
        }
        "method_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "method",
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "interface_declaration" | "type_alias_declaration" | "enum_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = match node.kind() {
                    "interface_declaration" => "interface",
                    "type_alias_declaration" => "type",
                    _ => "enum",
                };
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            let shared = node.named_children(&mut node.walk())
                .filter(|x| x.kind() == "variable_declarator").nth(1).is_some();
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "variable_declarator" {
                    if let (Some(name_node), Some(val)) = (
                        child.child_by_field_name("name"),
                        child.child_by_field_name("value"),
                    ) {
                        if val.kind() == "arrow_function" || val.kind() == "function_expression" {
                            let name = text_of(name_node, source).to_string();
                            let node = if shared { child } else { node };
                            let sig = extract_signature(node, source, None, false);
                            out.push(make_symbol(
                                lang,
                                node,
                                source,
                                parent_id,
                                name,
                                "fn",
                                sig,
                                include_docs,
                                vec![],
                            ));
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn visit_go_node(
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    include_docs: bool,
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    SupportedLang::Go,
                    node,
                    source,
                    parent_id,
                    name,
                    "fn",
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "method_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let recv = node
                    .child_by_field_name("receiver")
                    .map(|r| {
                        text_of(r, source)
                            .trim_matches(|c| c == '(' || c == ')' || c == ' ')
                            .split_whitespace()
                            .last()
                            .unwrap_or("")
                            .trim_start_matches('*')
                            .to_string()
                    })
                    .filter(|s| !s.is_empty());
                let sig = extract_signature(node, source, Some("body"), false);
                out.push(make_symbol(
                    SupportedLang::Go,
                    node,
                    source,
                    recv.as_deref().or(parent_id),
                    name,
                    "method",
                    sig,
                    include_docs,
                    vec![],
                ));
            }
        }
        "type_declaration" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "type_spec" {
                    if let Some(name_node) = child.child_by_field_name("name") {
                        let name = text_of(name_node, source).to_string();
                        let type_kind = child
                            .child_by_field_name("type")
                            .map(|t| match t.kind() {
                                "struct_type" => "struct",
                                "interface_type" => "interface",
                                _ => "type",
                            })
                            .unwrap_or("type");
                        let sig = extract_signature(node, source, None, false);
                        out.push(make_symbol(
                            SupportedLang::Go,
                            node,
                            source,
                            parent_id,
                            name,
                            type_kind,
                            sig,
                            include_docs,
                            vec![],
                        ));
                    }
                }
            }
        }
        _ => {}
    }
}
