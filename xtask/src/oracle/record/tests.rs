//! The CLI step against a strict stand-in for the pinned CLI: one that, like
//! `@sanity/cli` 8.37 with `CI=true`, refuses when neither `--project` nor a
//! `sanity.cli.ts` in its working directory names the project, fails on a
//! dataset it does not know, prints a duration on success, and logs each
//! call in `calls.log`.

#![cfg(unix)]

use camino::{Utf8Path, Utf8PathBuf};
use serde_json::{Value, json};

use super::cli::CliSession;
use super::gate::unfinished;
use crate::oracle::normalize::{Normalizer, Secret};
use crate::oracle::probe::{Action, Cli, Gate, Phase, Probe, Step};
use crate::suites::prepare_run_dirs;

const PROJECT: &str = "p1a2b3c4";
const DATASET: &str = "oracle-0f3a9c";

/// `sanity dataset export <dataset> <file> [flags]`, strictly.
const FAKE_SANITY: &str = r#"#!/bin/sh
echo "$*" >> calls.log
project=""
previous=""
for arg in "$@"; do
  if [ "$previous" = "--project" ]; then project="$arg"; fi
  previous="$arg"
done
if [ "$project" != "p1a2b3c4" ] && [ ! -f sanity.cli.ts ]; then
  echo "Error: Unable to determine project ID" >&2
  exit 1
fi
if [ "$3" != "oracle-0f3a9c" ]; then
  echo "Dataset with name \"$3\" not found ($PWD)" >&2
  exit 2
fi
set -e
mkdir -p build/p1a2b3c4-export/images
printf '{"_id":"a","_rev":"Tx1","url":"https://cdn/p1a2b3c4/%s/x.png"}\n' "$3" > build/p1a2b3c4-export/data.ndjson
printf 'PNGBYTES' > build/p1a2b3c4-export/images/x.png
tar -czf "$4" -C build p1a2b3c4-export
echo "Export finished (1.2s) in $PWD"
"#;

/// The archive the fake writes, as kept.
const KEPT_DATA: &str =
    "{\"_id\":\"a\",\"_rev\":\"Tx1\",\"url\":\"https://cdn/<projectId>/<dataset>/x.png\"}\n";

struct Harness {
    _temp: tempfile::TempDir,
    base: Utf8PathBuf,
    /// The fake's working directory.
    run: Utf8PathBuf,
    session: CliSession,
}

fn harness() -> Harness {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().expect("a temporary directory");
    let base = Utf8Path::from_path(temp.path()).expect("UTF-8").to_owned();
    let bin = base.join("sanity");
    std::fs::write(&bin, FAKE_SANITY).expect("writes the fake CLI");
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let dirs = prepare_run_dirs(base.join("run")).expect("run directories");
    let session = CliSession::new(bin, &dirs, &base, Vec::new()).expect("a session");
    Harness {
        _temp: temp,
        run: dirs.out.clone(),
        base,
        session,
    }
}

fn normalizer() -> Normalizer {
    Normalizer::new(vec![
        (Secret::ProjectId, PROJECT.to_owned()),
        (Secret::Dataset, DATASET.to_owned()),
    ])
}

fn cli(step: &Step) -> &Cli {
    let Action::Cli(cli) = &step.action else {
        panic!("{}: not a CLI step", step.note)
    };
    cli
}

/// The migration probe, as recorded.
pub(super) fn migration_probe() -> Probe {
    let root = Utf8PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    crate::oracle::probes::all(&root)
        .expect("the probes build")
        .into_iter()
        .find(|probe| probe.name == "migration-round-trip")
        .expect("the migration probe")
}

/// The migration probe's step that keeps `into`: its real argv.
fn migration_step(into: &str) -> Step {
    migration_probe()
        .steps
        .into_iter()
        .find(|step| {
            step.cli()
                .and_then(|cli| cli.keeps.as_ref())
                .is_some_and(|archive| archive.into == into)
        })
        .unwrap_or_else(|| panic!("no step keeps {into}"))
}

/// A run of `dataset export missing` (a dataset the fake does not know).
fn failing_export() -> Cli {
    Cli::sanity(&[
        "dataset",
        "export",
        "missing",
        "out.tar.gz",
        "--project",
        "<projectId>",
    ])
}

#[test]
fn the_migration_export_resolves_its_project_and_keeps_its_archive() {
    let harness = harness();
    let step = migration_step("migration/export");
    let fixtures = harness.base.join("fixtures");
    let manifest = fixtures.join("probe.json");
    std::fs::create_dir_all(&fixtures).expect("fixture root");
    let exchange = harness
        .session
        .exchange(&mut normalizer(), (&step, cli(&step)))
        .expect("runs");
    let response = serde_json::to_value(&exchange.response).expect("serializes");
    // A run that succeeded records its exit and its archive, not its
    // progress text (which names a duration).
    assert_eq!(
        response,
        json!({
            "exit": 0,
            "archive": {"kept": {
                "dir": "migration/export",
                "root": "<projectId>-export",
                "files": [
                    {"path": "data.ndjson", "bytes": KEPT_DATA.len()},
                    {"path": "images/x.png", "bytes": 8},
                ],
            }},
        })
    );
    harness
        .session
        .publish(&manifest, std::slice::from_ref(&exchange), b"new")
        .expect("publishes the archive");
    let data = std::fs::read_to_string(fixtures.join("migration/export/data.ndjson"))
        .expect("the archive is kept");
    assert_eq!(data, KEPT_DATA);
}

#[test]
fn a_kept_step_that_fails_records_a_missing_archive() {
    let harness = harness();
    let fixtures = harness.base.join("fixtures");
    let manifest = fixtures.join("probe.json");
    let stale = fixtures.join("migration/test");
    std::fs::create_dir_all(&stale).expect("a previous export");
    let step = failing_export()
        .keeps("out.tar.gz", "migration/test")
        .note("export a dataset that does not exist");
    let exchange = harness
        .session
        .exchange(&mut normalizer(), (&step, cli(&step)))
        .expect("a failed run is a finding");
    let response: Value = serde_json::to_value(&exchange.response).expect("serializes");
    assert_eq!(
        response,
        json!({
            "exit": 2,
            "stderr": "Dataset with name \"missing\" not found (<runDir>)\n",
            "archive": {"missing": {"dir": "migration/test"}},
        })
    );
    harness
        .session
        .publish(&manifest, &[exchange], b"new")
        .expect("publishes");
    assert!(!stale.exists(), "an export reported missing must be absent");
}

#[test]
fn a_setup_step_that_fails_fails_the_probe() {
    let harness = harness();
    let step = failing_export().note("setup: export").setup();
    let error = harness
        .session
        .exchange(&mut normalizer(), (&step, cli(&step)))
        .err()
        .expect("a failed setup run is an error");
    let text = format!("{error:#}");
    assert!(
        text.contains("exited 2")
            && text.contains("not found (<runDir>)")
            && !text.contains(harness.base.as_str())
            && !text.contains(PROJECT),
        "{text}"
    );
}

/// The import fails (the fake knows no dataset by its file name): the
/// steps that need its output are recorded as not run and never invoked,
/// and no round-trip archive is kept.
#[test]
fn a_failed_import_skips_the_steps_that_need_it() {
    let harness = harness();
    let probe = migration_probe();
    let mut normalizer = normalizer();
    let recorded = super::run::run_steps(&probe, |step| {
        if step.gates == Some(Gate::Import) {
            harness.session.exchange(&mut normalizer, (step, cli(step)))
        } else {
            Ok(answer(step, 200))
        }
    })
    .expect("a failed import is a finding");
    let import = recorded
        .iter()
        .position(|e| e.request.gates == Some(Gate::Import))
        .expect("import");
    let (cleanup, exchanges) = recorded[import..].split_last().expect("cleanup");
    assert_eq!(cleanup.request.phase, Phase::Teardown);
    assert!(cleanup.response.succeeded());
    let outcomes: Vec<Value> = exchanges
        .iter()
        .map(|exchange| serde_json::to_value(&exchange.response).expect("serializes"))
        .collect();
    assert_eq!(outcomes[0]["exit"], 2, "{outcomes:?}");
    assert_eq!(
        outcomes[1..],
        [
            json!({"notRun": "import"}),
            json!({"notRun": "import", "archive": {"notRun": {"dir": "migration/round-trip"}}}),
        ]
    );
    assert_eq!(
        unfinished(exchanges),
        [
            "not run, the import failed: the import's transactions",
            "not run, the import failed: export the imported dataset",
        ],
        "what `record` prints"
    );
    let calls = std::fs::read_to_string(harness.run.join("calls.log")).expect("the fake ran");
    assert_eq!(calls.lines().count(), 1, "only the import ran: {calls}");
    let fixtures = harness.base.join("fixtures");
    let manifest = fixtures.join("probe.json");
    let stale = fixtures.join("migration/round-trip");
    std::fs::create_dir_all(&stale).expect("a previous round-trip");
    std::fs::write(stale.join("data.ndjson"), KEPT_DATA).expect("old evidence");
    harness
        .session
        .publish(&manifest, exchanges, b"new")
        .expect("publishes");
    assert!(!stale.exists());
    assert_eq!(std::fs::read(manifest).expect("manifest"), b"new");
}

pub(super) fn answer(step: &Step, status: u16) -> crate::oracle::fixture::Exchange<'_> {
    use crate::oracle::fixture::{Exchange, Outcome, Response};
    use crate::oracle::http::{Answer, Body};
    let answer = Answer {
        status,
        body: Body::Text(String::new()),
        content_type: None,
    };
    Exchange {
        request: step,
        response: Outcome::Http(Response::normalized(answer, &mut normalizer())),
    }
}
