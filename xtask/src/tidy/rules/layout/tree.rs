//! `module-tree`: the source tree's shape, from the model's one walk:
//! module names, nesting depth, directory size, and integration tests only
//! in `tests/it/`. Paths only; no file is read. A run over changed files
//! (`--changed`, `--file`) also notes, as a warning, a directory of 8 or
//! more files that a changed file sits in: group by sub-domain before the cap.

use camino::Utf8Path;

use crate::tidy::model::{Filter, Model};
use crate::tidy::rules::{Reach, TidyRule};
use crate::tidy::{Finding, Rule};

const BANNED_NAMES: &[&str] = &[
    "utils", "helpers", "common", "misc", "shared", "types", "base",
];
const MAX_DEPTH: usize = 4;
const MAX_FILES_PER_DIR: usize = 10;
/// From here a directory gets a note when a run over changed files touches it.
const FILLING_FILES_PER_DIR: usize = 8;

/// `module-tree`.
pub(crate) struct ModuleTree;

impl TidyRule for ModuleTree {
    fn id(&self) -> &'static str {
        "module-tree"
    }

    fn reach(&self) -> Reach {
        Reach::Workspace
    }

    fn description(&self) -> &'static str {
        "module names say what they do, nesting <= 4 below src/, <= 10 .rs files per directory, integration tests in tests/it/"
    }

    fn check(&self, model: &Model) -> anyhow::Result<Vec<Finding>> {
        let mut errors = Vec::new();
        for file in &model.rust {
            errors.extend(check_module_path(&file.path));
            errors.extend(check_test_location(&model.packages, &file.path));
        }
        for (dir, rs_files) in &model.rust_dirs {
            if *rs_files > MAX_FILES_PER_DIR {
                errors.push(Finding::error(
                    dir,
                    Rule::CrowdedDirectory,
                    format!(
                        "{rs_files} .rs files besides mod.rs (limit {MAX_FILES_PER_DIR}); group them into submodules by responsibility"
                    ),
                ));
            }
        }
        errors.extend(filling_directories(model));
        errors.sort();
        Ok(errors)
    }
}

/// The directories at [`FILLING_FILES_PER_DIR`] files or more (not over the
/// cap: that is an error) that a changed file sits directly in. Nothing for
/// a full run: the note is for the branch that adds the next file.
fn filling_directories(model: &Model) -> Vec<Finding> {
    let Filter::Paths(changed) = &model.filter else {
        return Vec::new();
    };
    model
        .rust_dirs
        .iter()
        .filter(|(dir, files)| {
            (FILLING_FILES_PER_DIR..=MAX_FILES_PER_DIR).contains(files)
                && changed.iter().any(|path| {
                    let path = Utf8Path::new(path);
                    path.extension() == Some("rs") && path.parent() == Some(dir.as_path())
                })
        })
        .map(|(dir, files)| {
            Finding::warning(
                dir,
                Rule::FillingDirectory,
                format!(
                    "{files} .rs files (cap {MAX_FILES_PER_DIR}); this directory is filling up: group by sub-domain if one is visible, before the next file"
                ),
            )
        })
        .collect()
}

/// Integration tests are one binary per package: `tests/it/main.rs` plus its
/// `mod`s; `tests/fixtures/` holds data. `packages` are the directories
/// holding a `Cargo.toml`, sorted.
fn check_test_location(packages: &[camino::Utf8PathBuf], path: &Utf8Path) -> Option<Finding> {
    let components: Vec<&str> = path.iter().collect();
    let at = (1..components.len()).find(|&i| {
        components[i] == "tests"
            && packages
                .binary_search_by(|p| p.as_str().cmp(&components[..i].join("/")))
                .is_ok()
    })?;
    let allowed =
        matches!(components.get(at + 1), Some(&("it" | "fixtures"))) && components.len() > at + 2;
    (!allowed).then(|| {
        Finding::error(
            path,
            Rule::TestOutsideIt,
            "integration tests live in tests/it/ (one binary: tests/it/main.rs with `mod <topic>;`); move this file there",
        )
    })
}

/// The module-name and nesting rules for the file at `path`.
fn check_module_path(path: &Utf8Path) -> Vec<Finding> {
    let mut errors = Vec::new();
    let is_mod_rs = path.file_name() == Some("mod.rs");
    let module = if is_mod_rs {
        path.parent().and_then(Utf8Path::file_name)
    } else {
        path.file_stem()
    };
    if let Some(module) = module.filter(|m| BANNED_NAMES.contains(m)) {
        errors.push(Finding::error(
            path,
            Rule::BannedName,
            format!(
                "`{module}` says nothing about what it does; name the module for its responsibility"
            ),
        ));
    }
    let components: Vec<&str> = path.iter().collect();
    if let Some(src) = components.iter().rposition(|c| *c == "src") {
        let depth = components.len() - src - 1 - usize::from(is_mod_rs);
        if depth > MAX_DEPTH {
            errors.push(Finding::error(
                path,
                Rule::NestingTooDeep,
                format!("module nested {depth} levels below src/ (limit {MAX_DEPTH})"),
            ));
        }
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::super::{Attributes, FileSize, ModuleTree, TableOfContents};
    use crate::tidy::model::Filter;
    use crate::tidy::rules::{TidyRule, fixture};
    use crate::tidy::{Finding, Rule};

    /// Writes `files` (paths relative to a fresh root) and runs the layout rules.
    fn check(files: &[(impl AsRef<str>, String)]) -> Vec<Finding> {
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(path, text)| (path.as_ref(), text.as_str()))
            .collect();
        let (_dir, model) = fixture::workspace(&files);
        let rules: [&dyn TidyRule; 4] = [&ModuleTree, &FileSize, &TableOfContents, &Attributes];
        let mut findings: Vec<Finding> = rules
            .iter()
            .flat_map(|rule| rule.check(&model).unwrap())
            .collect();
        findings.sort();
        findings
    }

    fn lines(n: usize) -> String {
        "const _: () = ();\n".repeat(n)
    }

    fn rules(errors: &[Finding]) -> Vec<Rule> {
        errors.iter().map(|e| e.rule).collect()
    }

    #[test]
    fn layout_rejects_file_over_400_lines() {
        let errors = check(&[("crates/a/src/big.rs", lines(401))]);
        assert_eq!(rules(&errors), vec![Rule::FileTooLong]);
        assert_eq!(errors[0].path, "crates/a/src/big.rs");

        let tests = format!(
            "#[cfg(test)]\nmod tests {{\n{}}}\n",
            "    fn t() {}\n".repeat(197)
        );
        let errors = check(&[("crates/a/src/big.rs", lines(400) + &tests)]);
        assert_eq!(rules(&errors), vec![Rule::FileNearLimit]);
    }

    #[test]
    fn layout_rejects_a_new_file_above_300_lines() {
        let errors = check(&[("crates/a/src/long.rs", lines(301))]);
        assert_eq!(rules(&errors), vec![Rule::FileNearLimit]);
        assert!(errors[0].is_error());
        assert_eq!(errors[0].units, 301, "the baseline counts lines");
        assert_eq!(check(&[("crates/a/src/ok.rs", lines(300))]), vec![]);
    }

    #[test]
    fn layout_rejects_logic_in_mod_rs() {
        let text = "//! Docs.\n\nmod a;\n\npub fn run() {}\n".to_owned();
        let errors = check(&[("crates/a/src/foo/mod.rs", text)]);
        assert_eq!(rules(&errors), vec![Rule::ModRsContent]);
        assert_eq!(errors[0].line, Some(5));

        let errors = check(&[("crates/a/src/foo/mod.rs", "mod a;\n".repeat(61))]);
        assert_eq!(rules(&errors), vec![Rule::ModRsTooLong]);
    }

    #[test]
    fn layout_rejects_banned_file_names() {
        let errors = check(&[
            ("crates/a/src/utils.rs", String::new()),
            ("crates/a/src/helpers/mod.rs", String::new()),
            ("crates/a/src/parser.rs", String::new()),
            ("crates/a/src/types.rs", String::new()),
            ("crates/a/src/shared/mod.rs", String::new()),
            ("crates/a/src/base.rs", String::new()),
        ]);
        assert_eq!(rules(&errors), vec![Rule::BannedName; 5]);
        let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "crates/a/src/base.rs",
                "crates/a/src/helpers/mod.rs",
                "crates/a/src/shared/mod.rs",
                "crates/a/src/types.rs",
                "crates/a/src/utils.rs",
            ]
        );
    }

    #[test]
    fn layout_rejects_glob_reexport() {
        let text = "pub use a::*;\nconst X: u8 = 1;\nuse b::*;\n".to_owned();
        let errors = check(&[
            ("crates/a/src/x.rs", text),
            ("crates/a/src/prelude.rs", "pub use a::*;\n".to_owned()),
        ]);
        assert_eq!(rules(&errors), vec![Rule::GlobReexport]);
        assert_eq!(errors[0].line, Some(1));
    }

    #[test]
    fn a_changed_file_in_a_filling_directory_gets_a_note() {
        let files: Vec<_> = (0..8)
            .map(|i| (format!("crates/a/src/m{i}.rs"), String::new()))
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let (_dir, mut model) = fixture::workspace(&files);
        assert_eq!(
            ModuleTree.check(&model).unwrap(),
            vec![],
            "full run: no note"
        );
        model.filter = Filter::Paths(vec!["crates/a/src/m3.rs".into()]);
        let found = ModuleTree.check(&model).unwrap();
        assert_eq!(rules(&found), vec![Rule::FillingDirectory]);
        assert!(!found[0].is_error());
        model.filter = Filter::Paths(vec!["crates/b/src/m3.rs".into()]);
        assert_eq!(ModuleTree.check(&model).unwrap(), vec![]);
    }

    #[test]
    fn layout_rejects_crowded_directory() {
        let mut files: Vec<_> = (0..10)
            .map(|i| (format!("crates/a/src/m{i}.rs"), String::new()))
            .collect();
        files.push(("crates/a/src/mod.rs".into(), String::new()));
        assert_eq!(check(&files), vec![]);

        files.push(("crates/a/src/m10.rs".into(), String::new()));
        let errors = check(&files);
        assert_eq!(rules(&errors), vec![Rule::CrowdedDirectory]);
        assert_eq!(errors[0].path, "crates/a/src");
    }

    #[test]
    fn integration_tests_live_only_in_tests_it() {
        let errors = check(&[
            ("crates/a/Cargo.toml".to_owned(), String::new()),
            ("crates/a/tests/it/main.rs".to_owned(), String::new()),
            ("crates/a/tests/it/topic.rs".to_owned(), String::new()),
            (
                "crates/a/tests/fixtures/x/case.rs".to_owned(),
                String::new(),
            ),
            ("crates/a/tests/loose.rs".to_owned(), String::new()),
            ("crates/a/tests/other/main.rs".to_owned(), String::new()),
            ("crates/a/src/tests/inner.rs".to_owned(), String::new()),
        ]);
        let found: Vec<_> = errors.iter().map(|e| (e.rule, e.path.as_str())).collect();
        assert_eq!(
            found,
            [
                (Rule::TestOutsideIt, "crates/a/tests/loose.rs"),
                (Rule::TestOutsideIt, "crates/a/tests/other/main.rs"),
            ]
        );
    }

    #[test]
    fn layout_rejects_deep_nesting() {
        let errors = check(&[
            ("crates/a/src/b/c/d/e.rs", String::new()),
            ("crates/a/src/b/c/d/e/mod.rs", String::new()),
            ("crates/a/src/b/c/d/e/f.rs", String::new()),
        ]);
        assert_eq!(rules(&errors), vec![Rule::NestingTooDeep]);
        assert_eq!(errors[0].path, "crates/a/src/b/c/d/e/f.rs");
    }

    #[test]
    fn layout_skips_what_git_ignores() {
        let ignore = "target/\nvendor/\n.claude/worktrees/\n".to_owned();
        let errors = check(&[
            (".gitignore", ignore.clone()),
            ("target/debug/utils.rs", String::new()),
            ("vendor/x/src/utils.rs", String::new()),
            (".claude/worktrees/x/src/utils.rs", String::new()),
            (".git/hooks/utils.rs", String::new()),
        ]);
        assert_eq!(errors, vec![]);

        let errors = check(&[
            (".gitignore", ignore),
            ("crates/a/.hidden/utils.rs", String::new()),
            (".hidden/src/utils.rs", String::new()),
        ]);
        assert_eq!(rules(&errors), vec![Rule::BannedName, Rule::BannedName]);
    }
}
