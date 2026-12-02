//! Command-line entry point for `cargo xtask`: parses [`xtask::cli::Cli`]
//! and runs it.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented
)]

use clap::Parser as _;

fn main() -> anyhow::Result<()> {
    xtask::cli::Cli::parse().run()
}
