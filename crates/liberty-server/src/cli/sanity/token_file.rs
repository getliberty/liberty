//! `0600` token-file verification and zeroized [`TokenSecret`].
//! Human review: token handling.
//!
//! The file is opened and checked by the one trust rule of secret files,
//! `liberty_manage::secrets::open_trusted` (a regular file owned by the
//! effective user or root with no group or other bits, checked on the opened
//! descriptor; symlinks followed, so secret-mount symlinks such as Kubernetes
//! `Secret` volumes work; non-blocking, so a FIFO cannot hang).

use std::fmt;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;

use liberty_manage::secrets::{Untrusted, open_trusted};
use zeroize::{ZeroizeOnDrop, Zeroizing};

use super::install::InstallError;

/// Hard cap on a token file's length so an accidental binary or huge file
/// cannot exhaust memory.
pub(crate) const MAX_TOKEN_FILE_BYTES: usize = 16 * 1024;

/// A Bearer token wiped from memory on drop and always redacted in [`fmt::Debug`].
#[derive(ZeroizeOnDrop)]
pub(crate) struct TokenSecret(Zeroizing<String>);

impl TokenSecret {
    pub(crate) fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for TokenSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

/// Opens, verifies (`0600` / no group or other bits, owned by user or root,
/// regular file), and reads a single-line Bearer token from `path`.
pub(crate) fn read_token_file(path: &Path) -> Result<TokenSecret, InstallError> {
    let file = open_trusted_token_file(path)?;
    // Pre-allocate once so `read_to_end` never reallocates and frees an
    // unzeroized prefix copy of the token (matching `LocalKeyFile::open`).
    let mut bytes = Zeroizing::new(Vec::with_capacity(MAX_TOKEN_FILE_BYTES + 1));
    file.take(MAX_TOKEN_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|source| InstallError::TokenRead {
            path: path.to_owned(),
            source,
        })?;
    if bytes.len() > MAX_TOKEN_FILE_BYTES {
        return Err(InstallError::TokenTooLarge {
            path: path.to_owned(),
        });
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Err(InstallError::TokenNotUtf8 {
            path: path.to_owned(),
        });
    };
    let trimmed = text.trim_end_matches(['\r', '\n']);
    if trimmed.trim().is_empty() {
        return Err(InstallError::TokenEmpty {
            path: path.to_owned(),
        });
    }
    if trimmed.contains(['\0', '\n', '\r']) {
        return Err(InstallError::TokenInvalid {
            path: path.to_owned(),
        });
    }
    Ok(TokenSecret(Zeroizing::new(trimmed.to_owned())))
}

/// The token file at `path`, opened by the one trust rule of secret files
/// (`liberty_manage::secrets::open_trusted`), a refusal named as an
/// [`InstallError`].
fn open_trusted_token_file(path: &Path) -> Result<File, InstallError> {
    let path_buf = || path.to_owned();
    open_trusted(path).map_err(|untrusted| match untrusted {
        Untrusted::Missing => InstallError::TokenMissing { path: path_buf() },
        Untrusted::Unreadable(source) => InstallError::TokenRead {
            path: path_buf(),
            source,
        },
        Untrusted::NotAFile => InstallError::TokenNotAFile { path: path_buf() },
        Untrusted::WrongOwner { owner, expected } => InstallError::TokenWrongOwner {
            path: path_buf(),
            owner,
            expected,
        },
        Untrusted::Exposed { mode } => InstallError::TokenPermissionsTooOpen {
            path: path_buf(),
            mode,
        },
        Untrusted::Uncheckable => InstallError::TokenPermissionsUncheckable { path: path_buf() },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_secret_debug_is_redacted() {
        let secret = TokenSecret(Zeroizing::new("olsk_never_print_me".to_owned()));
        assert_eq!(format!("{secret:?}"), "[redacted]");
        assert!(!format!("{secret:?}").contains("olsk_never_print_me"));
    }
}
