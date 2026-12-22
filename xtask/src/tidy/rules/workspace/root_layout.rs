//! `root-layout`: the root allow-list, the only entries the workspace root
//! may hold, dotfiles and dot-directories included.

use crate::tidy::model::{Files, Model};
use crate::tidy::rules::{Reach, TidyRule};
use crate::tidy::{Finding, Rule};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
}

const ALLOWED: &[(&str, Kind)] = &[
    ("Cargo.toml", Kind::File),
    ("Cargo.lock", Kind::File),
    ("compose.yaml", Kind::File),
    ("rust-toolchain.toml", Kind::File),
    ("README.md", Kind::File),
    ("AGENTS.md", Kind::File),
    ("CLAUDE.md", Kind::File),
    ("lefthook.yml", Kind::File),
    ("ARCHITECTURE.md", Kind::File),
    ("LICENSE", Kind::File),
    ("crates", Kind::Dir),
    ("apps", Kind::Dir),
    ("xtask", Kind::Dir),
    ("benches", Kind::Dir),
    ("fuzz", Kind::Dir),
    ("conformance", Kind::Dir),
    ("deploy", Kind::Dir),
    ("docs", Kind::Dir),
    ("vendor", Kind::Dir),
    ("target", Kind::Dir),
    // Git: a directory in a checkout, a file in a worktree.
    (".git", Kind::Dir),
    (".git", Kind::File),
    (".gitignore", Kind::File),
    // Git attributes for generated files.
    (".gitattributes", Kind::File),
    (".github", Kind::Dir),
    // Tool configuration.
    (".cargo", Kind::Dir),
    // sqlx offline query data (`cargo sqlx prepare --workspace`).
    (".sqlx", Kind::Dir),
    (".config", Kind::Dir),
    (".clippy.toml", Kind::File),
    (".rustfmt.toml", Kind::File),
    (".typos.toml", Kind::File),
    // Agent guides (`.agents/verification.md`, skills).
    (".agents", Kind::Dir),
    // Agent worktrees and working notes (gitignored).
    (".claude", Kind::Dir),
    (".superpowers", Kind::Dir),
    (".impeccable", Kind::Dir),
    // Oracle credentials for `cargo xtask oracle record` (gitignored).
    (".secrets", Kind::Dir),
    // Written by macOS Finder.
    (".DS_Store", Kind::File),
];

/// Reports every root entry (as the model lists them) that is not on the
/// allow-list.
fn check_root_layout(files: &Files) -> anyhow::Result<Vec<Finding>> {
    let entries = files.entries("".into())?;
    let mut errors: Vec<Finding> = entries
        .iter()
        .filter(|entry| {
            let kind = if entry.is_dir { Kind::Dir } else { Kind::File };
            !ALLOWED.contains(&(entry.name.as_str(), kind))
        })
        .map(|entry| {
            Finding::error(
                &entry.name,
                Rule::RootLayout,
                "not on the root allow-list; move it under a listed directory",
            )
        })
        .collect();
    if entries
        .iter()
        .any(|entry| entry.name == "apps" && entry.is_dir)
    {
        for entry in files.entries("apps".into())? {
            if entry.name != "console" || !entry.is_dir {
                errors.push(Finding::error(
                    format!("apps/{}", entry.name),
                    Rule::RootLayout,
                    "only apps/console/ is approved for the web console",
                ));
            }
        }
    }
    errors.sort();
    Ok(errors)
}

/// `root-layout`.
pub(crate) struct RootLayout;

impl TidyRule for RootLayout {
    fn id(&self) -> &'static str {
        "root-layout"
    }

    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn description(&self) -> &'static str {
        "the workspace root holds only allow-listed entries"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        check_root_layout(&model.files)
    }
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use tempfile::TempDir;

    use super::check_root_layout;
    use crate::tidy::Rule;
    use crate::tidy::model::Files;

    fn check(root: &Utf8Path) -> Vec<crate::tidy::Finding> {
        check_root_layout(&Files::new(root)).unwrap()
    }

    #[test]
    fn only_the_console_is_allowed_in_apps() {
        let dir = TempDir::new().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("apps/console")).unwrap();
        assert_eq!(check(root), []);
        std::fs::create_dir(root.join("apps/other")).unwrap();
        assert_eq!(check(root)[0].path, "apps/other");
        std::fs::remove_dir(root.join("apps/console")).unwrap();
        std::fs::write(root.join("apps/console"), "").unwrap();
        assert_eq!(check(root)[0].path, "apps/console");
    }

    #[test]
    fn layout_rejects_unlisted_root_entry() {
        let dir = TempDir::new().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        for file in [
            "Cargo.toml",
            "README.md",
            "notes.txt",
            ".rustfmt.toml",
            ".env",
        ] {
            std::fs::write(root.join(file), "").unwrap();
        }
        for sub in ["crates", "xtask", ".github", ".stash"] {
            std::fs::create_dir(root.join(sub)).unwrap();
        }
        let errors = check(root);
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, [".env", ".stash", "notes.txt"]);
        assert!(errors.iter().all(|e| e.rule == Rule::RootLayout));
    }

    #[test]
    fn layout_rejects_allowed_name_of_wrong_kind() {
        let dir = TempDir::new().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        std::fs::write(root.join("docs"), "").unwrap();
        let errors = check(root);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].path, "docs");
    }
}
