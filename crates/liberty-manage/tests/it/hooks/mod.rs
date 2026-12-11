//! `hook.*` through the service pipeline over a real store: the lifecycle,
//! the secret and the audit rows (`commands`), refused settings, the SSRF
//! guard and conflicts (`refusals`), dry runs and rollbacks of edits and
//! deletes (`edits`), who may run them (`access`), the delete confirmation
//! (`confirm`), the delivery log reads (`logs`), the instance's network
//! allowlist (`networks`); `support` builds the inputs, a key file and a
//! resolver.

mod access;
mod commands;
mod confirm;
mod edits;
mod logs;
mod networks;
mod refusals;
pub(crate) mod support;
