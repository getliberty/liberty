//! Password types, Argon2id hashing/verification and bounded blocking-pool
//! verifier. Human review: auth.
//! - `login`: password sign-in and session issuance for Studio and console.

mod hash;
mod login;
#[expect(
    clippy::module_inception,
    reason = "M5 plan A1 specifies password/password.rs alongside password/hash.rs"
)]
mod password;
mod verifier;

pub use hash::{hash_password, validate_params, verify_password};
pub use login::{LoginError, PasswordAuthenticator, PasswordLoginError, PasswordSession};
pub use password::{Password, PasswordError, PasswordHash, Verified};
pub use verifier::PasswordVerifier;
