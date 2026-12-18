//! The reason of a case its upstream suite skipped at run time (Playwright
//! `test.skip`, `test.fixme`): one generated text, so the runner writes it,
//! `--bless` copies it into a `skip` entry, and tidy recognises an entry
//! that `--bless` turned from `fail` or `flaky` into such a skip.

/// How every upstream skip reason starts.
pub const UPSTREAM_SKIP_PREFIX: &str = "skipped upstream";

/// The reason of a case the upstream suite skipped, with its stated `why`.
pub fn upstream_skip_reason(why: Option<&str>) -> String {
    match why {
        Some(why) => format!("{UPSTREAM_SKIP_PREFIX}: {why}"),
        None => format!("{UPSTREAM_SKIP_PREFIX} (test.skip or test.fixme, no reason given)"),
    }
}

/// Whether `reason` is one [`upstream_skip_reason`] wrote.
pub fn is_upstream_skip(reason: &str) -> bool {
    reason.starts_with(UPSTREAM_SKIP_PREFIX)
}

#[cfg(test)]
mod tests {
    use super::{is_upstream_skip, upstream_skip_reason};

    #[test]
    fn generated_reasons_are_recognised_and_others_are_not() {
        assert!(is_upstream_skip(&upstream_skip_reason(Some("needs a GPU"))));
        assert!(is_upstream_skip(&upstream_skip_reason(None)));
        assert!(!is_upstream_skip("milestone: M2"));
        assert!(!is_upstream_skip("flaky on CI"));
    }
}
