//! One cargo-mutants run over one target: its command line ([`arguments`]),
//! the environment its tests need ([`environment`]), and its verdicts.

use std::num::NonZeroUsize;

use anyhow::Context as _;
use camino::{Utf8Path, Utf8PathBuf};

use super::outcomes::{self, Mutant};
use super::targets::{Needs, Target};
use crate::process as exec;
use crate::suites::{GroqSuite, Jobs, RunContext};

/// How long a mutant may take, as multiples of the unmutated tree's own
/// build and test times (cargo-mutants measures them first; its floor for a
/// test is 20 s). A mutant past the bound is a `timeout`, usually a loop the
/// mutation made endless; three times leaves room for a busy machine.
const TIME_BOUND_MULTIPLIER: &str = "3";

/// One target's run.
pub(crate) struct Invocation<'a> {
    pub(crate) target: &'a Target,
    pub(crate) jobs: Jobs,
    /// `--changed`: only the mutants on lines this diff changes.
    pub(crate) diff: Option<&'a Utf8Path>,
    /// cargo-mutants writes `mutants.out/` here.
    pub(crate) output: Utf8PathBuf,
}

impl Invocation<'_> {
    /// The parallelism the target allows: one mutant at a time when its
    /// tests share this checkout's Postgres (see [`Needs::Postgres`]).
    pub(crate) fn effective_jobs(&self) -> Jobs {
        match self.target.needs {
            Needs::Postgres => Jobs::new(NonZeroUsize::MIN),
            Needs::Nothing | Needs::GroqSuite => self.jobs,
        }
    }

    /// The arguments after `cargo-mutants`. `--no-config`: the target table
    /// is the one home of what this command mutates, so the CI job's
    /// `.cargo/mutants.toml` is not merged in.
    pub(crate) fn arguments(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "mutants",
            "--no-config",
            "--no-shuffle",
            "--cap-lints=true",
            "--test-tool=nextest",
            "--colors=never",
        ]
        .map(str::to_owned)
        .to_vec();
        args.push(format!("--package={}", self.target.package));
        args.extend(
            self.target
                .globs()
                .iter()
                .map(|glob| format!("--file={glob}")),
        );
        args.push(format!("--jobs={}", self.effective_jobs()));
        args.push(format!("--timeout-multiplier={TIME_BOUND_MULTIPLIER}"));
        args.push(format!(
            "--build-timeout-multiplier={TIME_BOUND_MULTIPLIER}"
        ));
        args.push(format!("--output={}", self.output));
        if let Some(diff) = self.diff {
            args.push(format!("--in-diff={diff}"));
        }
        if let Some(filter) = self.target.tests {
            args.push("--cargo-test-arg=-E".to_owned());
            args.push(format!("--cargo-test-arg={filter}"));
        }
        args
    }
}

/// The variables the target's tests read. Starting this checkout's test
/// Postgres, or finding the GROQ suite checkout, fails here, before any
/// mutant is built: a run that cannot start is an error.
pub(crate) fn environment(
    root: &Utf8Path,
    target: &Target,
) -> anyhow::Result<Vec<(String, String)>> {
    Ok(match target.needs {
        Needs::Nothing => Vec::new(),
        // The nextest setup script finds DATABASE_URL set and leaves it: the
        // scratch copies cargo-mutants builds in would otherwise each start
        // a Postgres of their own (a copy is another checkout path).
        Needs::Postgres => vec![(
            "DATABASE_URL".to_owned(),
            crate::testdb::database_url(root)?,
        )],
        Needs::GroqSuite => GroqSuite::test_env(&RunContext::new(root)?)?
            .into_iter()
            .map(|(name, path)| (name.to_owned(), path.into_string()))
            .collect(),
    })
}

/// What cargo-mutants' exit code says about a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    /// Every mutant was tested (0: all caught, 2: some survived, 3: some
    /// timed out): `outcomes.json` holds the verdicts.
    Tested,
    /// 4: the tests fail on the unmutated tree, so no verdict means anything.
    BaselineFailed,
    /// Anything else: bad arguments, a build that could not start, a signal.
    Failed,
}

impl Exit {
    pub(crate) fn of(code: Option<i32>) -> Self {
        match code {
            Some(0 | 2 | 3) => Self::Tested,
            Some(4) => Self::BaselineFailed,
            _ => Self::Failed,
        }
    }
}

/// What a tested run left in `mutants.out`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Read {
    /// The verdicts of `outcomes.json`.
    Mutants(Vec<Mutant>),
    /// `--in-diff` left no mutant (a comment-only edit, no Rust lines):
    /// cargo-mutants exits 0 before it writes `mutants.out`.
    NothingInDiff,
}

/// Removes the previous run's `mutants.out` under `output`, so a run that
/// writes none can never be judged by stale verdicts.
pub(crate) fn clear(output: &Utf8Path) -> anyhow::Result<()> {
    let out = output.join("mutants.out");
    match std::fs::remove_dir_all(&out) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error).with_context(|| format!("removing the previous run's {out}")),
    }
}

/// The verdicts in `out` (a `mutants.out` directory) after a tested exit.
/// A missing `outcomes.json` is [`Read::NothingInDiff`] in a `diff` run and
/// an error in any other.
pub(crate) fn read_outcomes(out: &Utf8Path, diff: bool) -> anyhow::Result<Read> {
    let path = out.join("outcomes.json");
    let json = match std::fs::read_to_string(&path) {
        Ok(json) => json,
        Err(error) if diff && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Read::NothingInDiff);
        }
        Err(error) => {
            return Err(error).with_context(|| {
                format!("reading {path}: cargo-mutants exited as if it tested every mutant")
            });
        }
    };
    let mutants = outcomes::parse(&json).with_context(|| format!("reading {path}"))?;
    Ok(Read::Mutants(mutants))
}

/// Runs `invocation` in `root` with `tool`, returning its verdicts.
pub(crate) fn run(
    root: &Utf8Path,
    tool: &Utf8Path,
    invocation: &Invocation<'_>,
    env: &[(String, String)],
) -> anyhow::Result<Read> {
    let output = &invocation.output;
    std::fs::create_dir_all(output).with_context(|| format!("creating {output}"))?;
    clear(output)?;
    let mut command = exec::tool(tool);
    command.current_dir(root).args(invocation.arguments());
    command.envs(env.iter().map(|(name, value)| (name, value)));
    let id = invocation.target.id;
    let status = exec::run_status(&mut command)?;
    let out = output.join("mutants.out");
    match Exit::of(status.code()) {
        Exit::Tested => {}
        Exit::BaselineFailed => anyhow::bail!(
            "target {id}: the tests fail without any mutation ({status}); fix them first \
             (log: {out}/log/baseline.log)"
        ),
        Exit::Failed => anyhow::bail!(
            "target {id}: cargo-mutants could not run ({status}); its error is printed above \
             (more in {out}/debug.log)"
        ),
    }
    read_outcomes(&out, invocation.diff.is_some()).with_context(|| format!("target {id}"))
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use camino::{Utf8Path, Utf8PathBuf};

    use super::{Exit, Invocation, Read, clear, read_outcomes};
    use crate::mutants::targets::{TARGETS, TargetId};
    use crate::suites::Jobs;

    fn invocation(id: TargetId, diff: Option<&Utf8Path>) -> Invocation<'_> {
        Invocation {
            target: TARGETS.iter().find(|t| t.id == id).unwrap(),
            jobs: Jobs::new(NonZeroUsize::new(4).unwrap()),
            diff,
            output: Utf8PathBuf::from("target/mutants/x"),
        }
    }

    #[test]
    fn a_postgres_target_tests_one_mutant_at_a_time_and_narrows_its_tests() {
        let args = invocation(TargetId::StoreLog, None).arguments();
        assert!(args.contains(&"--jobs=1".to_owned()), "{args:?}");
        assert!(
            args.contains(&"--package=liberty-store".to_owned()),
            "{args:?}"
        );
        assert!(args.contains(&"--file=crates/liberty-store/src/log/**/*.rs".to_owned()));
        let at = args
            .iter()
            .position(|a| a == "--cargo-test-arg=-E")
            .unwrap();
        assert!(
            args[at + 1].starts_with("--cargo-test-arg=not test("),
            "{args:?}"
        );
        assert!(!args.iter().any(|a| a.starts_with("--in-diff")), "{args:?}");
    }

    #[test]
    fn changed_passes_the_diff_and_a_pure_target_keeps_its_jobs() {
        let diff = Utf8Path::new("target/mutants/changed.diff");
        let args = invocation(TargetId::Mutate, Some(diff)).arguments();
        assert!(args.contains(&"--in-diff=target/mutants/changed.diff".to_owned()));
        assert!(args.contains(&"--jobs=4".to_owned()), "{args:?}");
        assert!(args.contains(&"--no-config".to_owned()), "{args:?}");
        assert!(
            !args.iter().any(|a| a.starts_with("--cargo-test-arg")),
            "{args:?}"
        );
    }

    #[test]
    fn only_a_tested_exit_has_verdicts_to_read() {
        for code in [0, 2, 3] {
            assert_eq!(Exit::of(Some(code)), Exit::Tested, "{code}");
        }
        assert_eq!(Exit::of(Some(4)), Exit::BaselineFailed);
        for code in [Some(1), Some(5), None] {
            assert_eq!(Exit::of(code), Exit::Failed, "{code:?}");
        }
    }

    fn temp() -> (tempfile::TempDir, Utf8PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(dir.path().to_owned()).unwrap();
        (dir, path)
    }

    const OUTCOMES: &str = r#"{"outcomes":[{"scenario":"Baseline","summary":"Success","log_path":"log/baseline.log"}]}"#;

    #[test]
    fn a_run_starts_without_the_previous_runs_outcomes() {
        let (_dir, output) = temp();
        let out = output.join("mutants.out");
        std::fs::create_dir_all(out.join("log")).unwrap();
        std::fs::write(out.join("outcomes.json"), OUTCOMES).unwrap();
        clear(&output).unwrap();
        assert!(
            !out.exists(),
            "a stale mutants.out would be judged as this run"
        );
        clear(&output).unwrap();
    }

    #[test]
    fn no_outcomes_is_nothing_to_mutate_in_a_diff_run_and_an_error_otherwise() {
        let (_dir, out) = temp();
        assert_eq!(read_outcomes(&out, true).unwrap(), Read::NothingInDiff);
        let error = read_outcomes(&out, false).unwrap_err().to_string();
        assert!(error.contains("outcomes.json"), "{error}");
        std::fs::write(out.join("outcomes.json"), OUTCOMES).unwrap();
        assert_eq!(
            read_outcomes(&out, true).unwrap(),
            Read::Mutants(Vec::new())
        );
    }
}
