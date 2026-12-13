//! The console router in process, over a real store. Tests cover scoped
//! sign-in and membership revocation (`sessions`), browser proofs (`harness`),
//! writes (`writes`), member changes and ended sessions as the data plane sees
//! them (`members`, `sessions`), the dataset, CORS origin and API token
//! screens (`datasets`, `cors`, `tokens`), webhooks and their delivery log
//! (`hooks`), organization members with the caller's own standing
//! (`organizations`), and the project overview (`overview`).
//! Human review: CSRF, session, privilege, confirmation.

mod cors;
mod datasets;
mod harness;
mod hooks;
mod members;
mod organizations;
mod overview;
mod sessions;
mod tokens;
mod writes;
