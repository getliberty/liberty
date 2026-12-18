//! The probe's main steps in order, stopping at the first that got no
//! answer. A step that `gates` (the import) and fails is itself a finding;
//! the later steps that `needs` its gate are then recorded as not run and
//! never sent or invoked, so nothing is recorded against what it did not
//! make. A step not run fails the gate it controls too, so skips propagate
//! along a chain of gates. [`unfinished`] names both kinds of gap for `record`'s summary.

use crate::oracle::fixture::{ArchiveOutcome, CliRun, Exchange, NotRun, Outcome};
use crate::oracle::probe::{Gate, Step};

/// A prerequisite opens only after a successful exchange. Missing, failed
/// and skipped prerequisites all keep dependent steps closed, including
/// cleanup after an earlier transport failure.
#[derive(Default)]
pub(super) struct Gates {
    passed: Vec<Gate>,
}

impl Gates {
    pub(super) fn exchange<'a>(
        &mut self,
        step: &'a Step,
        run: &mut impl FnMut(&'a Step) -> anyhow::Result<Exchange<'a>>,
    ) -> anyhow::Result<Exchange<'a>> {
        if let Some(gate) = step.needs.filter(|gate| !self.passed.contains(gate)) {
            return Ok(not_run(step, gate));
        }
        let exchange = match step.gates {
            Some(Gate::Target) => run(step).map_err(|error| {
                error.context(
                "target creation unconfirmed; check for a leftover import dataset before retrying",
            )
            })?,
            _ => run(step)?,
        };
        if let Some(gate) = step.gates.filter(|_| exchange.response.succeeded()) {
            self.passed.push(gate);
        }
        Ok(exchange)
    }
}

fn not_run(step: &Step, gate: Gate) -> Exchange<'_> {
    let archive = step
        .cli()
        .and_then(|cli| cli.keeps.as_ref())
        .map(|archive| ArchiveOutcome::NotRun {
            dir: archive.into.clone(),
        });
    Exchange {
        request: step,
        response: Outcome::NotRun(NotRun {
            not_run: gate,
            archive,
        }),
    }
}

/// What the recording did not do, one line each: an archive a failed CLI
/// run did not keep, a step not run because its gate failed. Each is in the
/// fixture as a typed outcome; `record` says it too.
pub(super) fn unfinished(exchanges: &[Exchange<'_>]) -> Vec<String> {
    exchanges
        .iter()
        .filter_map(|exchange| match &exchange.response {
            Outcome::Cli(CliRun {
                archive: Some(ArchiveOutcome::Missing { dir }),
                ..
            }) => Some(format!(
                "no archive kept in {dir} (the CLI run failed; its exit and output are in the fixture)"
            )),
            Outcome::NotRun(NotRun { not_run, .. }) => Some(format!(
                "not run, the {} failed: {}",
                not_run.name(),
                exchange.request.note
            )),
            Outcome::Cli(_) | Outcome::Http(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Gates;
    use crate::oracle::fixture::{CliRun, Exchange, Outcome};
    use crate::oracle::probe::{Cli, Gate, Step};

    /// A failed run of `step`.
    fn failed(step: &Step) -> Exchange<'_> {
        Exchange {
            request: step,
            response: Outcome::Cli(CliRun {
                exit: Some(1),
                printed: None,
                archive: None,
            }),
        }
    }

    /// A skipped step fails the gate it controls too: `a` fails, so `b`
    /// (needs `a`'s gate) is not run, so `c` (needs `b`'s gate) is not run.
    #[test]
    fn skips_propagate_along_a_chain_of_gates() {
        let a = Cli::sanity(&["a"]).note("a").gates(Gate::Export);
        let b = Cli::sanity(&["b"])
            .note("b")
            .needs(Gate::Export)
            .gates(Gate::Import);
        let c = Cli::sanity(&["c"]).note("c").needs(Gate::Import);
        let mut ran = Vec::new();
        let mut exchanges = Vec::new();
        let mut gates = Gates::default();
        for step in [&a, &b, &c] {
            exchanges.push(
                gates
                    .exchange(step, &mut |step| {
                        ran.push(step.note.clone());
                        Ok(failed(step))
                    })
                    .expect("runs"),
            );
        }
        assert_eq!(ran, ["a"], "only `a` is run");
        let skipped: Vec<bool> = exchanges
            .iter()
            .map(|exchange| matches!(exchange.response, Outcome::NotRun(_)))
            .collect();
        assert_eq!(skipped, [false, true, true]);
    }
}

#[cfg(all(test, unix))]
mod target_tests {
    use super::super::tests::{answer, migration_probe};
    use crate::oracle::probe::{Action, Gate, Method, Phase};

    /// Reject one operation on the import target, simulating all other steps succeeding.
    fn reject_target(method: Method) -> anyhow::Result<Vec<String>> {
        let probe = migration_probe();
        let mut ran = Vec::new();
        super::super::run::run_steps(&probe, |step| {
            ran.push(step.note.clone());
            let rejected = matches!(&step.action, Action::Http(http)
            if http.method == method && http.path.ends_with("/datasets/<dataset>-import"));
            Ok(answer(step, if rejected { 403 } else { 200 }))
        })?;
        Ok(ran)
    }

    #[test]
    fn rejected_target_creation_prevents_import_and_deletion() {
        let ran = reject_target(Method::Put).expect("record the rejection");
        assert_eq!(ran.last().unwrap(), "setup: the import's target dataset");
    }

    #[test]
    fn rejected_target_cleanup_fails_the_recording() {
        let err = reject_target(Method::Delete).unwrap_err();
        assert!(err.to_string().contains("403"), "{err}");
    }

    #[test]
    fn deleting_an_already_absent_dataset_records_the_answer() {
        let probe = migration_probe();
        let recorded = super::super::run::run_steps(&probe, |step| {
            let status = if step.phase == Phase::Teardown {
                404
            } else {
                200
            };
            Ok(answer(step, status))
        })
        .expect("a missing dataset is already gone");
        assert_eq!(
            serde_json::to_value(&recorded.last().unwrap().response).unwrap()["status"],
            404
        );
    }

    #[test]
    fn lost_creation_answer_warns_about_possible_leftovers() {
        let probe = migration_probe();
        let mut cleanup = false;
        let err = super::super::run::run_steps(&probe, |step| {
            if step.gates == Some(Gate::Target) {
                anyhow::bail!("no answer");
            }
            cleanup |= step.phase == Phase::Teardown;
            Ok(answer(step, 200))
        })
        .err()
        .expect("transport failure");
        assert!(!cleanup);
        let text = format!("{err:#}");
        assert!(
            text.contains("no answer") && text.contains("leftover"),
            "{text}"
        );
    }
}
