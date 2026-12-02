//! A Postgres server of its own for each checkout's tests.
//!
//! `#[sqlx::test]` names every test database after the test path (the same
//! name in every checkout) and drops it before creating it, so two checkouts
//! running the same tests against one server destroy each other's databases
//! mid-test. Each checkout therefore gets its own throw-away server: the
//! `postgres` service of `deploy/dev/compose.yaml` layered with
//! `deploy/dev/compose.test.yaml` (in-memory, `fsync` off, loopback only), as
//! compose project `liberty-test-<hash of the checkout path>` on a free port.
//! The project never overlaps the shared `liberty` dev project.
//!
//! `cargo xtask verify` (the unit stage) starts it on demand and points the
//! test process at it; `cargo xtask testdb env` does the same for a shell
//! (`eval "$(cargo xtask testdb env)"` before a plain `cargo nextest run`).
//! `testdb down` removes this checkout's server, `testdb prune` the servers
//! of checkouts that no longer exist. `LIBERTY_TEST_DATABASE_URL` names a
//! server to use instead (a CI service); it must not be shared between
//! checkouts that run tests at the same time.
//!
//! - `command`: this checkout's test database server.
//! - `instance`: starting, finding and removing a checkout's test server through `docker compose`.
//! - `lock`: the per-checkout lock that serialises starting the test server
//!   (`crate::lock::LockFile`).
//! - `project`: which compose project belongs to which checkout.
//! - `url`: which server the tests of a checkout talk to.

mod command;
mod instance;
mod lock;
mod project;
mod url;

pub use command::{Args, run};
pub use instance::down_checkout;
pub use project::Project;
pub(crate) use url::EXTERNAL_URL_ENV;
pub use url::database_url;
