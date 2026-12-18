use super::graph::{Graph, Member};
use super::plan::{Plan, Reason, Scope, describe, plan};
use crate::report::{Stage, SuiteId};
use crate::suites::{Discovery, Filter, Registered, RunContext, Suite, SuiteRun};

struct Fake(&'static str);

/// The ids of the suites `scope` selects, sorted.
fn suite_ids(scope: &Scope) -> Vec<&str> {
    scope.suites.keys().map(SuiteId::as_str).collect()
}

impl Suite for Fake {
    fn id(&self) -> &'static str {
        self.0
    }
    fn stage(&self) -> Stage {
        Stage::Conformance
    }
    fn discover(&self, _: &RunContext) -> anyhow::Result<Discovery> {
        Ok(Discovery::Pinned(Vec::new()))
    }
    fn discover_and_run(
        &self,
        _: &RunContext,
        _: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        Ok((Discovery::Pinned(Vec::new()), SuiteRun::default()))
    }
}

const SUITES: &[Registered] = &[
    Registered {
        suite: &Fake("groq-suite"),
        exercises: &["liberty-groq"],
        runner: "xtask/src/suites/groq_suite",
    },
    Registered {
        suite: &Fake("studio-e2e"),
        exercises: &["liberty-server"],
        runner: "xtask/src/suites/studio_e2e",
    },
];

fn member(name: &str, dir: &str) -> Member {
    Member {
        name: name.to_owned(),
        dir: dir.to_owned(),
        has_lib: name != "liberty-server",
    }
}

/// core ← groq ← {store, xtask}; store ← server; image ← server.
fn graph() -> Graph {
    let members = vec![
        member("liberty-core", "crates/liberty-core"),
        member("liberty-groq", "crates/liberty-groq"),
        member("liberty-store", "crates/liberty-store"),
        member("liberty-image", "crates/liberty-image"),
        member("liberty-server", "crates/liberty-server"),
        member("xtask", "xtask"),
    ];
    let edges = [
        ("liberty-core", "liberty-groq"),
        ("liberty-groq", "liberty-store"),
        ("liberty-groq", "xtask"),
        ("liberty-store", "liberty-server"),
        ("liberty-image", "liberty-server"),
        ("serde", "liberty-core"),
    ];
    Graph::new(members, edges.map(|(a, b)| (a.to_owned(), b.to_owned())))
}

fn scoped(files: &[&str]) -> super::Scope {
    let files = files.iter().map(|f| (*f).to_owned()).collect();
    match plan(files, &graph(), SUITES) {
        Plan::Scoped(scope) => scope,
        Plan::Everything { path, reason } => panic!("everything: {path}: {reason}"),
    }
}

fn everything(files: &[&str]) -> &'static str {
    let files = files.iter().map(|f| (*f).to_owned()).collect();
    match plan(files, &graph(), SUITES) {
        Plan::Everything { reason, .. } => reason,
        Plan::Scoped(scope) => panic!("scoped: {scope:?}"),
    }
}

#[test]
fn a_groq_change_runs_groq_its_dependents_and_the_groq_suite() {
    let scope = scoped(&["crates/liberty-groq/src/eval/mod.rs"]);
    assert_eq!(
        scope.crate_names(),
        ["liberty-groq", "liberty-server", "liberty-store", "xtask"]
    );
    assert_eq!(
        scope.crates["liberty-server"].why,
        Reason::DependsOn {
            through: "liberty-store".into()
        }
    );
    assert_eq!(suite_ids(&scope), ["groq-suite", "studio-e2e"]);
    assert_eq!(
        scope.suites[&SuiteId::new("groq-suite")],
        Reason::Exercises {
            name: "liberty-groq"
        }
    );
    assert!(!scope.doc_crates().contains(&"liberty-server"));
    assert!(
        scope.covers("crates/liberty-store/src/a.rs") && !scope.covers("crates/liberty-image/x")
    );
}

#[test]
fn an_image_change_reaches_only_its_dependents() {
    let scope = scoped(&["crates/liberty-image/src/lib.rs"]);
    assert_eq!(scope.crate_names(), ["liberty-image", "liberty-server"]);
    assert_eq!(suite_ids(&scope), ["studio-e2e"]);
}

#[test]
fn a_suite_runner_change_runs_that_suite_and_the_xtask_tests() {
    let scope = scoped(&["xtask/src/suites/groq_suite/run.rs"]);
    assert_eq!(scope.crate_names(), ["xtask"]);
    assert_eq!(
        scope.suites[&SuiteId::new("groq-suite")],
        Reason::Runner {
            path: "xtask/src/suites/groq_suite/run.rs".into()
        }
    );
    assert!(!scope.suites.contains_key(&SuiteId::new("studio-e2e")));
}

#[test]
fn docs_run_lint_only() {
    let scope = scoped(&["docs/performance.md", "AGENTS.md"]);
    assert!(scope.crates.is_empty() && scope.suites.is_empty());
    assert!(
        describe(&Plan::Scoped(scope))
            .iter()
            .any(|l| l.contains("unit is skipped"))
    );
}

/// The tidy baseline feeds tidy only: a change to it runs tidy over the
/// whole tree (a lowered count is judged against every file, not only the
/// changed ones), and no crate's tests.
#[test]
fn a_tidy_baseline_change_runs_a_full_tidy_only() {
    let scope = scoped(&[".config/tidy-baseline.toml"]);
    assert!(scope.full_tidy);
    assert!(scope.crates.is_empty() && scope.suites.is_empty());
    let with_crate = scoped(&[
        ".config/tidy-baseline.toml",
        "crates/liberty-image/src/lib.rs",
    ]);
    assert!(with_crate.full_tidy);
    assert_eq!(
        with_crate.crate_names(),
        ["liberty-image", "liberty-server"]
    );
    assert!(!scoped(&["crates/liberty-image/src/lib.rs"]).full_tidy);
}

#[test]
fn anything_outside_the_map_runs_everything() {
    for path in [
        "Cargo.lock",
        "crates/liberty-groq/Cargo.toml",
        "crates/liberty-groq/.clippy.toml",
        "crates/liberty-image/clippy.toml",
        "rustfmt.toml",
        "crates/liberty-core/.rustfmt.toml",
        ".config/nextest.toml",
        "conformance/expectations/groq-suite.toml",
        ".github/workflows/ci.yml",
        "rust-toolchain.toml",
    ] {
        everything(&["crates/liberty-groq/src/lib.rs", path]);
    }
    assert!(everything(&["xtask/src/verify/ladder.rs"]).contains("ladder"));
    assert!(everything(&["xtask/src/tidy/check.rs"]).contains("ladder"));
}

#[test]
fn every_test_read_names_a_test_that_exists() {
    let root = camino::Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for read in super::reads::TEST_READS {
        assert!(root.join(read.test).is_file(), "{}", read.test);
        assert_ne!(read.reader, read.reads);
    }
}
