//! `liberty sanity` and `liberty env`: point the unmodified `@sanity/cli`
//! at a Liberty install with an isolated `0700` `HOME`, a `0600` token file,
//! HTTPS-only `SANITY_INTERNAL_ENV`, and telemetry disabled.
//! Human review: token handling.
//!
//! # Modules
//!
//! - `install`: typed [`Install`], HTTPS URL validation, and [`InstallError`].
//! - `home`: isolated per-install `0700` `HOME` directory resolution and checks.
//! - `token_file`: `0600` token-file verification and zeroized [`TokenSecret`].
//! - `env`: [`SanityCliEnv`] (the single source of truth for the four
//!   environment variables) and `liberty env`.
//! - `run`: binary discovery (`node_modules/.bin/sanity`, then `PATH`),
//!   child spawning, exit-code passthrough, and `liberty sanity`.

mod env;
mod home;
mod install;
mod run;
mod token_file;

pub(crate) use env::{EnvArgs, run_env};
pub(crate) use run::{SanityArgs, run_sanity};
