//! [`ShapingFlags`]: the options a job's runner reshapes its documents with,
//! stored with the job (`import_jobs.shaping`); a resume must name the
//! same set (`ImportError::ShapingMismatch`). The store treats them as
//! opaque names; the runner chooses them (for `liberty import`,
//! `liberty_import::ShapingOption::key`, stable once released).

use std::fmt;

/// A sorted, duplicate-free set of option names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct ShapingFlags(Vec<String>);

impl ShapingFlags {
    /// The set of `names`. `O(n log n)`.
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let mut names: Vec<String> = names.into_iter().map(str::to_owned).collect();
        names.sort_unstable();
        names.dedup();
        Self(names)
    }

    /// The names, sorted.
    pub fn names(&self) -> &[String] {
        &self.0
    }

    /// The set as stored (`import_jobs.shaping`).
    pub(crate) fn from_stored(mut names: Vec<String>) -> Self {
        names.sort_unstable();
        names.dedup();
        Self(names)
    }
}

impl fmt::Display for ShapingFlags {
    /// `--a --b`, or `no options that reshape documents`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("no options that reshape documents");
        }
        f.write_str(&self.0.join(" "))
    }
}
