//! All selectors are evaluated against the same in-memory version as the edit.
use crate::{
    lang::SupportedLang,
    symbols::{extract_symbols_opts, resolve_symbol},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::ops::Range;

pub fn revision(body: &str) -> String {
    blake3::hash(body.as_bytes()).to_hex().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    Text(String),
    Lines(Vec<String>),
}

// Explicit null must never turn a scoped operation into a whole-symbol write.
fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedReplace {
    pub symbol: String,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub old: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub at_line: Option<usize>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_match: Option<String>,
    pub code: Content,
}

fn snippet(
    body: &str,
    old: &str,
    first_line: usize,
    at_line: Option<usize>,
) -> Result<Range<usize>> {
    ensure!(!old.is_empty(), "The target snippet cannot be empty");
    // Limit where a match can start, without truncating a multiline match.
    let mut offset = 0;
    let mut limit = body.len();
    if let Some(line) = at_line {
        let index = line
            .checked_sub(first_line)
            .context("--at-line precedes the symbol")?;
        let mut rows = body.split_inclusive('\n');
        for _ in 0..index {
            offset += rows
                .next()
                .context("--at-line is outside the symbol")?
                .len();
        }
        limit = offset
            + rows
                .next()
                .context("--at-line is outside the symbol")?
                .len();
    }
    let haystack = &body[offset..];
    let first = haystack
        .find(old)
        .map(|i| i + offset)
        .filter(|i| *i < limit)
        .context("Snippet missing from target symbol or selected line")?;
    // rfind also catches overlapping occurrences, e.g. 'aa' in 'aaa'.
    let end = limit.saturating_add(old.len() - 1).min(body.len());
    let last =
        memchr::memmem::rfind(&body.as_bytes()[offset..end], old.as_bytes()).unwrap() + offset;
    if first != last {
        let line = |i| first_line + memchr::memchr_iter(b'\n', &body.as_bytes()[..i]).count();
        if line(first) == line(last) {
            bail!(
                "Snippet is ambiguous on line {}. Include more surrounding text",
                line(first)
            )
        }
        bail!("Snippet is ambiguous within the symbol (first and last lines {} and {}). Inspect the source and select --at-line or include more context",line(first),line(last))
    }
    Ok(first..first + old.len())
}

pub(crate) enum Input<'a> {
    Text(&'a str),
    Lines(&'a [String]),
}
pub(crate) fn replace(
    current: &mut String,
    lang: SupportedLang,
    symbol: &str,
    old: Option<&str>,
    at_line: Option<usize>,
    if_match: Option<&str>,
    input: Input<'_>,
) -> Result<()> {
    let symbols = extract_symbols_opts(lang, current, false)?;
    let target = resolve_symbol(&symbols, symbol)?;
    let body = &current[target.start_byte..target.end_byte];
    if let Some(expected) = if_match {
        ensure!(
            revision(body) == expected,
            "Symbol revision changed or invalid. Read the symbol again before editing"
        );
    }
    let range = if let Some(old) = old {
        let r = snippet(body, old, target.start_line, at_line)?;
        target.start_byte + r.start..target.start_byte + r.end
    } else {
        ensure!(at_line.is_none(), "--at-line requires --old");
        target.start_byte..target.end_byte
    };
    match input {
        Input::Text(code) => current.replace_range(range, code),
        Input::Lines(lines) => {
            ensure!(
                !lines.is_empty() && lines.iter().all(|s| !s.contains(['\n', '\r'])),
                "Provide a nonempty array, one string per line"
            );
            let prefix = current[..range.start].rsplit('\n').next().unwrap();
            ensure!(
                old.is_some() || prefix.trim().is_empty(),
                "Target starts mid-line. Use --old or literal --code instead"
            );
            let indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
            let nl = if current
                .split_once('\n')
                .is_some_and(|(line, _)| line.ends_with('\r'))
            {
                "\r\n"
            } else {
                "\n"
            };
            let mut code = lines[0].clone();
            for line in &lines[1..] {
                code.push_str(nl);
                if !line.is_empty() {
                    code.push_str(indent);
                    code.push_str(line)
                }
            }
            current.replace_range(range, &code);
        }
    }
    Ok(())
}

pub fn decode(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        out.push(match chars.next() {
            Some('n') => '\n',
            Some('r') => '\r',
            Some('t') => '\t',
            Some('\\') => '\\',
            _ => bail!(r"Invalid escape. Use only \n, \r, \t or \\ with --escaped"),
        });
    }
    Ok(out)
}
