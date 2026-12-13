//! [`RetentionFlags`]: how long `liberty serve` keeps audit rows
//! (`LIBERTY_AUDIT_RETENTION_DAYS`, flattened into
//! [`ServeConfig`](super::ServeConfig)). Unset, the default, keeps every
//! row: deleting audit rows cannot be undone, so pruning is opt-in. Set,
//! the daily audit prune worker deletes older rows (`background`); clap
//! refuses a value below `ManagementLimits::MIN_AUDIT_RETENTION_DAYS`
//! (owner decisions `2026-12-18-org-roles-bootstrap-audit-prune` and
//! `2026-12-18-owner-decisions-resolved` F1). Human review: data deletion.

use clap::Args;
use liberty_core::ManagementLimits;

/// The audit retention flag of `liberty serve`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct RetentionFlags {
    /// Days of audit rows to keep (at least 90), counted back from today
    /// (UTC); once a day the server deletes older rows, as `liberty audit
    /// prune` does. Unset (the default): every audit row is kept.
    #[arg(
        long,
        env = "LIBERTY_AUDIT_RETENTION_DAYS",
        value_parser = clap::value_parser!(u16)
            .range(i64::from(ManagementLimits::MIN_AUDIT_RETENTION_DAYS)..)
    )]
    pub(crate) audit_retention_days: Option<u16>,
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Debug, Parser)]
    struct Cli {
        #[command(flatten)]
        retention: RetentionFlags,
    }

    fn parse(args: &[&str]) -> Result<Option<u16>, clap::Error> {
        let args = std::iter::once("liberty").chain(args.iter().copied());
        Cli::try_parse_from(args).map(|cli| cli.retention.audit_retention_days)
    }

    #[test]
    fn retention_is_opt_in_and_never_below_the_floor() {
        assert_eq!(parse(&[]).unwrap(), None, "unset keeps every row");
        assert_eq!(
            parse(&["--audit-retention-days", "365"]).unwrap(),
            Some(365)
        );
        let floor = ManagementLimits::MIN_AUDIT_RETENTION_DAYS.to_string();
        assert_eq!(
            parse(&["--audit-retention-days", &floor]).unwrap(),
            Some(90)
        );
        let error = parse(&["--audit-retention-days", "89"])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("--audit-retention-days") && error.contains("89 is not in 90.."),
            "{error}"
        );
    }
}
