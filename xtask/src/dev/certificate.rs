//! The dev server's TLS certificate, issued by `mkcert` (an external dev
//! tool, not a dependency): `cargo xtask dev` serves the API over TLS so
//! the browser speaks HTTP/2 to it, and mkcert's local CA is one the browser
//! already trusts, without flags.
//!
//! Each run issues a fresh certificate for `localhost`, the dev project's
//! host (`<project>.localhost`: browsers do not accept a `*.localhost`
//! wildcard) and the loopback addresses, into `<target>/dev-tls/` (mode
//! 0700; the key 0600). xtask never reads or copies mkcert's CA key. When
//! mkcert or its CA is missing the run stops and says what to install:
//! there is no fallback to plain HTTP, which is what made Studio hang.
//!
//! **Security (human review):** the key is a leaf key for loopback names
//! only, signed by the user's own mkcert CA.

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};

use crate::devenv::DevEnv;
use crate::process;

/// The mkcert program, found on `PATH`.
const MKCERT: &str = "mkcert";

/// What installs mkcert and its CA: Homebrew on macOS, mkcert's own
/// install guide elsewhere.
#[cfg(target_os = "macos")]
const INSTALL: &str = "Run: brew install mkcert && mkcert -install";
#[cfg(not(target_os = "macos"))]
const INSTALL: &str = "Install mkcert (https://github.com/FiloSottile/mkcert#installation), \
                       then run: mkcert -install";

/// What fixes a browser that does not trust the dev certificate: mkcert's
/// CA is missing from its trust store (a new browser, or another user).
pub(super) const TRUST_HINT: &str = "certificate error in the browser? run `mkcert -install`";

/// The CA certificate file in mkcert's `-CAROOT` once its CA exists.
const ROOT_CA: &str = "rootCA.pem";

/// The certificate the dev server serves: PEM files, chain and key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DevCertificate {
    pub(super) cert: Utf8PathBuf,
    pub(super) key: Utf8PathBuf,
}

impl DevCertificate {
    /// The `liberty serve` variables that make it serve this certificate.
    pub(super) fn server_env(&self) -> [(&'static str, String); 2] {
        [
            ("LIBERTY_TLS_CERT", self.cert.to_string()),
            ("LIBERTY_TLS_KEY", self.key.to_string()),
        ]
    }
}

/// Check for the public CA certificate without issuing a leaf or reading a key.
pub(super) fn has_local_ca() -> bool {
    ca_root(MKCERT.as_ref()).is_ok_and(|dir| dir.join(ROOT_CA).is_file())
}

/// Issues the dev certificate into `<target>/dev-tls/`.
pub(super) fn issue(target: &Utf8Path, env: &DevEnv) -> anyhow::Result<DevCertificate> {
    issue_with(MKCERT.as_ref(), &target.join("dev-tls"), &names(env))
}

/// The names the dev certificate covers.
fn names(env: &DevEnv) -> Vec<String> {
    vec![
        "localhost".to_owned(),
        format!("{}.localhost", env.identity.project),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ]
}

/// [`issue`] with the mkcert at `mkcert`, into `dir`, for `names`.
fn issue_with(
    mkcert: &Utf8Path,
    dir: &Utf8Path,
    names: &[String],
) -> anyhow::Result<DevCertificate> {
    let ca_root = ca_root(mkcert)?;
    if !ca_root.join(ROOT_CA).is_file() {
        bail!(
            "mkcert's local CA is not installed (no {ROOT_CA} in {ca_root}): `cargo xtask dev` \
             serves the API over TLS with a certificate from it. {INSTALL}"
        );
    }
    private_dir(dir)?;
    let certificate = DevCertificate {
        cert: dir.join("localhost.pem"),
        key: dir.join("localhost-key.pem"),
    };
    let mut command = issue_command(mkcert, &certificate, names);
    process::run(&mut command).context("issuing the dev TLS certificate with mkcert")?;
    owner_only(&certificate.key, 0o600)?;
    Ok(certificate)
}

/// `mkcert -cert-file <cert> -key-file <key> <names…>`.
fn issue_command(
    mkcert: &Utf8Path,
    certificate: &DevCertificate,
    names: &[String],
) -> std::process::Command {
    let mut command = tool(mkcert);
    command
        .arg("-cert-file")
        .arg(&certificate.cert)
        .arg("-key-file")
        .arg(&certificate.key)
        .args(names);
    command
}

/// The mkcert program at `mkcert`, without `JAVA_HOME`: with it set, mkcert
/// checks the Java trust store on every run (`keytool -list`) and fails
/// when that JDK has no `cacerts` keystore. Issuing a leaf never needs the
/// Java trust store (only `mkcert -install` writes to trust stores).
fn tool(mkcert: &Utf8Path) -> std::process::Command {
    let mut command = process::tool(mkcert);
    command.env_remove("JAVA_HOME");
    command
}

/// mkcert's CA directory (`mkcert -CAROOT`); a missing mkcert is an error
/// that says how to install it.
fn ca_root(mkcert: &Utf8Path) -> anyhow::Result<Utf8PathBuf> {
    match process::output(tool(mkcert).arg("-CAROOT")) {
        Ok(text) => Ok(Utf8PathBuf::from(text.trim())),
        Err(error) if not_found(&error) => bail!(
            "mkcert is not installed: `cargo xtask dev` serves the API over TLS (HTTP/2) with a \
             certificate from mkcert's local CA, which your browser trusts. {INSTALL}"
        ),
        Err(error) => Err(error).context("asking mkcert for its CA directory"),
    }
}

/// Whether `error` comes from a program that does not exist.
fn not_found(error: &anyhow::Error) -> bool {
    error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|cause| cause.kind() == std::io::ErrorKind::NotFound)
}

/// Creates `dir` (and its parents) and makes it the owner's only.
fn private_dir(dir: &Utf8Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {dir}"))?;
    owner_only(dir, 0o700)
}

/// Sets `path`'s mode to `mode` (owner bits only).
#[cfg(unix)]
fn owner_only(path: &Utf8Path, mode: u32) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .with_context(|| format!("making {path} private (mode {mode:o})"))
}

#[cfg(not(unix))]
fn owner_only(path: &Utf8Path, _mode: u32) -> anyhow::Result<()> {
    bail!("making {path} private needs a Unix host, like `cargo xtask dev`")
}

#[cfg(test)]
mod tests;
