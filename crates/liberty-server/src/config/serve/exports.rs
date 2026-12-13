//! [`ExportFlags`]: how many `/data/export` streams run at once and how
//! long one export's snapshot may live (`serve`'s flags, flattened into
//! [`ServeConfig`](super::ServeConfig)). Each defaults to
//! `Limits::DEFAULT`, the one home of the values. Whether the export slots
//! fit the pool is checked at startup (`admission::export_limit`).

use std::time::Duration;

use clap::Args;
use liberty_core::RequestLimits;

/// The export flags of `liberty serve`.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct ExportFlags {
    /// Exports streaming at once; each holds one database connection from
    /// its first page to its last, carved out of the pool beside the query
    /// slots and the reserve (at most a quarter of what the reserve
    /// leaves), so exports never take GROQ's connections. More are refused
    /// with a 503. By default the server reduces the export limit to
    /// fit the pool. An explicit limit must fit. Set zero to disable exports.
    #[arg(long, env = "LIBERTY_MAX_CONCURRENT_EXPORTS")]
    pub(crate) max_concurrent_exports: Option<usize>,
    /// Exports one client address may stream at once (IPv6 by its /64);
    /// more are refused with a 503 before any body. At least 1 when exports
    /// are enabled, and at most `--max-concurrent-exports`.
    #[arg(
        long,
        env = "LIBERTY_MAX_EXPORTS_PER_PEER",
        default_value_t = super::DEFAULT.max_exports_per_peer
    )]
    pub(crate) max_exports_per_peer: usize,
    /// Longest an export's snapshot lives, in ms; an export still
    /// streaming then ends with the export error line (clients resume in
    /// cursor mode). Unset (the default, as hosted): no limit, the reader's
    /// rate floor and idle timeout bound it
    /// ([`RequestLimits::export_max_snapshot`]).
    #[arg(long, env = "LIBERTY_EXPORT_MAX_SNAPSHOT_MS")]
    pub(crate) export_max_snapshot_ms: Option<u64>,
}

impl ExportFlags {
    /// `limits` with the snapshot lifetime applied.
    pub(crate) fn request(&self, limits: RequestLimits) -> RequestLimits {
        RequestLimits {
            export_max_snapshot: self
                .export_max_snapshot_ms
                .map(Duration::from_millis)
                .or(limits.export_max_snapshot),
            ..limits
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_api::GateKind;

    use super::super::tests::{parse, state};

    /// The export slots `args` start with, or the startup error.
    fn export_slots(args: &[&str]) -> Result<usize, String> {
        let state = state(&parse(args)).map_err(|error| error.to_string())?;
        let gates = state.admission_gates().snapshots();
        let export = gates.iter().find(|gate| gate.gate == GateKind::Export);
        Ok(export.expect("an export gate").capacity)
    }

    #[tokio::test]
    async fn only_the_default_export_limit_shrinks_to_fit_the_pool() {
        for (pool, slots) in [("4", 1), ("10", 2), ("17", 3), ("18", 4), ("64", 4)] {
            assert_eq!(export_slots(&["--db-max-connections", pool]), Ok(slots));
        }
        let explicit = [
            "--db-max-connections",
            "10",
            "--max-concurrent-exports",
            "4",
        ];
        assert!(export_slots(&explicit).is_err());
    }

    #[tokio::test]
    async fn a_pool_with_no_export_slot_refuses_to_start_unless_exports_are_off() {
        let error = export_slots(&["--db-max-connections", "3"]).unwrap_err();
        assert!(
            error.contains(
                "LIBERTY_DB_MAX_CONNECTIONS=3 leaves no export slot; raise it to ≥4 or set \
                 LIBERTY_MAX_CONCURRENT_EXPORTS=0"
            ),
            "{error}"
        );
        let off = ["--db-max-connections", "3", "--max-concurrent-exports", "0"];
        assert_eq!(export_slots(&off), Ok(0));
    }

    #[tokio::test]
    async fn more_exports_than_the_pool_gives_refuse_to_start_naming_the_most() {
        let pool_of_10 = |exports| {
            export_slots(&[
                "--db-max-connections",
                "10",
                "--max-concurrent-exports",
                exports,
            ])
        };
        let error = pool_of_10("3").unwrap_err();
        for part in [
            "LIBERTY_MAX_CONCURRENT_EXPORTS=3",
            "LIBERTY_DB_MAX_CONNECTIONS=10",
            "reserve of 2",
            "quarter of the other 8",
            "at most 2",
        ] {
            assert!(error.contains(part), "{part}: {error}");
        }
        assert_eq!(pool_of_10("2"), Ok(2));
        assert_eq!(export_slots(&[]), Ok(4));
    }

    #[tokio::test]
    async fn per_peer_export_cap_is_a_flag_validated_against_global_exports() {
        let default_state = state(&parse(&[])).unwrap();
        assert_eq!(default_state.limits().max_exports_per_peer, 1);

        let raised = state(&parse(&["--max-exports-per-peer", "2"])).unwrap();
        assert_eq!(raised.limits().max_exports_per_peer, 2);

        let zero_err = state(&parse(&["--max-exports-per-peer", "0"]))
            .unwrap_err()
            .to_string();
        assert!(
            zero_err.contains("LIBERTY_MAX_EXPORTS_PER_PEER") && zero_err.contains("at least 1"),
            "{zero_err}"
        );

        let above_default = state(&parse(&["--max-exports-per-peer", "5"]))
            .unwrap_err()
            .to_string();
        assert!(
            above_default.contains("LIBERTY_MAX_EXPORTS_PER_PEER")
                && above_default.contains("LIBERTY_MAX_CONCURRENT_EXPORTS"),
            "{above_default}"
        );

        // Pool of 10 allows 2 export slots, so a per-peer cap of 3 is refused.
        let above_pool = state(&parse(&[
            "--db-max-connections",
            "10",
            "--max-exports-per-peer",
            "3",
        ]))
        .unwrap_err()
        .to_string();
        assert!(
            above_pool.contains("LIBERTY_MAX_EXPORTS_PER_PEER")
                && above_pool.contains("LIBERTY_MAX_CONCURRENT_EXPORTS"),
            "{above_pool}"
        );
    }
}
