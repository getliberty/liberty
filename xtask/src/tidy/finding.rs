//! What tidy reports: a [`Finding`] names the [`Rule`] it breaks and how badly.

use std::fmt;

use camino::Utf8PathBuf;
use serde::Serialize;

use super::Rule;

/// Whether a finding fails `tidy`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// One finding: `path` is relative to the workspace root; `line` is 1-based.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Finding {
    pub path: Utf8PathBuf,
    pub line: Option<u32>,
    pub rule: Rule,
    pub severity: Severity,
    pub message: String,
    /// The lint code of a [`Rule::Clippy`] finding (`clippy::needless_borrow`,
    /// `unused_must_use`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lint: Option<String>,
    /// How many baseline units this error counts: 1, or the size a ratchet
    /// rule measures (lines). See [`Finding::counting`].
    pub units: usize,
}

impl Finding {
    pub fn error(path: impl Into<Utf8PathBuf>, rule: Rule, message: impl Into<String>) -> Self {
        Self::new(path, rule, Severity::Error, message)
    }

    pub fn warning(path: impl Into<Utf8PathBuf>, rule: Rule, message: impl Into<String>) -> Self {
        Self::new(path, rule, Severity::Warning, message)
    }

    fn new(
        path: impl Into<Utf8PathBuf>,
        rule: Rule,
        severity: Severity,
        message: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            line: None,
            rule,
            severity,
            message: message.into(),
            lint: None,
            units: 1,
        }
    }

    /// A [`Rule::Clippy`] finding of lint `code`.
    pub fn lint(path: impl Into<Utf8PathBuf>, code: &str, message: impl Into<String>) -> Self {
        Self {
            lint: Some(code.to_owned()),
            ..Self::error(path, Rule::Clippy, message)
        }
    }

    /// The rule this finding counts against in the baseline: the rule name,
    /// or for a lint its code (`clippy::<lint>`, `rustc::<lint>`), so fixing
    /// one lint cannot pay for a new one in the same file.
    pub fn baseline_rule(&self) -> String {
        match &self.lint {
            Some(code) if code.starts_with("clippy::") => code.clone(),
            Some(code) => format!("rustc::{code}"),
            None => self.rule.name().to_owned(),
        }
    }

    /// Whether a baseline rule is a lint (judged by the lint stage, not tidy).
    pub fn is_lint_rule(rule: &str) -> bool {
        rule.contains("::")
    }

    /// Counts this finding as `units` in the baseline, for a ratchet over a
    /// size (a file's lines): the baseline entry holds today's size, and a
    /// larger one is an error.
    #[must_use]
    pub fn counting(mut self, units: usize) -> Self {
        self.units = units;
        self
    }

    #[must_use]
    pub fn at_line(mut self, line: u32) -> Self {
        self.line = Some(line);
        self
    }

    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// `path:line: rule: message`, or `path: rule: message` without a line.
impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        write!(f, ": {}: {}", self.rule, self.message)
    }
}
