//! The database an in-process Liberty serves from, on the checkout's test
//! Postgres (`testdb`). Two kinds ([`DatabaseChoice`]):
//!
//! - **Scratch** (`liberty_client_<pid>_<nanos>`): created at the start
//!   of a run and dropped at its end. A run that was killed leaves its
//!   database behind; the next run drops every such database whose process
//!   is gone (or whose pid now names a later process), and never one whose
//!   process still runs (a concurrent run).
//! - **Kept** (a fixed name plus the checkout's hash, for example
//!   `liberty_e2e_<hash>`): dropped and created again at the start of a
//!   run, so every run starts empty, and left in place at its end, so what
//!   the run wrote can be inspected. The hash keeps checkouts that share one
//!   server (`LIBERTY_TEST_DATABASE_URL`) from dropping each other's.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::process::{ProcessTable, Running};
use anyhow::Context as _;
use camino::Utf8Path;
use sqlx::postgres::PgConnection;
use sqlx::{AssertSqlSafe, Connection as _};

use crate::testdb;

/// The prefix of every scratch database's name.
const PREFIX: &str = "liberty_client_";

/// Which database a run serves from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DatabaseChoice {
    /// A new database of the run's own, dropped when the run ends.
    Scratch,
    /// The database of this name (`[a-z][a-z0-9_]*`) suffixed with the
    /// checkout's hash, emptied at the start of the run and kept after it.
    Kept(&'static str),
}

/// A run's database on the test Postgres.
pub(crate) struct Database {
    /// The server's maintenance URL (the database `testdb` names).
    admin_url: String,
    pub(crate) name: String,
    pub(crate) url: String,
    choice: DatabaseChoice,
}

impl Database {
    /// Drops the scratch databases of runs that died, then creates this
    /// run's database (dropping a kept one first).
    pub(crate) async fn create(root: &Utf8Path, choice: DatabaseChoice) -> anyhow::Result<Self> {
        let admin_url = testdb::database_url(root)?;
        let name = match choice {
            DatabaseChoice::Scratch => {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .context("reading the clock")?
                    .as_nanos();
                format!("{PREFIX}{}_{nanos}", std::process::id())
            }
            DatabaseChoice::Kept(name) => {
                let scoped = format!(
                    "{name}_{}",
                    testdb::Project::of_checkout(root).checkout_hash()
                );
                kept_name(&scoped)?.to_owned()
            }
        };
        let mut url = url::Url::parse(&admin_url).context("parsing the test database URL")?;
        url.set_path(&name);
        let mut admin = PgConnection::connect(&admin_url)
            .await
            .context("connecting to the test Postgres (`cargo xtask testdb`)")?;
        sweep(&mut admin).await?;
        if let DatabaseChoice::Kept(_) = choice {
            drop_kept(&mut admin, &name).await?;
        }
        // Safe: a scratch name is `liberty_client_<pid>_<nanos>` and a kept
        // one passed `kept_name`: lowercase letters, digits and `_` only.
        sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&mut admin)
            .await
            .with_context(|| format!("creating database {name}"))?;
        admin
            .close()
            .await
            .context("closing the admin connection")?;
        Ok(Self {
            admin_url,
            name,
            url: url.to_string(),
            choice,
        })
    }

    /// Ends the run's use of the database: drops a scratch one, keeps a
    /// kept one.
    pub(crate) async fn finish(&self) -> anyhow::Result<()> {
        match self.choice {
            DatabaseChoice::Kept(_) => Ok(()),
            DatabaseChoice::Scratch => {
                let mut admin = PgConnection::connect(&self.admin_url)
                    .await
                    .context("connecting to the test Postgres to drop the run's database")?;
                drop_database(&mut admin, &self.name).await?;
                admin.close().await.context("closing the admin connection")
            }
        }
    }
}

/// `name` when it is a plain identifier (`[a-z][a-z0-9_]*`) and no
/// scratch database's name.
fn kept_name(name: &str) -> anyhow::Result<&str> {
    let plain = name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    anyhow::ensure!(
        plain && !name.starts_with(PREFIX),
        "`{name}` cannot be a kept database: use [a-z][a-z0-9_]*, not starting with {PREFIX}"
    );
    Ok(name)
}

/// Drops the kept database `name` so the run starts empty.
async fn drop_kept(admin: &mut PgConnection, name: &str) -> anyhow::Result<()> {
    kept_name(name)?;
    // Safe: `kept_name` checked the name is `[a-z][a-z0-9_]*`.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(admin)
    .await
    .with_context(|| format!("dropping database {name} to start the run empty"))?;
    Ok(())
}

/// Drops every scratch database whose process no longer runs.
async fn sweep(admin: &mut PgConnection) -> anyhow::Result<()> {
    let names: Vec<(String,)> =
        sqlx::query_as("SELECT datname FROM pg_database WHERE starts_with(datname, $1)")
            .bind(PREFIX)
            .fetch_all(&mut *admin)
            .await
            .context("listing earlier run databases")?;
    let table = ProcessTable::all();
    for (name,) in names {
        // A name this module did not make is left alone.
        if let Some(maker) = maker(&name)
            && !maker.runs(table.find(maker.pid))
        {
            drop_database(admin, &name).await?;
        }
    }
    Ok(())
}

/// The run that made a scratch database: its pid, and when it made the
/// database (Unix nanoseconds).
#[derive(Debug, PartialEq, Eq)]
struct Maker {
    pid: u32,
    created: u128,
}

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// How far a process start time may lie after the database's creation
/// second and still be its maker: the two come from different clock reads
/// (the OS rounds a start time to whole seconds, and the clock may step), so
/// without slack a live run could lose its database to a `WITH (FORCE)` drop.
const CLOCK_SLACK_SECONDS: u128 = 2;

impl Maker {
    /// Whether the maker still runs, given what the process table says of
    /// its pid: a process that started after the database was made is
    /// another one that got the pid (beyond [`CLOCK_SLACK_SECONDS`]). A start
    /// the system hides counts as the maker (a concurrent run's database is
    /// never dropped).
    fn runs(&self, running: Option<Running>) -> bool {
        running.is_some_and(|running| {
            running.started.is_none_or(|started| {
                u128::from(started) <= self.created / NANOS_PER_SECOND + CLOCK_SLACK_SECONDS
            })
        })
    }
}

/// The maker in `liberty_client_<pid>_<nanos>`, if `name` has that form.
fn maker(name: &str) -> Option<Maker> {
    let (pid, nanos) = name.strip_prefix(PREFIX)?.split_once('_')?;
    nanos.bytes().all(|b| b.is_ascii_digit()).then_some(())?;
    Some(Maker {
        pid: pid.parse().ok()?,
        created: nanos.parse().ok()?,
    })
}

async fn drop_database(admin: &mut PgConnection, name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        maker(name).is_some(),
        "refusing to drop `{name}`: not a run database"
    );
    // Safe: `maker` checked the name is `liberty_client_<digits>_<digits>`.
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DROP DATABASE IF EXISTS {name} WITH (FORCE)"
    )))
    .execute(admin)
    .await
    .with_context(|| format!("dropping database {name}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Maker, kept_name, maker};
    use crate::process::Running;

    #[test]
    fn only_run_database_names_have_a_maker() {
        assert_eq!(
            maker("liberty_client_123_456"),
            Some(Maker {
                pid: 123,
                created: 456
            })
        );
        for other in [
            "liberty_client_x_1",
            "liberty_client_1_x",
            "liberty_client_1",
            "liberty_test",
            "liberty_client_1_2; DROP",
        ] {
            assert_eq!(maker(other), None, "{other}");
        }
    }

    /// A pid the system gave to a process started after the database was
    /// made is not the maker: the database is swept.
    #[test]
    fn a_reused_pid_is_not_the_maker() {
        let maker = Maker {
            pid: 7,
            created: 1_000 * 1_000_000_000 + 5,
        };
        let running = |started| Some(Running { started });
        assert!(maker.runs(running(Some(999))));
        assert!(maker.runs(running(Some(1_000))));
        assert!(maker.runs(running(None)));
        assert!(!maker.runs(running(Some(1_003))));
        assert!(!maker.runs(None));
    }

    /// The process start time and the database name come from two clock
    /// reads (seconds, rounded by the OS; nanoseconds): a start a moment
    /// after the creation second is the maker, not a reused pid.
    #[test]
    fn a_start_within_the_clock_slack_is_the_maker() {
        let maker = Maker {
            pid: 7,
            created: 1_000 * 1_000_000_000 + 5,
        };
        let running = |started| Some(Running { started });
        assert!(maker.runs(running(Some(1_001))));
        assert!(maker.runs(running(Some(1_002))));
    }

    #[test]
    fn kept_names_are_plain_identifiers() {
        assert!(kept_name("liberty_e2e").is_ok());
        for other in ["", "1db", "Db", "a-b", "a;DROP", "liberty_client_1_2"] {
            assert!(kept_name(other).is_err(), "{other}");
        }
    }
}
