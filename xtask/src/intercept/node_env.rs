//! The environment of a Node process that runs inside the interception
//! harness: the DNS shim (`NODE_OPTIONS`), the test CA
//! (`NODE_EXTRA_CA_CERTS`), the refused-hosts log, the proxy port, and no
//! proxy variables. Every suite that runs Node (Studio e2e, `@sanity/client`)
//! builds its environment here, so none of them can reach the real service.

use std::process::Command;

use camino::Utf8Path;

use super::generate::{PROXY_PORT_ENV, REFUSED_LOG_ENV, node_options, write_dns_shim};
use super::layout::intercept_dir;
use super::test_ca::{CA_CERT_FILE, TestCa, load_or_create_ca};

/// Proxy variables a suite process must not inherit: with one set, Node's
/// `fetch` (undici's `EnvHttpProxyAgent`) or a child tool could send traffic
/// for Sanity hosts to a real proxy instead of the interception harness.
pub const PROXY_VARS: &[&str] = &[
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
];

/// The harness environment of a Node process, and the CA it trusts.
pub struct NodeEnv {
    pub ca: TestCa,
    /// `NODE_OPTIONS` (the DNS shim, then `node_flags`), `NODE_EXTRA_CA_CERTS`,
    /// the refused-hosts log and the proxy port.
    pub vars: Vec<(&'static str, String)>,
}

/// Writes the DNS shim and loads (or creates) the test CA, and returns the
/// environment that sends the intercepted hosts' port 443 to `proxy_port`
/// and appends every refused Sanity-owned host to `refused_log`. `node_flags`
/// are appended to `NODE_OPTIONS`.
pub fn node_env(
    proxy_port: u16,
    refused_log: &Utf8Path,
    node_flags: &[&str],
) -> anyhow::Result<NodeEnv> {
    let dir = intercept_dir()?;
    let ca = load_or_create_ca(&dir)?;
    let dns_shim = write_dns_shim(&dir)?;
    let options = std::iter::once(node_options(&dns_shim)?)
        .chain(node_flags.iter().map(|flag| (*flag).to_owned()))
        .collect::<Vec<_>>()
        .join(" ");
    let vars = vec![
        ("NODE_OPTIONS", options),
        ("NODE_EXTRA_CA_CERTS", dir.join(CA_CERT_FILE).into_string()),
        (REFUSED_LOG_ENV, refused_log.to_string()),
        (PROXY_PORT_ENV, proxy_port.to_string()),
    ];
    Ok(NodeEnv { ca, vars })
}

/// Which proxies a Node process may use. It never inherits one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proxying {
    /// None: `NO_PROXY=*` (both spellings).
    Never,
    /// Only those its own code configures: `@sanity/client`'s proxy tests
    /// set `HTTPS_PROXY` to a local proxy they start, which `NO_PROXY=*`
    /// would bypass. The DNS shim still keeps every Sanity host off the
    /// network.
    OwnOnly,
}

/// [`apply_env_with`] with [`Proxying::Never`].
pub fn apply_env(command: &mut Command, env: &[(&'static str, String)]) {
    apply_env_with(command, env, Proxying::Never);
}

/// Removes every proxy variable from `command`, sets `NO_PROXY=*` unless
/// `proxying` allows the process its own, then sets `env`.
pub fn apply_env_with(command: &mut Command, env: &[(&'static str, String)], proxying: Proxying) {
    for var in PROXY_VARS {
        command.env_remove(var);
    }
    if proxying == Proxying::Never {
        command.env("NO_PROXY", "*").env("no_proxy", "*");
    }
    command.envs(env.iter().map(|(key, value)| (*key, value.as_str())));
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::process::Command;

    use super::{PROXY_VARS, Proxying, apply_env, apply_env_with};

    #[test]
    fn every_suite_process_drops_proxy_variables_and_proxies_nothing() {
        let mut command = Command::new("true");
        apply_env(&mut command, &[("SANITY_E2E_DATASET", "e2e".to_owned())]);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
        let value = |key: &str| {
            envs.iter()
                .find(|(k, _)| *k == OsStr::new(key))
                .map(|(_, v)| *v)
        };
        for var in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            assert!(PROXY_VARS.contains(&var), "{var}");
            assert_eq!(value(var), Some(None), "{var} is removed");
        }
        assert_eq!(value("NO_PROXY"), Some(Some(OsStr::new("*"))));
        assert_eq!(value("no_proxy"), Some(Some(OsStr::new("*"))));
        assert_eq!(value("SANITY_E2E_DATASET"), Some(Some(OsStr::new("e2e"))));
    }

    #[test]
    fn a_process_with_its_own_proxies_still_inherits_none() {
        let mut command = Command::new("true");
        apply_env_with(&mut command, &[], Proxying::OwnOnly);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
        for var in PROXY_VARS {
            assert!(
                envs.contains(&(OsStr::new(var), None)),
                "{var} is removed, not set"
            );
        }
    }
}
