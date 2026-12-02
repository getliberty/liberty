//! Which server the tests of a checkout talk to.

use camino::Utf8Path;

use super::instance;

/// Names the database server tests use instead of the checkout's own.
pub(crate) const EXTERNAL_URL_ENV: &str = "LIBERTY_TEST_DATABASE_URL";

/// The `DATABASE_URL` for tests of the checkout at `root`: the server named
/// by `LIBERTY_TEST_DATABASE_URL` when set, else this checkout's own,
/// started if it is not running.
pub fn database_url(root: &Utf8Path) -> anyhow::Result<String> {
    resolve(crate::process::env_var(EXTERNAL_URL_ENV)?, || {
        instance::ensure(root)
    })
}

/// [`database_url`] with the variable's value (`None`: unset) and the
/// own-server start given.
fn resolve(
    external: Option<String>,
    own: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    match external {
        Some(url) if url.trim().is_empty() => {
            anyhow::bail!(
                "${EXTERNAL_URL_ENV} is set but empty; unset it or give a postgres:// URL"
            )
        }
        Some(url) => Ok(url),
        None => own(),
    }
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn an_external_server_wins_over_the_checkouts_own() {
        let url = resolve(Some("postgres://ci/db".to_owned()), || {
            anyhow::bail!("started the checkout's own server")
        });
        assert_eq!(url.expect("url"), "postgres://ci/db");
    }

    #[test]
    fn without_the_variable_the_checkouts_own_server_is_used() {
        assert_eq!(resolve(None, || Ok("own".to_owned())).expect("url"), "own");
    }

    #[test]
    fn an_empty_variable_is_an_error_naming_it() {
        let error = resolve(Some("  ".to_owned()), || Ok("own".to_owned())).expect_err("empty");
        assert!(
            error.to_string().contains("LIBERTY_TEST_DATABASE_URL"),
            "{error}"
        );
    }
}
