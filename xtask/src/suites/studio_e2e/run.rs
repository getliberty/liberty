//! Listing and running the unmodified Studio e2e suite through the
//! interception harness.

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8Path;
use tokio::sync::watch;

use super::harness::{self, Options};
use super::playwright::{self, e2e_dir};
use super::repository_lock;
use super::results::cases::{Case, SOURCE_ID};
use super::server;
use super::studio_build::{self, BuildKey};
use crate::intercept::{E2eSession, Refusals, e2e_artifacts_dir};
use crate::process::interrupt_scope;
use crate::report::{CaseId, CaseResult, Outcome};
use crate::suites::{Filter, RunContext, SuiteRun};

/// The session [`discover`] prepares: it lists the cases outside the lock and
/// owns only the discovery's files.
const DISCOVERY: E2eSession = E2eSession::Discovery;

/// The session a run prepares: its own files, Chromium sent to the proxy on
/// `options.proxy_port`.
fn run_session(options: &Options) -> E2eSession {
    E2eSession::Run {
        proxy_port: options.proxy_port,
    }
}

fn tokio_runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Runtime::new().context("starting the Tokio runtime")
}

/// Lists the suite's cases in the checkout at `checkout`, with the harness
/// environment active but no reverse proxy (listing needs no network).
/// Hosts refused while listing are reported on stderr. Runs outside the
/// machine lock (tidy and `fetch` discover too), so it writes only the
/// discovery's files ([`E2eSession`]), never those of a run in progress.
pub(super) fn discover(checkout: &Utf8Path) -> anyhow::Result<Vec<Case>> {
    tokio_runtime()?.block_on(async {
        let (_scope, mut interrupt) = interrupt_scope()?;
        let e2e = e2e_dir(checkout);
        let harness = harness::prepare(&e2e, &e2e_artifacts_dir()?, DISCOVERY)?;
        harness.reset_refused_log()?;
        let cases = playwright::list(&e2e, &harness, &mut interrupt).await?;
        let refusals = Refusals::logged(&harness.refused_log)?;
        if !refusals.is_empty() {
            writeln!(
                std::io::stderr(),
                "studio-e2e: refused while listing: {}",
                refusals.summary()
            )?;
        }
        Ok(cases)
    })
}

#[derive(Clone, Copy)]
pub(super) enum Workload<'a> {
    Upstream(&'a Filter),
    Role(super::roles::Proof<'a>),
}

/// Runs the selected cases. An infrastructure failure (no install, Liberty
/// or the reverse proxy not starting, the listing failing) is an error, which
/// the referee reports as the one `studio-e2e:runner-error` case.
/// Holds the per-repository Studio e2e lock throughout (taken before the
/// Ctrl-C handler, so a Ctrl-C while waiting for it ends the process).
pub(super) fn run(ctx: &RunContext, workload: Workload<'_>) -> anyhow::Result<SuiteRun> {
    let _lock = repository_lock::take(&ctx.workspace_root)?;
    tokio_runtime()?.block_on(async {
        let (_scope, mut interrupt) = interrupt_scope()?;
        session(ctx, workload, &mut interrupt).await
    })
}

async fn session(
    ctx: &RunContext,
    workload: Workload<'_>,
    interrupt: &mut watch::Receiver<bool>,
) -> anyhow::Result<SuiteRun> {
    let checkout = ctx.checkout(SOURCE_ID)?;
    let pin = ctx.pin(SOURCE_ID)?;
    let vendor = crate::workspace::vendor_dir(&ctx.workspace_root)?;
    if crate::setup::ensure_preview_iframe_build(&vendor, &checkout, pin.rev.as_str())?
        == crate::setup::Step::Done
    {
        writeln!(std::io::stderr(), "studio-e2e: built preview-iframe")?;
    }
    let artifacts = e2e_artifacts_dir()?;
    let (artifacts, authentication) = match workload {
        Workload::Upstream(_) => (artifacts, crate::harness::Authentication::DevToken),
        Workload::Role(proof) => (
            artifacts.join(proof.role.name()),
            crate::harness::Authentication::Session {
                role: proof.role,
                organization: None,
                peers: proof.peers,
                browser: proof.browser,
            },
        ),
    };
    let session = Session {
        e2e: &e2e_dir(&checkout),
        checkout: &checkout,
        rev: pin.rev.as_str(),
        options: &Options::from_env()?,
        artifacts: &artifacts,
    };
    playwright::cli(session.e2e)?;
    server::refuse_running_studio().await?;
    let artifacts = session.artifacts;
    std::fs::create_dir_all(artifacts).with_context(|| format!("creating {artifacts}"))?;

    let harness = harness::prepare(session.e2e, artifacts, run_session(session.options))?;
    harness.reset_refused_log()?;
    let liberty = server::start(&ctx.workspace_root, authentication, &harness.ca).await?;
    let ran = session
        .with_server(&liberty, &harness, workload, interrupt)
        .await;
    liberty.stop_after(ran).await
}

/// Where one run works: the checkout at its pinned revision, its e2e
/// package, and this checkout's artifacts directory.
struct Session<'a> {
    checkout: &'a Utf8Path,
    e2e: &'a Utf8Path,
    rev: &'a str,
    options: &'a Options,
    artifacts: &'a Utf8Path,
}

impl Session<'_> {
    /// The run with Liberty serving on `liberty`: the proxy in front of
    /// it, the built Studio, then the selected cases.
    async fn with_server(
        &self,
        liberty: &crate::harness::Server,
        harness: &harness::Harness,
        workload: Workload<'_>,
        interrupt: &mut watch::Receiver<bool>,
    ) -> anyhow::Result<SuiteRun> {
        let proxy = harness::start_proxy(
            &harness.ca,
            self.options.proxy_port,
            liberty,
            self.artifacts,
            Some(self.checkout.join(crate::setup::PREVIEW_IFRAME_DIST)),
        )
        .await?;
        announce(self.options, &proxy.addr.to_string(), &liberty.origin())?;
        let key = BuildKey::new(self.rev, &harness.env);
        let build_log = self.artifacts.join("studio-build.log");
        let built =
            studio_build::ensure(self.checkout, harness, &key, &build_log, interrupt).await?;
        writeln!(std::io::stderr(), "studio-e2e: built Studio: {built}")?;

        let mut run = match workload {
            Workload::Upstream(filter) => self.upstream(harness, filter, interrupt).await?,
            Workload::Role(proof) => {
                proof
                    .check(self.e2e, harness, self.artifacts, &liberty.token, interrupt)
                    .await?
            }
        };
        let refusals = Refusals::of_run(&harness.refused_log, &proxy)?;
        self.record(&refusals, run.results.len())?;
        if let Workload::Upstream(filter) = workload {
            run.results
                .extend(inert_hosts_check(filter, &run.results, &refusals));
        }
        run.refused_hosts = refusals.unexpected;
        Ok(run)
    }

    async fn upstream(
        &self,
        harness: &harness::Harness,
        filter: &Filter,
        interrupt: &mut watch::Receiver<bool>,
    ) -> anyhow::Result<SuiteRun> {
        let selected: Vec<Case> = playwright::list(self.e2e, harness, interrupt)
            .await?
            .into_iter()
            .filter(|case| filter.selects(&case.id, &case.title))
            .collect();
        if selected.is_empty() {
            return Ok(SuiteRun::default());
        }
        let (results, timings) = playwright::test(
            self.e2e,
            harness,
            self.options,
            &selected,
            filter,
            interrupt,
        )
        .await?;

        Ok(SuiteRun {
            results,
            timings,
            ..SuiteRun::default()
        })
    }

    /// Keeps the run's refused hosts in `refused-hosts.txt` and says how the
    /// run went on stderr.
    fn record(&self, refusals: &Refusals, cases: usize) -> anyhow::Result<()> {
        let refused_path = self.artifacts.join("refused-hosts.txt");
        let lines: String = refusals.lines().map(|line| line + "\n").collect();
        std::fs::write(&refused_path, lines).with_context(|| format!("writing {refused_path}"))?;
        writeln!(
            std::io::stderr(),
            "studio-e2e: {cases} cases; results {}; refused hosts ({} expected, {} not): {}",
            self.artifacts,
            refusals.expected.len(),
            refusals.unexpected.len(),
            refusals.summary()
        )?;
        Ok(())
    }
}

/// Checks that Studio requested the inert hosts on a full run, was refused,
/// and cases still passed. A full run with a passing case and no expected
/// refusal means the inert-host table no longer describes what the Studio
/// loads: the synthetic `studio-e2e:harness-check` case then fails with
/// `Error` (update the table and the decision), next to every case's own
/// result. A filtered run proves nothing either way (its cases may never
/// load the static assets): it is not checked, and its refusals are counted
/// in `refused-hosts.txt` and on stderr.
fn inert_hosts_check(
    filter: &Filter,
    results: &[CaseResult],
    refusals: &Refusals,
) -> Option<CaseResult> {
    let passed = results
        .iter()
        .any(|result| matches!(result.outcome, Outcome::Pass | Outcome::Flaky));
    (filter.is_all() && passed && refusals.expected.is_empty()).then(|| {
        CaseResult::new(
            CaseId::harness_check(SOURCE_ID),
            "the Studio asked for the refused-inert hosts",
            Outcome::Error {
                message: "cases passed, but the Studio asked for none of the refused-inert hosts \
                          (`intercept::hosts`, INERT_HOSTS): the table no longer matches what \
                          the Studio loads; update it and \
                          docs/decisions/2026-12-04-sanity-owned-static-hosts-in-tests.md"
                    .to_owned(),
            },
        )
    })
}

/// Tells the user where the proxy listens and where Liberty serves.
fn announce(options: &Options, proxy: &str, upstream: &str) -> anyhow::Result<()> {
    let mut err = std::io::stderr().lock();
    writeln!(
        err,
        "studio-e2e: reverse proxy on https://{proxy} -> Liberty in process on {upstream}"
    )?;
    if options.port_rewritten() {
        writeln!(
            err,
            "studio-e2e: intercepted hosts' port 443 goes to the proxy on {}",
            options.proxy_port
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DISCOVERY, inert_hosts_check, run_session};
    use crate::intercept::{E2eSession, Refusals};
    use crate::report::{CaseId, CaseResult, Outcome};
    use crate::suites::Filter;
    use crate::suites::studio_e2e::harness::Options;

    fn result(outcome: Outcome) -> CaseResult {
        CaseResult::new(
            "studio-e2e:a.spec.ts::a".parse::<CaseId>().unwrap(),
            "a",
            outcome,
        )
    }

    #[test]
    fn a_full_passing_run_without_an_inert_refusal_fails_the_harness_check() {
        let all = Filter::all();
        let pass = [result(Outcome::Pass)];
        let inert = Refusals::classify(["design-system-static.sanity.io".to_owned()]);
        assert!(inert_hosts_check(&all, &pass, &inert).is_none());
        let failed = inert_hosts_check(&all, &pass, &Refusals::default()).expect("a failed check");
        assert_eq!(failed.id, CaseId::harness_check("studio-e2e"));
        assert!(
            matches!(&failed.outcome, Outcome::Error { message } if message.contains("refused-inert")),
            "{failed:?}"
        );
        // A run where nothing passed proves nothing either way.
        let errored = [result(Outcome::Error {
            message: "no Studio".into(),
        })];
        assert!(inert_hosts_check(&all, &errored, &Refusals::default()).is_none());
    }

    #[test]
    fn a_filtered_run_is_never_checked() {
        let filtered = Filter::containing(Some("documentList".into()));
        let pass = [result(Outcome::Pass)];
        assert!(inert_hosts_check(&filtered, &pass, &Refusals::default()).is_none());
    }

    #[test]
    fn discovery_prepares_the_discovery_session_and_a_run_its_own_port() {
        assert_eq!(DISCOVERY, E2eSession::Discovery);
        let options = Options::from_lookup(|key| {
            (key == "LIBERTY_E2E_PROXY_PORT").then(|| "18443".to_owned())
        })
        .unwrap();
        assert_eq!(run_session(&options), E2eSession::Run { proxy_port: 18443 });
    }
}
