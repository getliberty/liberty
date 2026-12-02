//! The Node side of the upstream suites: the pinned pnpm, a checkout's
//! dependencies and package build, and Playwright's Chromium.

use std::{ffi::OsString, process::Command};

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};

use super::command::Step;
use crate::process as exec;

/// `vendor/.tools`: the npm prefix pnpm is installed into.
fn tools_dir(vendor: &Utf8Path) -> Utf8PathBuf {
    vendor.join(".tools")
}

/// `PATH` with `vendor/.tools/bin` first. pnpm must come from there: version
/// manager shims (proto, corepack) break pnpm's nested lifecycle scripts.
fn path_with_tools(vendor: &Utf8Path) -> anyhow::Result<OsString> {
    // An unset PATH is an empty one: only the tools directory is searched.
    let current = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(tools_dir(vendor).join("bin").into_std_path_buf())
        .chain(std::env::split_paths(&current));
    std::env::join_paths(dirs).context("building PATH")
}

/// A pnpm invocation in `dir` that resolves pnpm from `vendor/.tools/bin`.
fn pnpm(vendor: &Utf8Path, dir: &Utf8Path) -> anyhow::Result<Command> {
    let mut command = crate::process::tool(tools_dir(vendor).join("bin").join("pnpm"));
    command
        .current_dir(dir)
        .env("PATH", path_with_tools(vendor)?);
    Ok(command)
}

/// The pnpm version of a `packageManager` field (`pnpm@12.23.0+sha512.…`).
pub(super) fn pnpm_version(package_manager: &str) -> anyhow::Result<&str> {
    let version = package_manager
        .strip_prefix("pnpm@")
        .with_context(|| format!("packageManager {package_manager:?} is not pnpm"))?;
    let version = version.split('+').next().unwrap_or(version);
    if version.is_empty() {
        bail!("packageManager {package_manager:?} names no version");
    }
    Ok(version)
}

fn package_manager(checkout: &Utf8Path) -> anyhow::Result<String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Package {
        package_manager: String,
    }
    let path = checkout.join("package.json");
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let package: Package =
        serde_json::from_str(&text).with_context(|| format!("parsing {path}"))?;
    Ok(package.package_manager)
}

/// Installs the checkout's `packageManager` pnpm into `vendor/.tools`.
pub(super) fn ensure_pnpm(vendor: &Utf8Path, checkout: &Utf8Path) -> anyhow::Result<Step> {
    let package_manager = package_manager(checkout)?;
    let wanted = pnpm_version(&package_manager)?;
    let installed = pnpm(vendor, checkout)
        .and_then(|mut command| exec::output(command.arg("--version")))
        .map(|version| version.trim().to_owned());
    if installed.is_ok_and(|version| version == wanted) {
        return Ok(Step::Satisfied);
    }
    exec::run(
        crate::process::tool("npm")
            .args(["install", "--global", "--prefix"])
            .arg(tools_dir(vendor))
            .arg(format!("pnpm@{wanted}")),
    )?;
    Ok(Step::Done)
}

fn modified(path: &Utf8Path) -> anyhow::Result<std::time::SystemTime> {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .with_context(|| format!("reading the modification time of {path}"))
}

/// `pnpm install --frozen-lockfile` in the checkout, unless the installed
/// `node_modules` is newer than the lockfile.
pub(super) fn ensure_dependencies(vendor: &Utf8Path, checkout: &Utf8Path) -> anyhow::Result<Step> {
    let state = checkout.join("node_modules").join(".modules.yaml");
    let lockfile = checkout.join("pnpm-lock.yaml");
    if state.is_file() && modified(&state)? >= modified(&lockfile)? {
        return Ok(Step::Satisfied);
    }
    exec::run(pnpm(vendor, checkout)?.args(["install", "--frozen-lockfile"]))?;
    Ok(Step::Done)
}

/// Builds the library packages the e2e studio depends on (not the studios
/// in `dev/`: the suite runs its studio with `sanity dev`), as upstream CI does before
/// running the suite. Recorded per pinned revision in `vendor/.setup/`.
pub(super) fn ensure_studio_build(
    vendor: &Utf8Path,
    checkout: &Utf8Path,
    rev: &str,
) -> anyhow::Result<Step> {
    let marker = vendor.join(".setup").join("studio-e2e-build.rev");
    if super::sources::recorded_rev(&marker)? == rev {
        return Ok(Step::Satisfied);
    }
    // pnpm's topological recursive run, equivalent to upstream's turbo
    // `build` (`dependsOn: ["^build"]`). Not turbo: it runs each package build
    // with the first pnpm on its PATH, which a version manager's node shim
    // puts first (a corepack shim that cannot run pnpm 12).
    // The dev studios are excluded: their `build` deploys schemas to Sanity.
    exec::run(pnpm(vendor, checkout)?.args([
        "--filter",
        "studio-e2e-testing^...",
        "--filter",
        "!./dev/**",
        "run",
        "build",
    ]))?;
    std::fs::write(&marker, format!("{rev}\n")).with_context(|| format!("writing {marker}"))?;
    Ok(Step::Done)
}

/// Built Presentation preview iframe output directory inside the Studio e2e
/// checkout.
pub(crate) const PREVIEW_IFRAME_DIST: &str = "dev/preview-iframe/dist";

/// Builds the Presentation preview iframe (`dev/preview-iframe`) once per
/// pinned revision (recorded in `vendor/.setup/preview-iframe-build.rev`),
/// skipping when the stamp matches and `dist/index.html` exists.
pub(crate) fn ensure_preview_iframe_build(
    vendor: &Utf8Path,
    checkout: &Utf8Path,
    rev: &str,
) -> anyhow::Result<Step> {
    ensure_preview_iframe_build_with(vendor, checkout, rev, || {
        exec::run(pnpm(vendor, checkout)?.args(["--filter", "preview-iframe", "run", "build"]))
    })
}

fn ensure_preview_iframe_build_with(
    vendor: &Utf8Path,
    checkout: &Utf8Path,
    rev: &str,
    build: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<Step> {
    let marker = vendor.join(".setup").join("preview-iframe-build.rev");
    let dist_index = checkout.join(PREVIEW_IFRAME_DIST).join("index.html");
    if dist_index.is_file() && super::sources::recorded_rev(&marker)? == rev {
        return Ok(Step::Satisfied);
    }
    build()?;
    if !dist_index.is_file() {
        bail!("building preview-iframe did not produce {dist_index}");
    }
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("creating {parent}"))?;
    }
    std::fs::write(&marker, format!("{rev}\n")).with_context(|| format!("writing {marker}"))?;
    Ok(Step::Done)
}

/// `pnpm run build` in the checkout of suite `id`, once per pinned revision
/// (recorded in `vendor/.setup/<id>-build.rev`).
pub(super) fn ensure_package_build(
    vendor: &Utf8Path,
    checkout: &Utf8Path,
    id: &str,
    rev: &str,
) -> anyhow::Result<Step> {
    let marker = vendor.join(".setup").join(format!("{id}-build.rev"));
    if super::sources::recorded_rev(&marker)? == rev {
        return Ok(Step::Satisfied);
    }
    exec::run(pnpm(vendor, checkout)?.args(["run", "build"]))?;
    std::fs::write(&marker, format!("{rev}\n")).with_context(|| format!("writing {marker}"))?;
    Ok(Step::Done)
}

/// Install directories listed by `playwright install --dry-run`.
pub(super) fn install_locations(dry_run: &str) -> Vec<Utf8PathBuf> {
    dry_run
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Install location:"))
        .map(|path| Utf8PathBuf::from(path.trim()))
        .collect()
}

/// Playwright's Chromium (and its helpers) for the e2e package.
pub(super) fn ensure_chromium(e2e_dir: &Utf8Path) -> anyhow::Result<Step> {
    let cli = e2e_dir.join("node_modules").join(".bin").join("playwright");
    let playwright = || {
        let mut command = crate::process::tool(&cli);
        command.current_dir(e2e_dir);
        command
    };
    let planned = exec::output(playwright().args(["install", "--dry-run", "chromium"]))?;
    let locations = install_locations(&planned);
    if !locations.is_empty() && locations.iter().all(|dir| dir.is_dir()) {
        return Ok(Step::Satisfied);
    }
    exec::run(playwright().args(["install", "chromium"]))?;
    Ok(Step::Done)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use camino::Utf8Path;

    use super::{
        PREVIEW_IFRAME_DIST, ensure_preview_iframe_build_with, install_locations, pnpm_version,
    };
    use crate::setup::command::Step;

    #[test]
    fn setup_builds_preview_iframe_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = Utf8Path::from_path(dir.path()).unwrap();
        let vendor = root.join("vendor");
        let checkout = root.join("checkout");
        let dist = checkout.join(PREVIEW_IFRAME_DIST);
        let index = dist.join("index.html");
        let builds = Cell::new(0usize);

        let run_build = || {
            builds.set(builds.get() + 1);
            std::fs::create_dir_all(&dist)?;
            std::fs::write(&index, "<!doctype html>")?;
            Ok(())
        };

        // First call builds and writes the stamp.
        let step =
            ensure_preview_iframe_build_with(&vendor, &checkout, "rev-1", run_build).unwrap();
        assert_eq!(step, Step::Done);
        assert_eq!(builds.get(), 1);
        assert_eq!(
            std::fs::read_to_string(vendor.join(".setup").join("preview-iframe-build.rev"))
                .unwrap()
                .trim(),
            "rev-1"
        );

        // Second call with the same rev and existing dist/index.html skips building.
        let step =
            ensure_preview_iframe_build_with(&vendor, &checkout, "rev-1", run_build).unwrap();
        assert_eq!(step, Step::Satisfied);
        assert_eq!(builds.get(), 1);

        // Removing dist/index.html triggers a rebuild even with the same rev.
        std::fs::remove_file(&index).unwrap();
        let step =
            ensure_preview_iframe_build_with(&vendor, &checkout, "rev-1", run_build).unwrap();
        assert_eq!(step, Step::Done);
        assert_eq!(builds.get(), 2);

        // Changing rev triggers a rebuild and updates the stamp.
        let step =
            ensure_preview_iframe_build_with(&vendor, &checkout, "rev-2", run_build).unwrap();
        assert_eq!(step, Step::Done);
        assert_eq!(builds.get(), 3);
        assert_eq!(
            std::fs::read_to_string(vendor.join(".setup").join("preview-iframe-build.rev"))
                .unwrap()
                .trim(),
            "rev-2"
        );

        // A build that does not produce dist/index.html fails instead of stamping.
        std::fs::remove_file(&index).unwrap();
        let err = ensure_preview_iframe_build_with(&vendor, &checkout, "rev-3", || Ok(()));
        assert!(err.is_err());
        assert_eq!(
            std::fs::read_to_string(vendor.join(".setup").join("preview-iframe-build.rev"))
                .unwrap()
                .trim(),
            "rev-2"
        );
    }

    #[test]
    fn pnpm_version_drops_the_integrity_suffix() {
        assert_eq!(pnpm_version("pnpm@12.23.0").unwrap(), "12.23.0");
        assert_eq!(pnpm_version("pnpm@9.1.0+sha512.abc").unwrap(), "9.1.0");
        assert!(pnpm_version("yarn@4.0.0").is_err());
        assert!(pnpm_version("pnpm@").is_err());
    }

    #[test]
    fn dry_run_locations_are_parsed() {
        let out = "Chrome (playwright chromium v1255)\n  Install location:    /c/chromium-1255\n  Download url: x\n\nFFmpeg\n  Install location:    /c/ffmpeg-1013\n";
        assert_eq!(
            install_locations(out),
            ["/c/chromium-1255", "/c/ffmpeg-1013"]
        );
    }
}
