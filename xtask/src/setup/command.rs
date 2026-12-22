//! `cargo xtask setup`: runs every step in order and reports each one.

use std::io::Write as _;

use camino::Utf8Path;

use super::user_tools::{self, SCCACHE, SHEAR, TYPOS};
use super::{dev_password, node, pg_config, pinned, services, sources, sqlx_cli};
use crate::devenv::DevEnv;
use crate::devenv::secrets::{self, DevPassword};
use crate::intercept::{self, CA_CERT_FILE, intercept_dir};
use crate::suites::{self, ClientIntegration, ClientUnit, RunContext, StudioE2e, Suite};
use crate::workspace;

/// Arguments of `cargo xtask setup`.
#[derive(Debug, Clone, Copy, clap::Args)]
pub struct Args {
    #[command(flatten)]
    part: Part,
    /// Recreate the PostgreSQL container from deploy/dev/compose.yaml (its
    /// data volume stays), so it runs with deploy/dev/postgres.conf, then
    /// run setup.
    #[arg(long, conflicts_with = "tools")]
    recreate_postgres: bool,
    /// Give the running dev PostgreSQL a fresh random password (over the
    /// container's local socket) and record it in the user's config dir
    /// (`liberty/dev-secrets.toml`). A test Postgres of `cargo xtask testdb`
    /// is recreated with it on its next start.
    #[arg(long, conflicts_with = "tools")]
    rotate_dev_password: bool,
}

/// Which part of setup runs: everything unless one part is named.
#[derive(Debug, Clone, Copy, clap::Args)]
#[group(multiple = false)]
struct Part {
    /// Start only the local services (docker compose) and set the dev
    /// bucket's lifecycle rule: what the unit stage needs (CI).
    #[arg(long)]
    services: bool,
    /// Install only the tools of `vendor/.tools` (sqlx-cli and the pins of
    /// `.config/tools.toml`, such as tidy's jscpd): what tidy needs (CI).
    #[arg(long)]
    tools: bool,
}

/// Starts the local services (`deploy/dev/compose.yaml`) unless they run,
/// creating the dev Postgres password first when it is missing.
pub fn services_up(root: &Utf8Path) -> anyhow::Result<()> {
    start(root).map(drop)
}

/// [`services_up`], returning what later steps need.
fn start(root: &Utf8Path) -> anyhow::Result<(DevEnv, DevPassword)> {
    let env = DevEnv::load()?;
    let (password, step) = dev_password::ensure(root, &env)?;
    report("dev Postgres password", step)?;
    report(
        "local services (docker compose)",
        services::ensure(root, &env, &password)?,
    )?;
    Ok((env, password))
}

/// The local services part of setup, in order: the password and the
/// services, a recreated Postgres, a rotated password, the bucket rule.
fn local_services(root: &Utf8Path, args: Args) -> anyhow::Result<()> {
    let (env, mut password) = start(root)?;
    if args.recreate_postgres {
        services::recreate_postgres(root, &env, &password)?;
    }
    if args.rotate_dev_password {
        password = dev_password::rotate(root, &env)?;
        report("dev Postgres password rotated", Step::Done)?;
    }
    report(
        "dev bucket lifecycle rule (deploy/bucket-lifecycle.json)",
        services::ensure_bucket_lifecycle(root, &env, &password)?,
    )
}

/// Reports (to stdout) every setting the dev PostgreSQL runs with a value
/// other than `deploy/dev/postgres.conf`'s, with the command that applies
/// the file. A difference is reported, not an error; failing to read the
/// settings is an error.
pub fn report_postgres_config(root: &Utf8Path) -> anyhow::Result<()> {
    let env = DevEnv::load()?;
    let password = secrets::load()?;
    let psql = services::psql(root, &env, &password, &env.postgres.database);
    let drift = pg_config::check(root, psql)?;
    pg_config::report(&mut std::io::stdout().lock(), &drift)
}

/// What a step did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Nothing to do.
    Satisfied,
    /// The step changed something.
    Done,
}

fn report(name: &str, step: Step) -> anyhow::Result<()> {
    let status = match step {
        Step::Satisfied => "already satisfied",
        Step::Done => "done",
    };
    writeln!(std::io::stdout(), "{name}: {status}")?;
    Ok(())
}

/// The tools part of setup: those installed into `vendor/.tools` (sqlx-cli,
/// the pins of `.config/tools.toml`), then the per-user ones, reported.
fn tools(root: &Utf8Path, vendor: &Utf8Path) -> anyhow::Result<()> {
    report("sqlx-cli (vendor/.tools)", sqlx_cli::ensure(root, vendor)?)?;
    for tool in pinned::ALL {
        report(
            &format!(
                "{} (vendor/.tools, {})",
                tool.crate_name,
                pinned::TOOLS_PATH
            ),
            pinned::ensure(root, vendor, *tool)?,
        )?;
    }
    let mut out = std::io::stdout().lock();
    for tool in [TYPOS, SHEAR, SCCACHE] {
        match user_tools::find(tool) {
            Ok(path) => writeln!(out, "{}: found at {path}", tool.binary)?,
            Err(missing) => writeln!(out, "{}: missing; {missing}", tool.binary)?,
        }
    }
    writeln!(out, "{}", user_tools::status_line(root))?;
    Ok(())
}

/// The suites whose cases only their own test runner can list. The first one
/// installed names the pnpm for all (the client's lockfile installs with the
/// Studio's).
const NODE_SUITES: [&dyn Suite; 3] = [&StudioE2e, &ClientUnit, &ClientIntegration];

/// Installs the dependencies of those of `ids` that are Node suites. Shared
/// with `cargo xtask fetch`.
pub(crate) fn suite_dependencies(
    ctx: &RunContext,
    vendor: &Utf8Path,
    ids: &[&str],
) -> anyhow::Result<()> {
    let checkouts = NODE_SUITES
        .iter()
        .map(|suite| suite.id())
        .filter(|id| ids.contains(id))
        .map(|id| Ok((id, ctx.checkout(id)?)))
        .collect::<anyhow::Result<Vec<_>>>()?;
    if let Some((_, first)) = checkouts.first() {
        report("pnpm (vendor/.tools)", node::ensure_pnpm(vendor, first)?)?;
    }
    for (id, checkout) in &checkouts {
        report(
            &format!("{id} dependencies (pnpm install)"),
            node::ensure_dependencies(vendor, checkout)?,
        )?;
    }
    Ok(())
}

pub fn run(args: Args) -> anyhow::Result<()> {
    let root = &workspace::root()?;
    if args.part.tools {
        return tools(root, &workspace::vendor_dir(root)?);
    }
    local_services(root, args)?;
    if args.part.services {
        return Ok(());
    }
    report_postgres_config(root)?;

    let vendor = workspace::vendor_dir(root)?;
    tools(root, &vendor)?;

    for source in sources::ensure(root, &vendor)? {
        report(&format!("upstream source {}", source.id), source.step)?;
        for warning in &source.warnings {
            writeln!(std::io::stdout(), "  warning: {warning}")?;
        }
    }

    let ctx = RunContext::new(root)?;
    let checkout = ctx.checkout(StudioE2e.id())?;
    let e2e = checkout.join("e2e");
    suite_dependencies(&ctx, &vendor, &suites::ids())?;
    let rev = ctx.pin(StudioE2e.id())?.rev.to_string();
    report(
        "Studio e2e package build (pnpm run build)",
        node::ensure_studio_build(&vendor, &checkout, &rev)?,
    )?;
    report(
        "Studio e2e preview iframe build (pnpm --filter preview-iframe run build)",
        node::ensure_preview_iframe_build(&vendor, &checkout, &rev)?,
    )?;
    report("Playwright Chromium", node::ensure_chromium(&e2e)?)?;

    // The client's integration config runs against `dist/`.
    let integration = ClientIntegration.id();
    report(
        &format!("{integration} package build (pnpm run build)"),
        node::ensure_package_build(
            &vendor,
            &ctx.checkout(integration)?,
            integration,
            ctx.pin(integration)?.rev.as_str(),
        )?,
    )?;

    let ca_dir = intercept_dir()?;
    let had_ca = ca_dir.join(CA_CERT_FILE).is_file();
    intercept::load_or_create_ca(&ca_dir)?;
    report(
        "interception harness test CA",
        if had_ca { Step::Satisfied } else { Step::Done },
    )?;
    Ok(())
}
