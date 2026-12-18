//! Scratch Sanity CLI project directory: generates `package.json`,
//! `sanity.cli.ts`, and `sanity.config.ts`, links `node_modules` from the
//! pinned `studio-e2e` checkout, and copies fixture inputs for the run.

use std::process::Stdio;

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};
use tokio::process::Command;

use super::scenario::{DOCUMENTS, Step, StudioWorkspace, TemplateVars};
use crate::devenv::Identity;
use crate::intercept::{Proxying, apply_env_with};
use crate::process::child;
use crate::suites::{RunContext, StudioE2e, Suite as _};

/// The package inside the pinned `studio-e2e` checkout whose installed
/// `node_modules` provides `@sanity/cli`, `sanity`, `sanity/cli`, and `sanity/migrate`.
const PARENT_PACKAGE: &str = "dev/studio-e2e-testing";

/// Inherited Sanity host overrides that must never reach the pinned CLI.
const CLEARED_ENV_VARS: &[&str] = &["SANITY_API_HOST", "SANITY_INTERNAL_ENV"];

/// Where fixture inputs live in the workspace.
const FIXTURES_DIR: &str = "conformance/cli-smoke/fixtures";

/// Scratch directories prepared fresh for every `cli-smoke` run.
pub(crate) struct RunDirs {
    pub(crate) root: Utf8PathBuf,
    pub(crate) out: Utf8PathBuf,
    pub(crate) xdg_config: Utf8PathBuf,
    pub(crate) xdg_cache: Utf8PathBuf,
}

/// The environment of a pinned-CLI run: `token`, no telemetry, update
/// notices or colours, and the hermetic XDG directories of `dirs`; then
/// `node_vars` (the interception harness's, when it runs against Liberty).
pub(crate) fn cli_env(
    token: &str,
    dirs: &RunDirs,
    node_vars: Vec<(&'static str, String)>,
) -> Vec<(&'static str, String)> {
    let mut env = vec![
        ("SANITY_AUTH_TOKEN", token.to_owned()),
        ("SANITY_TELEMETRY_DISABLED", "1".to_owned()),
        ("NO_UPDATE_NOTIFIER", "1".to_owned()),
        ("CI", "true".to_owned()),
        ("NO_COLOR", "1".to_owned()),
        ("XDG_CONFIG_HOME", dirs.xdg_config.to_string()),
        ("XDG_CACHE_HOME", dirs.xdg_cache.to_string()),
    ];
    env.extend(node_vars);
    env
}

/// The pinned `sanity` binary `bin` run in `dir` with `env` and `args`:
/// no proxy, no inherited host override, no stdin. The caller sets stdout
/// and stderr, and runs it bounded (`process::run_bounded`).
pub(crate) fn sanity_command(
    bin: &Utf8Path,
    dir: &Utf8Path,
    env: &[(&'static str, String)],
    args: &[String],
) -> Command {
    let mut command = child(bin);
    apply_env_with(command.as_std_mut(), env, Proxying::Never);
    for var in CLEARED_ENV_VARS {
        command.env_remove(var);
    }
    command.current_dir(dir).args(args).stdin(Stdio::null());
    command
}

/// Resets per-run output (`out/`) and hermetic XDG (`xdg/{config,cache}`)
/// directories under `root` so stale artifacts or user CLI config never leak.
pub(crate) fn prepare_run_dirs(root: Utf8PathBuf) -> anyhow::Result<RunDirs> {
    let out = root.join("out");
    let xdg = root.join("xdg");
    let xdg_config = xdg.join("config");
    let xdg_cache = xdg.join("cache");
    crate::fs::reset_dir(&out)?;
    crate::fs::reset_dir(&xdg)?;
    std::fs::create_dir_all(&xdg_config).with_context(|| format!("creating {xdg_config}"))?;
    std::fs::create_dir_all(&xdg_cache).with_context(|| format!("creating {xdg_cache}"))?;
    Ok(RunDirs {
        root,
        out,
        xdg_config,
        xdg_cache,
    })
}

/// A prepared CLI workspace and the path to the pinned `sanity` binary.
pub(super) struct CliWorkspace {
    pub(super) dir: Utf8PathBuf,
    pub(super) sanity_bin: Utf8PathBuf,
}

/// Creates a clean scratch project at `dir` configured for `identity`.
pub(super) fn prepare(
    ctx: &RunContext,
    dir: &Utf8Path,
    identity: &Identity,
) -> anyhow::Result<CliWorkspace> {
    let (modules, sanity_bin) = pinned_cli(ctx)?;
    crate::fs::reset_dir(dir)?;
    write_project_files(dir, identity)?;
    link_node_modules(&modules, &dir.join("node_modules"))?;
    let fixtures_src = ctx.workspace_root.join(FIXTURES_DIR);
    copy_dir_recursive(&fixtures_src, &dir.join("fixtures"))?;
    let migrations_src = fixtures_src.join("migrations");
    if migrations_src.is_dir() {
        copy_dir_recursive(&migrations_src, &dir.join("migrations"))?;
    }
    Ok(CliWorkspace {
        dir: dir.to_path_buf(),
        sanity_bin,
    })
}

/// The pinned Studio checkout's `node_modules` and its `sanity` binary.
fn pinned_cli(ctx: &RunContext) -> anyhow::Result<(Utf8PathBuf, Utf8PathBuf)> {
    let checkout = ctx.checkout(StudioE2e.id())?;
    let modules = checkout.join(PARENT_PACKAGE).join("node_modules");
    if !modules.is_dir() {
        bail!("{modules} is missing; run `cargo xtask setup` to install the Studio checkout");
    }
    let sanity_bin = find_sanity_bin(&checkout, &modules)?;
    Ok((modules, sanity_bin))
}

/// The pinned `sanity` binary (`@sanity/cli` of the Studio checkout).
pub(crate) fn pinned_sanity_bin(ctx: &RunContext) -> anyhow::Result<Utf8PathBuf> {
    pinned_cli(ctx).map(|(_, bin)| bin)
}

fn find_sanity_bin(checkout: &Utf8Path, modules: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    for candidate in [
        modules.join(".bin").join("sanity"),
        checkout.join("node_modules").join(".bin").join("sanity"),
    ] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "vendored `sanity` binary missing under {checkout}; run `cargo xtask setup` to install it"
    )
}

fn write_project_files(dir: &Utf8Path, identity: &Identity) -> anyhow::Result<()> {
    let project = serde_json::to_string(&identity.project).context("quoting project id")?;
    let dataset = serde_json::to_string(&identity.dataset).context("quoting dataset")?;
    let package_json = serde_json::to_string_pretty(&serde_json::json!({
        "name": "liberty-cli-smoke",
        "private": true,
        "type": "module",
    }))
    .context("rendering package.json")?;
    let cli_config = format!(
        "// Generated by `xtask` for cli-smoke; do not edit.\n\
         import {{defineCliConfig}} from 'sanity/cli'\n\n\
         export default defineCliConfig({{\n  \
           api: {{projectId: {project}, dataset: {dataset}}},\n\
         }})\n"
    );
    for (name, content) in [
        ("package.json", format!("{package_json}\n")),
        ("sanity.cli.ts", cli_config),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, content).with_context(|| format!("writing {path}"))?;
    }
    Ok(())
}

/// Always replace the previous scenario's Studio config, including when
/// returning to the single default workspace.
pub(super) fn write_studio_config(
    vars: &TemplateVars<'_>,
    workspaces: &[StudioWorkspace],
) -> anyhow::Result<()> {
    let project = serde_json::to_string(vars.project).context("quoting project id")?;
    let config = if workspaces.is_empty() {
        let dataset = serde_json::to_string(vars.dataset).context("quoting dataset")?;
        format!("{{...studio, name: 'default', title: 'Liberty CLI Smoke', dataset: {dataset}}}")
    } else {
        let entries = serde_json::to_string(workspaces).context("quoting Studio workspaces")?;
        format!(
            "{entries}.map(({{name, dataset}}) => ({{...studio, name, dataset, title: name, basePath: '/' + name}}))"
        )
    };
    let studio_config = format!(
        "// Generated by `xtask` for cli-smoke; do not edit.\n\
         import {{defineConfig, defineField, defineType}} from 'sanity'\n\n\
         const author = defineType({{\n  \
           name: 'author',\n  \
           title: 'Author',\n  \
           type: 'document',\n  \
           fields: [defineField({{name: 'name', type: 'string', validation: (r) => r.required()}})],\n\
         }})\n\n\
         const article = defineType({{\n  \
           name: 'article',\n  \
           title: 'Article',\n  \
           type: 'document',\n  \
           fields: [\n    \
             defineField({{name: 'title', type: 'string', validation: (r) => r.required()}}),\n    \
             defineField({{name: 'status', type: 'string'}}),\n    \
             defineField({{name: 'touchedByExec', type: 'boolean'}}),\n    \
             defineField({{name: 'author', type: 'reference', to: [{{type: 'author'}}]}}),\n  \
           ],\n\
         }})\n\n\
         const studio = {{projectId: {project}, schema: {{types: [author, article]}}}}\n\n\
         export default defineConfig({config})\n"
    );
    let path = vars.workspace.join("sanity.config.ts");
    std::fs::write(&path, studio_config).with_context(|| format!("writing {path}"))
}

/// Keep the seed next to the copied fixtures so the stock importer resolves
/// local asset URLs relative to the input file. No fixture is rewritten.
pub(super) fn step_args(
    vars: &TemplateVars<'_>,
    scenario: &str,
    step: &Step,
) -> anyhow::Result<Vec<String>> {
    let path = vars
        .workspace
        .join(format!("{scenario}__{}.ndjson", step.id));
    if !step.documents.is_empty() {
        let mut input = Vec::new();
        for document in &step.documents {
            serde_json::to_writer(&mut input, document).context("encoding smoke input")?;
            input.push(b'\n');
        }
        std::fs::write(&path, input).with_context(|| format!("writing {path}"))?;
    }
    Ok(step
        .args
        .iter()
        .map(|arg| {
            if arg == DOCUMENTS {
                path.to_string()
            } else {
                vars.expand(arg)
            }
        })
        .collect())
}

fn link_node_modules(modules: &Utf8Path, link: &Utf8Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(modules, link)
            .with_context(|| format!("linking {link} to {modules}"))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (modules, link);
        bail!("cli-smoke links node_modules and requires a Unix host")
    }
}

fn copy_dir_recursive(src: &Utf8Path, dst: &Utf8Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dst).with_context(|| format!("creating {dst}"))?;
    for entry in src
        .read_dir_utf8()
        .with_context(|| format!("listing {src}"))?
    {
        let entry = entry.with_context(|| format!("reading entry in {src}"))?;
        let from = entry.into_path();
        let Some(name) = from.file_name() else {
            continue;
        };
        let to = dst.join(name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).with_context(|| format!("copying {from} to {to}"))?;
        }
    }
    Ok(())
}
