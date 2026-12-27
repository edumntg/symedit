use crate::lang::SupportedLang;
use crate::verify::parse_source;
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
    let tree = parse_source(lang, source)?;
    let root = tree.root_node();
    let mut symbols = Vec::new();
    visit_node(lang, root, source, None, &mut symbols);
    Ok(symbols)
}

pub fn flatten_symbols(symbols: &[Symbol]) -> Vec<&Symbol> {
    let mut out = Vec::new();
    for s in symbols {
        out.push(s);
        out.extend(flatten_symbols(&s.children));
    }
    out
}

pub fn resolve_symbol<'a>(symbols: &'a [Symbol], query: &str) -> Result<&'a Symbol> {
    let flat = flatten_symbols(symbols);
    let normalized = query.replace("::", ".");

    // 1. Exact id match
    let exact: Vec<&Symbol> = flat
        .iter()
        .copied()
        .filter(|s| s.id == query || s.id.replace("::", ".") == normalized)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    if exact.len() > 1 {
        let ids: Vec<&str> = exact.iter().map(|s| s.id.as_str()).collect();
        bail!(
            "Ambiguous symbol '{}'. Matches: {}",
            query,
            ids.join(", ")
        );
    }

    // 2. Short name match
    let by_name: Vec<&Symbol> = flat.iter().copied().filter(|s| s.name == query).collect();
    if by_name.len() == 1 {
        return Ok(by_name[0]);
    }
    if by_name.len() > 1 {
        let ids: Vec<&str> = by_name.iter().map(|s| s.id.as_str()).collect();
        bail!(
            "Ambiguous symbol '{}'. Specify qualified id from: {}",
            query,
            ids.join(", ")
        );
    }

    let available: Vec<&str> = flat.iter().take(15).map(|s| s.id.as_str()).collect();
    bail!(
        "Symbol '{}' not found. Available symbols: [{}]",
        query,
        available.join(", ")
    );
}

fn visit_node(
    lang: SupportedLang,
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    out: &mut Vec<Symbol>,
) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match lang {
            SupportedLang::Rust => visit_rust_node(child, source, parent_id, out),
            SupportedLang::Python => visit_python_node(child, source, parent_id, out),
            SupportedLang::JavaScript | SupportedLang::TypeScript | SupportedLang::Tsx => {
                visit_js_ts_node(lang, child, source, parent_id, out)
            }
            SupportedLang::Go => visit_go_node(child, source, parent_id, out),
        }
    }
}

fn qualify(lang: SupportedLang, parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(p) => format!("{}{}{}", p, lang.separator(), name),
        None => name.to_string(),
    }
}

fn text_of<'a>(node: Node, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or("")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn extract_signature(node: Node, source: &str, body_field: Option<&str>) -> String {
    let raw = if let Some(field) = body_field {
        if let Some(body) = node.child_by_field_name(field) {
            &source[node.start_byte()..body.start_byte()]
        } else {
            text_of(node, source).lines().next().unwrap_or("")
        }
    } else {
        text_of(node, source).lines().next().unwrap_or("")
    };
    let sig = collapse_ws(raw).trim_end_matches('{').trim().to_string();
    if sig.len() > 160 {
        format!("{}...", &sig[..160])
    } else {
        sig
    }
}

fn extract_preceding_doc(node: Node, source: &str) -> Option<String> {
    let mut prev = node.prev_sibling();
    let mut docs = Vec::new();
    while let Some(p) = prev {
        let k = p.kind();
        if k == "line_comment" || k == "block_comment" || k == "comment" {
            let t = text_of(p, source).trim();
            if t.starts_with("///") || t.starts_with("/**") || t.starts_with("#") || t.starts_with("//") {
                docs.push(t.to_string());
                prev = p.prev_sibling();
                continue;
            }
        }
        break;
    }
    if docs.is_empty() {
        return None;
    }
    docs.reverse();
    let first = docs[0]
        .trim_start_matches("///")
        .trim_start_matches("//")
        .trim_start_matches("/**")
        .trim_start_matches('#')
        .trim_end_matches("*/")
        .trim()
        .to_string();
    if first.is_empty() {
        None
    } else {
        Some(first)
    }
}

fn make_symbol(
    lang: SupportedLang,
    node: Node,
    source: &str,
    parent_id: Option<&str>,
    name: String,
    kind: &str,
    signature: String,
    children: Vec<Symbol>,
) -> Symbol {
    let id = qualify(lang, parent_id, &name);
    Symbol {
        id,
        name,
        kind: kind.to_string(),
        signature,
        doc: extract_preceding_doc(node, source),
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        start_byte: node.start_byte(),
        end_byte: node.end_byte(),
        children,
    }
}

fn visit_rust_node(node: Node, source: &str, parent_id: Option<&str>, out: &mut Vec<Symbol>) {
    match node.kind() {
        "function_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = if parent_id.is_some() { "method" } else { "fn" };
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    SupportedLang::Rust,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    vec![],
                ));
            }
        }
        "struct_item" | "enum_item" | "trait_item" | "type_item" | "const_item" | "static_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let kind = node.kind().trim_end_matches("_item");
                let sig = extract_signature(node, source, Some("body"));
                let mut children = Vec::new();
                if node.kind() == "trait_item" {
                    if let Some(body) = node.child_by_field_name("body") {
                        let id = qualify(SupportedLang::Rust, parent_id, &name);
                        visit_node(SupportedLang::Rust, body, source, Some(&id), &mut children);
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
                    children,
                ));
            }
        }
        "mod_item" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"));
                let mut children = Vec::new();
                if let Some(body) = node.child_by_field_name("body") {
                    let id = qualify(SupportedLang::Rust, parent_id, &name);
                    visit_node(SupportedLang::Rust, body, source, Some(&id), &mut children);
                }
                out.push(make_symbol(
                    SupportedLang::Rust,
                    node,
                    source,
                    parent_id,
                    name,
                    "mod",
                    sig,
                    children,
                ));
            }
        }
        "impl_item" => {
            let type_name = node
                .child_by_field_name("type")
                .map(|n| collapse_ws(text_of(n, source)))
                .unwrap_or_else(|| "impl".to_string());
            let trait_name = node
                .child_by_field_name("trait")
                .map(|n| collapse_ws(text_of(n, source)));
            let display_name = match trait_name {
                Some(t) => format!("{} for {}", t, type_name),
                None => type_name.clone(),
            };
            let sig = extract_signature(node, source, Some("body"));
            let mut children = Vec::new();
            // Methods inside `impl Foo` qualify under `Foo::method`
            let child_parent = qualify(SupportedLang::Rust, parent_id, &type_name);
            if let Some(body) = node.child_by_field_name("body") {
                visit_node(
                    SupportedLang::Rust,
                    body,
                    source,
                    Some(&child_parent),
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
                children,
            ));
        }
        _ => {}
    }
}

fn visit_python_node(node: Node, source: &str, parent_id: Option<&str>, out: &mut Vec<Symbol>) {
    match node.kind() {
        "decorated_definition" => {
            // Unwrap decorated function/class while keeping full byte span of the decorator + def
            if let Some(def) = node.child_by_field_name("definition") {
                let mut inner = Vec::new();
                visit_python_node(def, source, parent_id, &mut inner);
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
                let sig = extract_signature(node, source, Some("body"))
                    .trim_end_matches(':')
                    .trim()
                    .to_string();
                out.push(make_symbol(
                    SupportedLang::Python,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    vec![],
                ));
            }
        }
        "class_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"))
                    .trim_end_matches(':')
                    .trim()
                    .to_string();
                let mut children = Vec::new();
                let id = qualify(SupportedLang::Python, parent_id, &name);
                if let Some(body) = node.child_by_field_name("body") {
                    visit_node(SupportedLang::Python, body, source, Some(&id), &mut children);
                }
                out.push(make_symbol(
                    SupportedLang::Python,
                    node,
                    source,
                    parent_id,
                    name,
                    "class",
                    sig,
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
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "export_statement" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                let mut inner = Vec::new();
                visit_js_ts_node(lang, child, source, parent_id, &mut inner);
                for mut sym in inner {
                    sym.start_byte = node.start_byte();
                    sym.start_line = node.start_position().row + 1;
                    out.push(sym);
                }
            }
        }
        "function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "fn",
                    sig,
                    vec![],
                ));
            }
        }
        "class_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"));
                let mut children = Vec::new();
                let id = qualify(lang, parent_id, &name);
                if let Some(body) = node.child_by_field_name("body") {
                    visit_node(lang, body, source, Some(&id), &mut children);
                }
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "class",
                    sig,
                    children,
                ));
            }
        }
        "method_definition" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    "method",
                    sig,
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
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    lang,
                    node,
                    source,
                    parent_id,
                    name,
                    kind,
                    sig,
                    vec![],
                ));
            }
        }
        "lexical_declaration" | "variable_declaration" => {
            // Capture top-level arrow functions like `const foo = (...) => { ... }`
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "variable_declarator" {
                    if let (Some(name_node), Some(val)) = (
                        child.child_by_field_name("name"),
                        child.child_by_field_name("value"),
                    ) {
                        if val.kind() == "arrow_function" || val.kind() == "function_expression" {
                            let name = text_of(name_node, source).to_string();
                            let sig = extract_signature(node, source, None);
                            out.push(make_symbol(
                                lang,
                                node,
                                source,
                                parent_id,
                                name,
                                "fn",
                                sig,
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

fn visit_go_node(node: Node, source: &str, parent_id: Option<&str>, out: &mut Vec<Symbol>) {
    match node.kind() {
        "function_declaration" => {
            if let Some(name_node) = node.child_by_field_name("name") {
                let name = text_of(name_node, source).to_string();
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    SupportedLang::Go,
                    node,
                    source,
                    parent_id,
                    name,
                    "fn",
                    sig,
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
                let sig = extract_signature(node, source, Some("body"));
                out.push(make_symbol(
                    SupportedLang::Go,
                    node,
                    source,
                    recv.as_deref().or(parent_id),
                    name,
                    "method",
                    sig,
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
                        let sig = extract_signature(node, source, None);
                        out.push(make_symbol(
                            SupportedLang::Go,
                            node,
                            source,
                            parent_id,
                            name,
                            type_kind,
                            sig,
                            vec![],
                        ));
                    }
                }
            }
        }
        _ => {}
    }
}
