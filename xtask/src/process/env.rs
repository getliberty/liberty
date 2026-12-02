//! Reading this process's environment: the one reading of a variable, so
//! unset and set-but-not-Unicode are told apart everywhere.

use anyhow::Context as _;

/// The value of variable `key`: `None` when it is unset, an error naming it
/// when its value is not Unicode (never read as unset).
pub(crate) fn var(key: &str) -> anyhow::Result<Option<String>> {
    match std::env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading ${key}")),
    }
}
