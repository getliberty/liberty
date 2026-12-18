//! Liberty-owned role checks against the pinned Studio, kept out of
//! upstream discovery. Each case gets a fresh database and user session.

use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use anyhow::{Context as _, ensure};
use camino::Utf8Path;
use liberty_auth::{LoginSecret, SessionToken};
use liberty_manage::ProjectRole;
use tokio::sync::watch;

use super::harness::Harness;
use super::results::{cases, report::JsonReport};
use super::{playwright, run};
use crate::harness::BrowserLogin;
use crate::process::{Exit, run_bounded};
use crate::report::{CaseId, CaseResult, CaseTiming, Outcome, Stage, SuiteId};
use crate::suites::{Discovery, Filter, RunContext, Suite, SuiteRun};

const SUITE_ID: &str = "studio-roles";
const ROLES: &[ProjectRole] = &[
    ProjectRole::Viewer,
    ProjectRole::Contributor,
    ProjectRole::Editor,
    ProjectRole::Developer,
    ProjectRole::Administrator,
];

fn case(role: ProjectRole) -> CaseId {
    CaseId::new(SuiteId::new(SUITE_ID), role.name())
}

/// Independent, Liberty-owned Playwright workflows.
pub(crate) struct StudioRoles;

impl Suite for StudioRoles {
    fn id(&self) -> &'static str {
        SUITE_ID
    }

    fn stage(&self) -> Stage {
        Stage::E2e
    }

    fn discover(&self, _: &RunContext) -> anyhow::Result<Discovery> {
        Ok(Discovery::Pinned(ROLES.iter().copied().map(case).collect()))
    }

    fn discover_and_run(
        &self,
        ctx: &RunContext,
        filter: &Filter,
    ) -> anyhow::Result<(Discovery, SuiteRun)> {
        let mut suite = SuiteRun::default();
        let mut refused = BTreeSet::new();
        for &role in ROLES {
            if filter.selects(&case(role), role.name()) {
                let roles: &[ProjectRole] = match role {
                    ProjectRole::Editor => &[ProjectRole::Contributor, ProjectRole::Viewer],
                    ProjectRole::Developer => &[ProjectRole::Viewer],
                    ProjectRole::Administrator => &[ProjectRole::Editor],
                    ProjectRole::Viewer | ProjectRole::Contributor => &[],
                };
                let peers: Vec<_> = roles
                    .iter()
                    .map(|&role| (role, SessionToken::generate()))
                    .collect();
                let browser = match role {
                    ProjectRole::Viewer => Some(BrowserLogin::new(Some(LoginSecret::generate()))?),
                    ProjectRole::Contributor => Some(BrowserLogin::new(None)?),
                    _ => None,
                };
                let proof = Proof {
                    browser: browser.as_ref(),
                    peers: &peers,
                    role,
                    root: &ctx.workspace_root,
                };
                let run = run::run(ctx, run::Workload::Role(proof))?;
                suite.results.extend(run.results);
                suite.timings.extend(run.timings);
                refused.extend(run.refused_hosts);
            }
        }
        suite.refused_hosts = refused.into_iter().collect();
        Ok((self.discover(ctx)?, suite))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Proof<'a> {
    pub(super) role: ProjectRole,
    pub(super) browser: Option<&'a BrowserLogin>,
    pub(super) peers: &'a [(ProjectRole, SessionToken)],
    root: &'a Utf8Path,
}

impl Proof<'_> {
    fn credentials(self, command: &mut tokio::process::Command) -> anyhow::Result<()> {
        command
            .env_remove("DEBUG")
            .env_remove("NODE_DEBUG")
            .env_remove("PWDEBUG")
            .env_remove("LIBERTY_STUDIO_EMAIL")
            .env_remove("LIBERTY_STUDIO_PASSWORD");
        if let Some(browser) = self.browser {
            command.env(
                "LIBERTY_STUDIO_EMAIL",
                crate::devenv::DevEnv::load()?.identity.user_email,
            );
            if let Some(password) = &browser.password {
                command.env("LIBERTY_STUDIO_PASSWORD", password.expose());
            }
        }
        for (role, token) in self.peers {
            command.env(
                format!("LIBERTY_STUDIO_{}_TOKEN", role.name().to_ascii_uppercase()),
                token.expose(),
            );
        }
        Ok(())
    }

    pub(super) async fn check(
        self,
        e2e: &Utf8Path,
        harness: &Harness,
        artifacts: &Utf8Path,
        token: &str,
        interrupt: &mut watch::Receiver<bool>,
    ) -> anyhow::Result<SuiteRun> {
        let log = artifacts.join("playwright.log");
        let report = artifacts.join("report.json");
        crate::fs::remove_if_present(&report)?;
        let mut command = playwright::command(e2e, harness, &log)?;
        command
            .args(["test", "--workers=1", "--retries=0", "--config"])
            .arg(
                self.root
                    .join("conformance/studio-roles/playwright.config.mjs"),
            )
            .env(
                "LIBERTY_STUDIO_OVERLAY",
                e2e.join(harness.session.overlay_file()?),
            )
            .env("LIBERTY_STUDIO_REPORT", &report)
            .env("LIBERTY_STUDIO_ROLE", self.role.name())
            .env("SANITY_E2E_SESSION_TOKEN", token)
            .env("SANITY_E2E_BASE_URL", super::server::origin());
        self.credentials(&mut command)?;
        let started = Instant::now();
        let run = run_bounded(command, Duration::from_mins(4), interrupt);
        let exit = match self.browser {
            Some(browser) => browser.during(&harness.ca, run).await?,
            None => run.await?,
        };
        let outcome = match exit {
            Exit::Finished(status) if status.success() => verdict(&report, self.role)?,
            Exit::Finished(status) => Outcome::Fail {
                expected: None,
                actual: None,
                diff: format!("Studio {} failed ({status}), see {log}", self.role.name()),
            },
            Exit::TimedOut => Outcome::Error {
                message: format!("Studio {} timed out, see {log}", self.role.name()),
            },
        };
        Ok(SuiteRun {
            results: vec![CaseResult::new(case(self.role), self.role.name(), outcome)],
            timings: vec![CaseTiming::new(case(self.role), started.elapsed())],
            ..SuiteRun::default()
        })
    }
}

/// A successful CLI exit alone allows a skipped test or an empty report.
fn verdict(path: &Utf8Path, role: ProjectRole) -> anyhow::Result<Outcome> {
    let report = JsonReport::read(path)?.with_context(|| format!("missing {path}"))?;
    ensure!(report.errors.is_empty(), "Playwright errors in {path}");
    ensure!(
        one_pass(&report, role),
        "expected one passing {role:?} workflow in {path}"
    );
    Ok(Outcome::Pass)
}

fn one_pass(report: &JsonReport, role: ProjectRole) -> bool {
    let (results, _) = cases::merge(&[], Some(report), "missing Studio role workflow");
    matches!(results.as_slice(), [result]
        if result.name == role.name() && matches!(result.outcome, Outcome::Pass))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_pass_for_the_requested_role_counts() {
        let report = |status: &str| {
            JsonReport::parse(&json!({
                "suites": [{"title":"role.spec.mjs", "specs": [{
                    "title": "viewer", "file": "role.spec.mjs",
                    "tests": [{"expectedStatus": status, "status":"expected", "results":[{"status":status}]}]
                }]}]
            }).to_string()).unwrap()
        };
        assert!(one_pass(&report("passed"), ProjectRole::Viewer));
        assert!(!one_pass(&report("passed"), ProjectRole::Contributor));
        assert!(!one_pass(&report("skipped"), ProjectRole::Viewer));
        assert!(!one_pass(&JsonReport::default(), ProjectRole::Viewer));
    }
}
