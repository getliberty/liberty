//! Progress lines on stderr (the benchmarks print their reports on stdout).

/// Prints `msg` on stderr.
#[expect(clippy::print_stderr, reason = "progress output of a benchmark binary")]
pub fn progress(msg: &str) {
    eprintln!("{msg}");
}
