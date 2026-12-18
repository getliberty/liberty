//! Tests that read another crate's files: edges `cargo metadata` cannot
//! show, so `verify --affected` adds them to the graph. A test that scans a
//! sibling crate's sources gets a row here, or it silently stops running
//! when only the sibling changes.

/// `reader`'s `test` reads files of `reads`: a change to `reads` affects
/// `reader`.
#[derive(Clone, Copy, Debug)]
pub(super) struct TestRead {
    pub(super) reader: &'static str,
    pub(super) reads: &'static str,
    /// The test file, relative to the workspace root.
    pub(super) test: &'static str,
}

/// The core test that every budget has one home scans the sources that
/// spend each group.
const LIMITS_HOME: &str = "crates/liberty-core/tests/it/limits_home.rs";

pub(super) const TEST_READS: &[TestRead] = &[
    TestRead {
        reader: "liberty-core",
        reads: "liberty-image",
        test: LIMITS_HOME,
    },
    TestRead {
        reader: "liberty-core",
        reads: "liberty-assets",
        test: LIMITS_HOME,
    },
    TestRead {
        reader: "liberty-core",
        reads: "liberty-import",
        test: LIMITS_HOME,
    },
    TestRead {
        reader: "liberty-core",
        reads: "liberty-store",
        test: LIMITS_HOME,
    },
];
