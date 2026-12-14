//! `liberty token …`: project tokens, one file per subcommand. Stdout
//! carries only the command's result; log lines go to stderr (`main.rs`).
//! Each command is a thin wrapper over a `token.*` catalog command of
//! `liberty-manage`, run as the local operator (`cli::operator`), so it is
//! authorized, confirmed and audited as on every other front end.
//! Human review: auth.
//!
//! # Modules
//!
//! - `command`: the subcommands and their dispatch.
//! - `create`: `liberty token create`: a token, printed once.
//! - `list`: `liberty token list`: a project's tokens, never a secret.
//! - `revoke`: `liberty token revoke`: deletes one token.

mod command;
mod create;
mod list;
mod revoke;

pub(crate) use command::{TokenCommand, run};
