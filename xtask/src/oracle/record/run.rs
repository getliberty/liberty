//! The recording loop: each probe on its scratch dataset, its teardown
//! whatever happened, then its fixture checked for leaks and written.

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8Path;
use serde_json::{Value, json};

use super::cli::CliSession;
use super::http::Roots;
use crate::oracle::credentials::Credentials;
use crate::oracle::fixture::{self, Exchange, Fixture, Outcome};
use crate::oracle::http::{Api, Body, PACE, Payload, Request};
use crate::oracle::normalize::{Normalizer, Secret};
use crate::oracle::probe::{Action, Host, Method, Phase, Probe, Scratch, Step};

/// The API version of the recorder's own requests (scratch datasets, who am I).
const OWN_VERSION: &str = "v2021-06-07";

/// Records `probes` into `root`/[`fixture::DIR`]; an error naming every probe
/// that failed, after all were tried.
pub(crate) fn record(
    root: &Utf8Path,
    credentials: &Credentials,
    probes: &[Probe],
) -> anyhow::Result<()> {
    let api = Api::new(credentials);
    let identities = [
        (
            Secret::UserId,
            own_id(&api, Host::Global, &format!("/{OWN_VERSION}/users/me"))?,
        ),
        (
            Secret::SessionId,
            own_id(&api, Host::Project, "/v1/auth/id")?,
        ),
    ];
    let dir = root.join(fixture::DIR);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {dir}"))?;
    let recorder = Recorder {
        api: &api,
        token: &credentials.token,
        roots: Roots {
            workspace: root.to_owned(),
            inputs: dir.join(fixture::INPUTS),
        },
        fixtures: &dir,
    };
    let mut failed = Vec::new();
    for probe in probes {
        let mut secrets = credentials.secrets();
        secrets.extend(identities.iter().cloned());
        match recorder.record_probe(secrets, probe) {
            Ok(Recorded {
                exchanges,
                unfinished,
            }) => {
                let mut out = std::io::stdout().lock();
                writeln!(out, "{}: {exchanges} exchanges", probe.name)?;
                // Recorded as typed findings in the fixture, and said here so
                // the owner sees them.
                for line in unfinished {
                    writeln!(out, "  {line}")?;
                }
            }
            Err(error) => {
                writeln!(std::io::stderr().lock(), "{}: {error:#}", probe.name)?;
                failed.push(probe.name);
            }
        }
    }
    anyhow::ensure!(
        failed.is_empty(),
        "{} probes failed: {}; re-run them with --probe",
        failed.len(),
        failed.join(", ")
    );
    Ok(())
}

/// The `id` the token's identity endpoint `path` answers (its user, its
/// session): secrets every fixture is checked against.
fn own_id(api: &Api, host: Host, path: &str) -> anyhow::Result<String> {
    let answer = api.send(&own(Method::Get, host, path, Payload::None))?;
    anyhow::ensure!(
        answer.status == 200,
        "{path} answered {}: is the token valid?",
        answer.status
    );
    let Body::Text(text) = &answer.body else {
        anyhow::bail!("{path} answered an image");
    };
    let me: Value = serde_json::from_str(text).with_context(|| format!("parsing {path}"))?;
    me["id"]
        .as_str()
        .map(str::to_owned)
        .with_context(|| format!("{path} named no id"))
}

fn own<'a>(method: Method, host: Host, path: &'a str, body: Payload<'a>) -> Request<'a> {
    Request {
        shown: path,
        method,
        host,
        path,
        query: &[],
        body,
        anonymous: false,
        accept: None,
        trigger: None,
    }
}

/// A recorded probe: its exchange count, and what it did not do
/// ([`super::gate::unfinished`]).
struct Recorded {
    exchanges: usize,
    unfinished: Vec<String>,
}

/// What every probe of one recording shares.
struct Recorder<'r> {
    api: &'r Api,
    token: &'r str,
    roots: Roots,
    fixtures: &'r Utf8Path,
}

impl Recorder<'_> {
    fn record_probe(
        &self,
        mut secrets: Vec<(Secret, String)>,
        probe: &Probe,
    ) -> anyhow::Result<Recorded> {
        let api = self.api;
        let dataset = format!("oracle-{}", hex::encode(rand::random::<[u8; 4]>()));
        secrets.push((Secret::Dataset, dataset.clone()));
        let mut normalizer = Normalizer::new(secrets);
        let cli = probe
            .steps
            .iter()
            .any(|step| step.cli().is_some())
            .then(|| CliSession::prepare(&self.roots.workspace, self.token, probe.name))
            .transpose()?;
        let scratch = probe.scratch == Scratch::Dataset;
        if scratch {
            scratch_dataset(api, Method::Put, &dataset)?;
        }
        let exchanges = run_steps(probe, |step| {
            self.exchange(&mut normalizer, step, cli.as_ref())
        });
        let cleanup = if scratch {
            scratch_dataset(api, Method::Delete, &dataset)
        } else {
            Ok(())
        };
        let exchanges = crate::cleanup::finish(exchanges, cleanup, "deleting the scratch dataset")?;
        let recorded = Recorded {
            exchanges: exchanges.len(),
            unfinished: super::gate::unfinished(&exchanges),
        };
        let text = serde_json::to_string_pretty(&Fixture {
            probe: probe.name,
            settles: probe.settles,
            exchanges: &exchanges,
        })
        .context("rendering the fixture")?
            + "\n";
        normalizer.refuse_leaks(&text)?;
        let file = self.fixtures.join(format!("{}.json", probe.name));
        match cli {
            Some(cli) => cli.publish(&file, &exchanges, text.as_bytes())?,
            None => crate::fs::replace_file(&file, text.as_bytes())?,
        }
        Ok(recorded)
    }

    /// One step: an HTTP request, or a CLI run in the probe's session.
    fn exchange<'a>(
        &self,
        normalizer: &mut Normalizer,
        step: &'a Step,
        cli: Option<&CliSession>,
    ) -> anyhow::Result<Exchange<'a>> {
        match (&step.action, cli) {
            (Action::Http(http), _) => {
                super::http::exchange(self.api, normalizer, (step, http), &self.roots)
            }
            (Action::Cli(run), Some(session)) => session.exchange(normalizer, (step, run)),
            (Action::Cli(_), None) => {
                anyhow::bail!("{}: a CLI step without a CLI session", step.note)
            }
        }
    }
}

/// Run the main steps, then attempt cleanup even after a transport error.
pub(super) fn run_steps<'a>(
    probe: &'a Probe,
    mut run: impl FnMut(&'a Step) -> anyhow::Result<Exchange<'a>>,
) -> anyhow::Result<Vec<Exchange<'a>>> {
    let mut gates = super::gate::Gates::default();
    let (main, teardown) = probe
        .steps
        .split_at(probe.steps.partition_point(|s| s.phase != Phase::Teardown));
    let mut exchanges = Vec::with_capacity(probe.steps.len());
    let outcome = main.iter().try_for_each(|step| {
        exchanges.push(gates.exchange(step, &mut run)?);
        Ok(())
    });
    let mut cleanup_errors = Vec::new();
    for step in teardown {
        match gates.exchange(step, &mut run) {
            Ok(Exchange {
                response: Outcome::Http(response),
                ..
            }) if !response.succeeded() && !already_deleted(step, response.status) => {
                cleanup_errors.push(format!("{}: HTTP {}", step.note, response.status));
            }
            Ok(done) => exchanges.push(done),
            Err(error) => cleanup_errors.push(format!("{}: {error:#}", step.note)),
        }
    }
    with_teardown(outcome, &cleanup_errors)?;
    Ok(exchanges)
}

/// A probe can delete its dataset before teardown. Its final DELETE
/// confirms absence in that case and the fixture keeps the 404.
fn already_deleted(step: &Step, status: u16) -> bool {
    status == 404 && matches!(&step.action, Action::Http(http) if http.method == Method::Delete)
}

/// Creates (`Put`) or deletes the private scratch dataset; any answer but a
/// 2xx is an error.
fn scratch_dataset(api: &Api, method: Method, dataset: &str) -> anyhow::Result<()> {
    let path = format!("/{OWN_VERSION}/datasets/{dataset}");
    let body = json!({"aclMode": "private"});
    let body = if method == Method::Put {
        Payload::Json(&body)
    } else {
        Payload::None
    };
    let mut request = own(method, Host::Project, &path, body);
    request.shown = "the scratch dataset";
    let answer = api.send(&request)?;
    std::thread::sleep(PACE);
    anyhow::ensure!(
        (200..300).contains(&answer.status),
        "{method:?} of the scratch dataset answered {}; check the project's dataset quota \
         and delete any leftover `oracle-*` dataset",
        answer.status
    );
    Ok(())
}

/// The probe's outcome with its teardown errors: never dropped, as context
/// of a failed step or as an error of their own.
fn with_teardown(outcome: anyhow::Result<()>, cleanup_errors: &[String]) -> anyhow::Result<()> {
    let cleanup = if cleanup_errors.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "teardown failed: {}",
            cleanup_errors.join("; ")
        ))
    };
    crate::cleanup::finish(outcome, cleanup, "teardown")
}

#[cfg(test)]
mod tests {
    use super::with_teardown;

    #[test]
    fn a_failed_step_keeps_the_teardown_errors() {
        let error = with_teardown(
            Err(anyhow::anyhow!("step 2 got no answer")),
            &["x: 503".to_owned()],
        )
        .expect_err("failed");
        let text = format!("{error:#}");
        assert!(
            text.contains("step 2 got no answer") && text.contains("x: 503"),
            "{text}"
        );
    }

    #[test]
    fn teardown_errors_alone_fail_the_probe() {
        let error = with_teardown(Ok(()), &["x: 503".to_owned()]).expect_err("failed");
        assert!(format!("{error:#}").contains("x: 503"));
        assert!(with_teardown(Ok(()), &[]).is_ok());
    }
}
