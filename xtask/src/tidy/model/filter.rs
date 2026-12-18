//! Which files the model reads: all of them, or (`--file`, `--changed`) the
//! named files and everything below the named directories.

use camino::Utf8Path;

/// The files a run reads.
#[derive(Clone, Debug, Default)]
pub(crate) enum Filter {
    /// Every file.
    #[default]
    Everything,
    /// These paths (relative to the root) and everything below them.
    Paths(Vec<String>),
}

impl Filter {
    /// Whether the file at `path` (relative to the root) is read.
    pub(crate) fn admits(&self, path: &Utf8Path) -> bool {
        match self {
            Self::Everything => true,
            Self::Paths(paths) => paths.iter().any(|p| {
                let p = p.trim_end_matches('/');
                path == p
                    || path
                        .as_str()
                        .strip_prefix(p)
                        .is_some_and(|r| r.starts_with('/'))
            }),
        }
    }
}

impl Filter {
    /// Whether a finding at `path` (a file or a directory) concerns what the
    /// filter admits: the path itself, a file below it, or a directory
    /// holding a named path.
    pub(crate) fn touches(&self, path: &Utf8Path) -> bool {
        match self {
            Self::Everything => true,
            Self::Paths(paths) => {
                self.admits(path)
                    || paths
                        .iter()
                        .any(|p| Utf8Path::new(p.trim_end_matches('/')).starts_with(path))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::Filter;

    #[test]
    fn admits_named_files_and_what_lies_below_named_directories() {
        let filter = Filter::Paths(vec!["crates/a/src/x.rs".into(), "xtask/src/".into()]);
        assert!(filter.admits(Utf8Path::new("crates/a/src/x.rs")));
        assert!(filter.admits(Utf8Path::new("xtask/src/tidy/mod.rs")));
        assert!(!filter.admits(Utf8Path::new("crates/a/src/x.rs.bak")));
        assert!(!filter.admits(Utf8Path::new("xtask/srcx/a.rs")));
        assert!(Filter::Everything.admits(Utf8Path::new("any")));
        assert!(filter.touches(Utf8Path::new("crates/a/src")));
        assert!(filter.touches(Utf8Path::new("xtask/src/tidy/mod.rs")));
        assert!(!filter.touches(Utf8Path::new("crates/b/src")));
    }
}
