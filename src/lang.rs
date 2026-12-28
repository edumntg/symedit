use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SupportedLang {
    Rust = 0,
    Python = 1,
    JavaScript = 2,
    TypeScript = 3,
    Tsx = 4,
    Go = 5,
}

impl SupportedLang {
    #[inline]
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("rs") {
            Some(Self::Rust)
        } else if ext.eq_ignore_ascii_case("py") {
            Some(Self::Python)
        } else if ext.eq_ignore_ascii_case("js")
            || ext.eq_ignore_ascii_case("jsx")
            || ext.eq_ignore_ascii_case("mjs")
            || ext.eq_ignore_ascii_case("cjs")
        {
            Some(Self::JavaScript)
        } else if ext.eq_ignore_ascii_case("ts")
            || ext.eq_ignore_ascii_case("mts")
            || ext.eq_ignore_ascii_case("cts")
        {
            Some(Self::TypeScript)
        } else if ext.eq_ignore_ascii_case("tsx") {
            Some(Self::Tsx)
        } else if ext.eq_ignore_ascii_case("go") {
            Some(Self::Go)
        } else {
            None
        }
    }

    pub fn require_from_path(path: &Path) -> Result<Self> {
        Self::from_path(path).ok_or_else(|| {
            anyhow!(
                "Unsupported file extension for '{}'. Supported: .rs, .py, .js, .jsx, .ts, .tsx, .go",
                path.display()
            )
        })
    }

    #[inline]
    pub fn separator(self) -> &'static str {
        match self {
            Self::Rust => "::",
            Self::Python | Self::JavaScript | Self::TypeScript | Self::Tsx | Self::Go => ".",
        }
    }
}
