//! `.cargo/config.toml` `[env]` must not become a second home of the dev
//! environment: every variable of `cargo xtask env` set there (the
//! `LIBERTY_S3_*` client settings) has to equal the value derived from
//! `deploy/dev/devenv.toml`, until cargo can read them from there.
//! `DATABASE_URL` may not be set there at all: it carries the
//! generated dev password (`super::secrets`).

use anyhow::Context as _;
use camino::Utf8Path;

use super::{DEVENV_PATH, DevEnv};

/// Cargo's config file, relative to the workspace root.
const CARGO_CONFIG: &str = ".cargo/config.toml";

/// Fails when `<root>/.cargo/config.toml` sets an `[env]` variable of the
/// dev environment ([`checked`]) to anything but its value derived from
/// `deploy/dev/devenv.toml` as written (no shell's port overrides). No
/// config file, or no such entry, is fine.
pub fn check_cargo_env(root: &Utf8Path) -> anyhow::Result<()> {
    check_cargo_env_against(root, &DevEnv::defined()?)
}

fn check_cargo_env_against(root: &Utf8Path, env: &DevEnv) -> anyhow::Result<()> {
    let path = root.join(CARGO_CONFIG);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("reading {path}")),
    };
    let config: toml::Table = toml::from_str(&text).with_context(|| format!("parsing {path}"))?;
    let Some(set) = config.get("env") else {
        return Ok(());
    };
    anyhow::ensure!(
        set.get(DATABASE_URL).is_none(),
        "{CARGO_CONFIG} sets [env] {DATABASE_URL}, which would carry the dev Postgres \
         password; delete the entry and use `eval \"$(cargo xtask testdb env)\"`"
    );
    for (key, expected) in checked(env) {
        let Some(value) = set.get(key) else {
            continue;
        };
        // `[env]` takes a string or `{ value = "…" }`.
        let set = value
            .as_str()
            .or_else(|| value.get("value").and_then(toml::Value::as_str))
            .with_context(|| {
                format!("{CARGO_CONFIG} [env] {key} is neither a string nor {{ value = … }}")
            })?;
        anyhow::ensure!(
            set == expected,
            "{CARGO_CONFIG} sets {key}={set}, but {DEVENV_PATH} gives {expected}; \
             delete the [env] entry and use `eval \"$(cargo xtask env)\"`, or fix {DEVENV_PATH}"
        );
    }
    Ok(())
}

/// The variable that carries the dev password, never set in cargo's config.
const DATABASE_URL: &str = "DATABASE_URL";

/// The variables a test reads from the dev environment that cargo's config
/// may set, as `cargo xtask env` prints them.
fn checked(env: &DevEnv) -> Vec<(&'static str, String)> {
    env.s3_client_env()
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;

    use super::{check_cargo_env, check_cargo_env_against};
    use crate::devenv::DevEnv;
    use crate::workspace;

    fn write_config(text: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join(".cargo")).expect("mkdir");
        std::fs::write(dir.path().join(".cargo/config.toml"), text).expect("write");
        dir
    }

    #[test]
    fn the_workspace_config_agrees_with_the_devenv() {
        let root = workspace::root().expect("workspace root");
        check_cargo_env(&root).expect("`.cargo/config.toml` agrees with devenv.toml");
    }

    #[test]
    fn a_database_url_is_an_error() {
        let env = DevEnv::defined().expect("devenv parses");
        for config in [
            "[env]\nDATABASE_URL = \"postgres://u:p@127.0.0.1:1/d\"\n",
            "[env]\nDATABASE_URL = { value = \"postgres://u:p@127.0.0.1:1/d\" }\n",
        ] {
            let dir = write_config(config);
            let root = Utf8Path::from_path(dir.path()).expect("utf-8");
            let error = check_cargo_env_against(root, &env).expect_err("refused");
            assert!(error.to_string().contains("testdb env"), "{error}");
        }
        let dir = write_config("");
        let root = Utf8Path::from_path(dir.path()).expect("utf-8");
        check_cargo_env_against(root, &env).expect("no config entry is fine");
    }

    #[test]
    fn a_different_s3_setting_is_an_error() {
        let env = DevEnv::defined().expect("devenv parses");
        for (key, value) in env.s3_client_env() {
            let dir = write_config(&format!("[env]\n{key} = {{ value = \"{value}\" }}\n"));
            let root = Utf8Path::from_path(dir.path()).expect("utf-8");
            check_cargo_env_against(root, &env).expect("agrees");
            let dir = write_config(&format!("[env]\n{key} = \"{value}-other\"\n"));
            let root = Utf8Path::from_path(dir.path()).expect("utf-8");
            let error = check_cargo_env_against(root, &env).expect_err("disagrees");
            assert!(error.to_string().contains(key), "{key}: {error}");
        }
    }
}
