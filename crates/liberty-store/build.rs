//! Stable `SQLx` tracks embedded SQL files individually. Watching their
//! directory also catches migrations added after the previous build.

use std::io::{self, Write as _};

fn main() -> io::Result<()> {
    writeln!(io::stdout(), "cargo::rerun-if-changed=migrations")
}
