//! Combining a primary operation's outcome with its cleanup or rollback
//! outcome: never drop either error, and always keep the work's error as the
//! primary cause when both fail.

use std::fmt;

/// Combines the outcome of `work` with the outcome of `cleanup`:
/// - both succeed: returns `work`'s value;
/// - only one fails: returns that error;
/// - both fail: returns `work`'s error with `"{what} also failed: {cleanup:#}"`
///   attached as context, so neither cause is lost.
pub(crate) fn finish<T>(
    work: anyhow::Result<T>,
    cleanup: anyhow::Result<()>,
    what: impl fmt::Display,
) -> anyhow::Result<T> {
    match (work, cleanup) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(cleanup)) => {
            Err(error.context(format!("{what} also failed: {cleanup:#}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::finish;

    #[test]
    fn keeps_the_works_error_and_preserves_cleanup_failures() {
        let failed = || -> anyhow::Result<()> { Err(anyhow::anyhow!("the work failed")) };
        let stuck = || -> anyhow::Result<()> { Err(anyhow::anyhow!("cleanup broke")) };

        assert_eq!(finish(Ok(7), Ok(()), "cleanup").unwrap(), 7);
        assert_eq!(
            format!("{:#}", finish(failed(), Ok(()), "cleanup").unwrap_err()),
            "the work failed"
        );
        assert_eq!(
            format!("{:#}", finish(Ok(()), stuck(), "cleanup").unwrap_err()),
            "cleanup broke"
        );
        let both = format!("{:#}", finish(failed(), stuck(), "stopping").unwrap_err());
        assert!(
            both.contains("the work failed")
                && both.contains("stopping also failed: cleanup broke"),
            "{both}"
        );
    }
}
