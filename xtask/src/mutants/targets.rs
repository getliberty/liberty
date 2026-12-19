//! The critical modules mutation testing covers: the one table of them
//! ([`TARGETS`]), and which of them a diff touches.

use std::fmt;

/// A critical module set, as `--module` names it.
#[derive(
    Clone,
    Copy,
    Debug,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum TargetId {
    /// `liberty-store` write path: commit and plan.
    StoreWrite,
    /// `liberty-store` transaction log: sequencer, sweeper, reads.
    StoreLog,
    /// `liberty-store` dataset and perspective scoping of document reads.
    StoreScoping,
    /// `liberty-mutate` transaction engine and document actions.
    Mutate,
    /// `liberty-auth`: identities, grants, dev tokens and logins.
    Auth,
    /// `liberty-groq` evaluator core: the evaluator and its node kinds.
    GroqEval,
}

/// What a target's tests need running before a mutant is tested.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Needs {
    /// Nothing: pure tests, so several mutants may build and test at once.
    Nothing,
    /// This checkout's test Postgres (`cargo xtask testdb`). `#[sqlx::test]`
    /// names its databases after the test path, so two mutants testing at
    /// once against one server drop each other's databases: one at a time.
    Postgres,
    /// The pinned GROQ suite checkout (`cargo xtask fetch`), which the
    /// suite tests of `liberty-groq` read.
    GroqSuite,
}

/// One critical module set: the files whose mutants are tested, and the
/// tests that must catch them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) id: TargetId,
    /// The package the files belong to; its tests judge every mutant.
    pub(crate) package: &'static str,
    /// Files, or directories ending in `/` (every `.rs` file below), relative
    /// to the workspace root.
    pub(crate) files: &'static [&'static str],
    /// A nextest filterset narrowing the package's tests, with the reason;
    /// `None` runs them all.
    pub(crate) tests: Option<&'static str>,
    pub(crate) needs: Needs,
}

/// The groq-suite through Postgres: 55-215 s per run (`.config/nextest.toml`),
/// so once per mutant would make a store target take hours. The query and
/// scoping tests next to it (`query::dataset`, `fetch`, the overlay and
/// pushdown properties) still run.
const STORE_TESTS: &str = "not test(=query::suite_pg::suite_cases_evaluate_alike)";

/// Every target, in run order.
pub(crate) const TARGETS: &[Target] = &[
    Target {
        id: TargetId::StoreWrite,
        package: "liberty-store",
        files: &[
            "crates/liberty-store/src/write/commit/",
            "crates/liberty-store/src/write/plan/",
        ],
        tests: Some(STORE_TESTS),
        needs: Needs::Postgres,
    },
    Target {
        id: TargetId::StoreLog,
        package: "liberty-store",
        files: &["crates/liberty-store/src/log/"],
        tests: Some(STORE_TESTS),
        needs: Needs::Postgres,
    },
    Target {
        id: TargetId::StoreScoping,
        package: "liberty-store",
        files: &[
            "crates/liberty-store/src/documents/access.rs",
            "crates/liberty-store/src/perspective/",
        ],
        tests: Some(STORE_TESTS),
        needs: Needs::Postgres,
    },
    Target {
        id: TargetId::Mutate,
        package: "liberty-mutate",
        files: &[
            "crates/liberty-mutate/src/transaction/",
            "crates/liberty-mutate/src/action/",
        ],
        tests: None,
        needs: Needs::Nothing,
    },
    Target {
        id: TargetId::Auth,
        package: "liberty-auth",
        files: &["crates/liberty-auth/src/"],
        tests: None,
        // The token adapter and access revalidation are tested over the
        // store's real tables (`tests/it/table.rs`).
        needs: Needs::Postgres,
    },
    Target {
        id: TargetId::GroqEval,
        package: "liberty-groq",
        files: &[
            "crates/liberty-groq/src/eval/evaluator.rs",
            "crates/liberty-groq/src/eval/context.rs",
            "crates/liberty-groq/src/eval/scope.rs",
            "crates/liberty-groq/src/eval/stream.rs",
            "crates/liberty-groq/src/eval/nodes/",
        ],
        tests: None,
        needs: Needs::GroqSuite,
    },
];

/// The name `--module` takes (clap's kebab-case value).
impl fmt::Display for TargetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use clap::ValueEnum as _;
        let value = self.to_possible_value().ok_or(fmt::Error)?;
        f.write_str(value.get_name())
    }
}

impl Target {
    /// Whether `path` (relative to the workspace root) is one of the
    /// target's files.
    pub(crate) fn covers(&self, path: &str) -> bool {
        self.files
            .iter()
            .any(|entry| match entry.strip_suffix('/') {
                Some(_) => {
                    path.starts_with(entry) && camino::Utf8Path::new(path).extension() == Some("rs")
                }
                None => path == *entry,
            })
    }

    /// The `--file` globs of cargo-mutants for the target's files.
    pub(crate) fn globs(&self) -> Vec<String> {
        self.files
            .iter()
            .map(|entry| {
                if entry.ends_with('/') {
                    format!("{entry}**/*.rs")
                } else {
                    (*entry).to_owned()
                }
            })
            .collect()
    }
}

/// The targets `--module` selects: those named, or every target.
pub(crate) fn selected(named: &[TargetId]) -> Vec<&'static Target> {
    TARGETS
        .iter()
        .filter(|target| named.is_empty() || named.contains(&target.id))
        .collect()
}

/// The target that owns `file`, among every target.
pub(crate) fn owner(file: &str) -> Option<TargetId> {
    TARGETS
        .iter()
        .find(|target| target.covers(file))
        .map(|target| target.id)
}

/// The targets among `candidates` with a file in `changed` (paths relative to
/// the workspace root).
pub(crate) fn touched<'a>(candidates: &[&'a Target], changed: &[String]) -> Vec<&'a Target> {
    candidates
        .iter()
        .copied()
        .filter(|target| changed.iter().any(|path| target.covers(path)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{TARGETS, Target, TargetId, owner, selected, touched};

    fn target(id: TargetId) -> &'static Target {
        TARGETS.iter().find(|t| t.id == id).unwrap()
    }

    #[test]
    fn every_target_id_has_one_row_with_existing_files() {
        use clap::ValueEnum as _;
        let root = crate::workspace::root().unwrap();
        for id in TargetId::value_variants() {
            let rows = TARGETS.iter().filter(|t| t.id == *id).count();
            assert_eq!(rows, 1, "{id}");
            for entry in target(*id).files {
                assert!(root.join(entry).exists(), "{id}: {entry} does not exist");
                assert!(
                    entry.starts_with(&format!("crates/{}/src/", target(*id).package)),
                    "{id}: {entry} is outside its package"
                );
            }
        }
    }

    #[test]
    fn a_directory_entry_covers_its_rust_files_and_a_file_entry_only_itself() {
        let write = target(TargetId::StoreWrite);
        assert!(write.covers("crates/liberty-store/src/write/commit/writer.rs"));
        assert!(!write.covers("crates/liberty-store/src/write/session.rs"));
        assert!(!write.covers("crates/liberty-store/src/write/commit/notes.md"));
        let scoping = target(TargetId::StoreScoping);
        assert!(scoping.covers("crates/liberty-store/src/documents/access.rs"));
        assert!(!scoping.covers("crates/liberty-store/src/documents/access.rs.orig"));
        assert_eq!(
            scoping.globs(),
            [
                "crates/liberty-store/src/documents/access.rs",
                "crates/liberty-store/src/perspective/**/*.rs",
            ]
        );
    }

    #[test]
    fn changed_selects_only_the_targets_the_diff_touches() {
        let all = selected(&[]);
        assert_eq!(all.len(), TARGETS.len());
        let changed = vec![
            "crates/liberty-auth/src/grants.rs".to_owned(),
            "crates/liberty-groq/src/eval/join/scan.rs".to_owned(),
            "xtask/src/cli.rs".to_owned(),
        ];
        let ids: Vec<TargetId> = touched(&all, &changed).iter().map(|t| t.id).collect();
        assert_eq!(ids, [TargetId::Auth]);
        let only_mutate = selected(&[TargetId::Mutate]);
        assert_eq!(touched(&only_mutate, &changed), Vec::<&Target>::new());
    }

    #[test]
    fn a_target_prints_as_its_module_name_and_owns_its_files() {
        assert_eq!(TargetId::StoreWrite.to_string(), "store-write");
        let file = "crates/liberty-store/src/log/sequencer.rs";
        assert_eq!(owner(file), Some(TargetId::StoreLog));
        assert_eq!(owner("crates/liberty-store/src/lib.rs"), None);
    }

    #[test]
    fn no_two_targets_share_a_file() {
        for a in TARGETS {
            for b in TARGETS.iter().filter(|b| b.id != a.id) {
                for entry in a.files {
                    let probe = if entry.ends_with('/') {
                        format!("{entry}x.rs")
                    } else {
                        (*entry).to_owned()
                    };
                    assert!(!b.covers(&probe), "{entry} is in {} and {}", a.id, b.id);
                }
            }
        }
    }
}
