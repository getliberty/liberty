//! How many cases an in-process suite runs at once (`verify --jobs`).

use std::fmt;
use std::num::NonZeroUsize;
use std::str::FromStr;

use anyhow::Context as _;

/// The number of worker threads a suite runs its cases on; at least one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Jobs(NonZeroUsize);

impl Jobs {
    pub const fn new(jobs: NonZeroUsize) -> Self {
        Self(jobs)
    }

    /// One worker per core the OS gives this process
    /// ([`std::thread::available_parallelism`]).
    pub fn available() -> anyhow::Result<Self> {
        std::thread::available_parallelism()
            .map(Self)
            .context("the number of available cores is unknown; pass `--jobs <n>`")
    }

    pub const fn get(self) -> usize {
        self.0.get()
    }
}

impl FromStr for Jobs {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<NonZeroUsize>()
            .map(Self)
            .map_err(|error| format!("`{text}` is not a job count of at least 1: {error}"))
    }
}

impl fmt::Display for Jobs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
