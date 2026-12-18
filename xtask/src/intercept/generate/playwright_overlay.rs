//! The Playwright config overlay: runs the upstream Studio e2e config unchanged
//! but chromium-only. A run's Chromium resolves every Sanity-owned host to the
//! proxy (which forwards served hosts and refuses the rest) and trusts the
//! test CA by its SPKI hash; a discovery's overlay maps nothing and launches
//! no browser.

use camino::{Utf8Path, Utf8PathBuf};

use super::file::{js_literal, write_generated};
use crate::intercept::{
    TestCa,
    hosts::SANITY_OWNED_SUFFIXES,
    layout::{E2eSession, e2e_output_dir, e2e_results_path},
};

/// Placeholders in [`TEMPLATE`]: the Chromium arguments (JSON array), what
/// the overlay does to `chromium.launch*` ([`INTERCEPTED_LAUNCH`] or
/// [`NO_LAUNCH`]), the JSON reporter's output file and the per-test output
/// directory (JSON strings).
const INTERCEPT_ARGS: &str = "__INTERCEPT_ARGS__";
const LAUNCH: &str = "__LAUNCH__";
const RESULTS_FILE: &str = "__RESULTS_FILE__";
const OUTPUT_DIR: &str = "__OUTPUT_DIR__";

/// Keeps the projects that run Chromium (by `browserName` or the device
/// preset's `defaultBrowserType`), and appends the interception harness arguments to both the
/// top-level and each project's `launchOptions.args`, since a project's
/// `launchOptions` replaces the top-level one.
///
/// It also wraps `chromium.launch` and `chromium.launchPersistentContext` of
/// the process that loads the config (the runner and every worker), so a
/// browser launched outside the test fixtures gets the arguments too: the
/// upstream `globalSetup` calls a bare `chromium.launch()`. Playwright has no
/// environment variable for extra Chromium arguments, so this overlay is the
/// only hook that covers such launches; arguments already present are not
/// added twice.
const TEMPLATE: &str = r#"// Runs the upstream Playwright config against Liberty through the interception harness.
import { chromium, defineConfig, type PlaywrightTestConfig } from "@playwright/test";

import upstream from "./playwright.config";

type Use = PlaywrightTestConfig["use"];

const INTERCEPT_ARGS: string[] = __INTERCEPT_ARGS__;

function withInterceptArgs<T extends { args?: string[] }>(options?: T): T {
  const args = options?.args ?? [];
  return {
    ...options,
    args: [...args, ...INTERCEPT_ARGS.filter((arg) => !args.includes(arg))],
  } as T;
}

__LAUNCH__

function runsChromium(use: Use): boolean {
  return (use?.browserName ?? use?.defaultBrowserType) === "chromium";
}

function intercepted(use: Use): Use {
  return {
    ...use,
    launchOptions: {
      ...use?.launchOptions,
      args: withInterceptArgs(use?.launchOptions).args,
    },
  };
}

export default defineConfig({
  ...upstream,
  use: intercepted(upstream.use),
  projects: (upstream.projects ?? [])
    .filter((project) => runsChromium(project.use))
    .map((project) => ({ ...project, use: intercepted(project.use) })),
  reporter: [["json", { outputFile: __RESULTS_FILE__ }]],
  outputDir: __OUTPUT_DIR__,
});
"#;

/// A run's launches: every Chromium this process launches is intercepted,
/// including the upstream globalSetup's bare `chromium.launch()`.
const INTERCEPTED_LAUNCH: &str = r#"// Every Chromium this process launches is intercepted, including the upstream
// globalSetup's bare `chromium.launch()`.
const launch = chromium.launch.bind(chromium);
chromium.launch = (options) => launch(withInterceptArgs(options));
const launchPersistentContext = chromium.launchPersistentContext.bind(chromium);
chromium.launchPersistentContext = (userDataDir, options) =>
  launchPersistentContext(userDataDir, withInterceptArgs(options));

// An isolated peer can lose its transport while the author stays connected.
// Only substitute a loopback port. All names, the test CA and proxy policy stay fixed.
export const proxyPort = __PROXY_PORT__;
export function launchViaRelay(port: number) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw new RangeError("Invalid relay port");
  const args = INTERCEPT_ARGS.map(arg =>
    arg.replaceAll(`127.0.0.1:${proxyPort}`, `127.0.0.1:${port}`));
  return launch({args});
}"#;

/// A discovery's launches: `--list` starts no browser, and one started anyway
/// fails before it can reach any host, since nothing maps the hosts.
const NO_LAUNCH: &str = r#"// A discovery only lists the cases: it launches no browser, and a launch fails
// here before it can reach any host (this overlay maps none).
function launchesNoBrowser(): never {
  throw new Error("Liberty discovery overlay: listing the cases launches no browser");
}
chromium.launch = launchesNoBrowser;
chromium.launchPersistentContext = launchesNoBrowser;"#;

/// Writes `session`'s overlay to `e2e_dir/`[`E2eSession::overlay_file`]. A
/// run's maps the Sanity-owned hosts to its proxy on `127.0.0.1:<proxy_port>`;
/// a discovery's maps nothing and launches no browser.
pub fn write_playwright_overlay(
    e2e_dir: &Utf8Path,
    ca: &TestCa,
    session: E2eSession,
) -> anyhow::Result<Utf8PathBuf> {
    let (args, launch) = match session {
        E2eSession::Run { proxy_port } => (
            intercept_args(ca, proxy_port),
            INTERCEPTED_LAUNCH.replace("__PROXY_PORT__", &proxy_port.to_string()),
        ),
        E2eSession::Discovery => (Vec::new(), NO_LAUNCH.to_owned()),
    };
    let args = serde_json::to_string_pretty(&args)?;
    let body = TEMPLATE
        .replace(INTERCEPT_ARGS, &args)
        .replace(LAUNCH, &launch)
        .replace(RESULTS_FILE, &js_literal(e2e_results_path()?.as_str())?)
        .replace(OUTPUT_DIR, &js_literal(e2e_output_dir()?.as_str())?);
    write_generated(e2e_dir.join(session.overlay_file()?), &body)
}

/// The Chromium arguments of a run: every Sanity-owned host (any depth) to
/// the proxy on `proxy_port`, which forwards the served ones and refuses the
/// rest; the test CA trusted by SPKI; no system proxy.
fn intercept_args(ca: &TestCa, proxy_port: u16) -> Vec<String> {
    let rules: Vec<String> = SANITY_OWNED_SUFFIXES
        .iter()
        .flat_map(|suffix| {
            [
                format!("MAP *.{suffix} 127.0.0.1:{proxy_port}"),
                format!("MAP {suffix} 127.0.0.1:{proxy_port}"),
            ]
        })
        .collect();
    [
        format!("--host-resolver-rules={}", rules.join(",")),
        format!(
            "--ignore-certificate-errors-spki-list={}",
            ca.spki_sha256_b64
        ),
        // A system or environment proxy would see the mapped names before the
        // resolver rules apply and could forward them to real Sanity.
        "--no-proxy-server".to_owned(),
    ]
    .into()
}
