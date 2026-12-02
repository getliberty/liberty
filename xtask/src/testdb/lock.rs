//! The per-checkout lock that serialises starting the test server
//! ([`crate::lock::LockFile`]).

use std::io::Write as _;

use anyhow::Context as _;
use camino::Utf8Path;

use super::project::Project;
use crate::lock::{Held, Holder, LockFile, Report, UNNAMED, WaitPolicy, wait_for_any};
use crate::workspace;

/// An exclusive lock on `<target>/testdb/<project>.lock`, held until dropped;
/// says so on stderr, naming the holder, while it waits for another.
pub(super) fn acquire(root: &Utf8Path, project: &Project) -> anyhow::Result<Held> {
    let dir = workspace::metadata(root)?.target_directory.join("testdb");
    let lock = LockFile::new(dir.join(format!("{}.lock", project.name())));
    let policy = WaitPolicy::reporting(Report::Once);
    wait_for_any(&[lock], &Holder::this(root)?, policy, |waiting| {
        let by = match waiting.holders {
            [Some(holder)] => holder.to_string(),
            _ => UNNAMED.to_owned(),
        };
        writeln!(
            std::io::stderr(),
            "waiting for another run in this checkout to start the test database ({by})"
        )
        .context("writing to stderr")
    })
}
