//! Test fixture: runs one rule over a throwaway workspace of given files.

use camino::Utf8Path;
use tempfile::TempDir;

use super::TidyRule;
use crate::tidy::model::{Filter, Model};
use crate::tidy::{Finding, Scope};

/// Writes `files` (path, text) below a fresh git repository (tidy reads
/// what git does not ignore) and loads its model.
pub(crate) fn workspace(files: &[(&str, &str)]) -> (TempDir, Model) {
    let dir = TempDir::new().unwrap();
    let root = Utf8Path::from_path(dir.path()).unwrap();
    crate::process::output(crate::process::git(root).args(["init", "-q"])).unwrap();
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let model = Model::load(root, Scope::Fast, "HEAD".to_owned(), Filter::Everything).unwrap();
    (dir, model)
}

/// The findings of `rule` over a workspace of `files`, sorted.
pub(crate) fn findings(rule: &dyn TidyRule, files: &[(&str, &str)]) -> Vec<Finding> {
    let (_dir, model) = workspace(files);
    let mut findings = rule.check(&model).unwrap();
    findings.sort();
    findings
}

/// The lines of the findings of `rule` over one file `path` holding `text`.
pub(crate) fn lines(rule: &dyn TidyRule, path: &str, text: &str) -> Vec<u32> {
    findings(rule, &[(path, text)])
        .iter()
        .filter_map(|f| f.line)
        .collect()
}
