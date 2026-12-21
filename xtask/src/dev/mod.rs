//! `cargo xtask dev`: the whole local stack in one command, from the values
//! of `deploy/dev/devenv.toml`:
//!
//! 1. refuse a taken server or Studio port (nothing else is touched);
//! 2. the compose services up, and a report when the running Postgres
//!    differs from `deploy/dev/postgres.conf`;
//! 3. the dev database created when missing, then `liberty migrate` and
//!    `liberty seed` (idempotent: an existing dataset is left alone);
//! 4. a TLS certificate from mkcert (`certificate`; missing mkcert or its CA
//!    stops the run with what to install);
//! 5. `liberty serve` with the dev login on loopback, over TLS so the
//!    browser speaks HTTP/2 to it (`https://localhost:<server port>`, the
//!    Studio's `apiHost`), and the generated dev Studio (`sanity dev`,
//!    inside the Node DNS shim);
//! 6. the Studio URL printed; Ctrl-C stops both children.
//!
//! `--release` runs the same stack at production speed: an optimised
//! `liberty` and a built, minified Studio (`sanity build`, then
//! `sanity preview`) instead of `sanity dev`.
//!
//! - `certificate`: the dev server's TLS certificate, issued by mkcert.
//! - `children`: the two children of `cargo xtask dev`, `liberty serve` and the dev Studio.
//! - `command`: the `cargo xtask dev` command: checks, preparation, then the session.
//! - `database`: the dev database.
//! - `studio`: the dev Studio.
//! - `doctor`: read-only prerequisite checks for the local Console.
//! - `console`: HTTPS Vite and a temporary project with a local operator.

mod certificate;
mod children;
mod command;
mod console;
mod database;
pub(crate) mod doctor;
mod studio;

pub use command::{Args, run};
