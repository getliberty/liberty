//! Password login routes (`GET` HTML form + `POST` submit) for
//! `/v{version}/auth/login/password`.
//!
//! # Modules
//!
//! - `handler`: route registration, `POST` orchestration, and session SID
//!   issuance.
//! - `page`: `GET` HTML form with dynamic CSP (`form-action`), request header
//!   CSRF check (`Sec-Fetch-Site`), and form/JSON body decoding.
//! - `verify`: mapping shared login failures to Studio responses.

mod handler;
mod page;
mod verify;

pub use handler::PASSWORD_PROVIDER;
pub(super) use handler::{PASSWORD_LOGIN_PATH, route};
pub(super) use verify::login_error;
