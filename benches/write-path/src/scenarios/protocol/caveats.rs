//! What the decision document must say beside the verdicts: how the run
//! departs from WPD §12, and every threshold the harness chose where WPD
//! gives none. Printed after the decision, built from the constants and
//! `bench.toml` themselves (their one home), so the text cannot drift.

use super::gates::{BOUNDED_FACTOR, DRIFT_FACTOR, DRIFT_SLACK_MS, RECOVERY_SECS};
use crate::scenarios::pipeline::CAPACITY_ACHIEVED;
use crate::server::{BenchServer, Platform};

/// The caveats section for a run on `platform` (`None`: the dev server).
pub(crate) fn caveats(platform: Option<&Platform>, def: &BenchServer) -> String {
    let mut text = String::from("\n## Caveats for the decision document\n\n");
    let server = match platform {
        Some(Platform::Native(_)) => {
            "native PostgreSQL 18 on the host over a Unix socket, with the host's durable wal_sync_method (WPD §12 conditions 2 and 3 met)"
        }
        Some(Platform::Container(_)) => {
            "PostgreSQL 18 in a container over TCP (WPD §12 conditions 2 and 3 NOT met)"
        }
        None => "the shared dev server (not a certifying run)",
    };
    let f = &def.fsync;
    let lines = [
        format!("- Server: {server}."),
        "- API nodes run in one process with separate pools: A's forward is a channel, not an HTTP hop, so A is optimistic by one localhost round trip.".to_owned(),
        "- f99 is a proxy: 3 × the mean WAL fsync time of `pg_stat_io` over each step (WPD §12), not a measured 99th percentile.".to_owned(),
        format!(
            "- G7 'admitted p99 bounded' measures growth, not level: the last minute's ack p99 ≤ {BOUNDED_FACTOR} × the first minute's. Recovery: the backlog clears ≤ {RECOVERY_SECS} s after the overload ends."
        ),
        format!(
            "- G5c/G9 'no drift' (harness threshold): the last minute's G5 p99 ≤ {DRIFT_FACTOR} × the first minute's + {DRIFT_SLACK_MS} ms."
        ),
        format!(
            "- Capacity (B1 for D*, B8 for A; G7 runs at 2 ×): the highest swept rate whose median run achieved ≥ {:.0}% of the offer and shed nothing.",
            CAPACITY_ACHIEVED * 100.0
        ),
        format!(
            "- Storage gate (bench.toml [fsync]): the server's flush ≤ {} ms, refused as not durable below the {} ms sanity floor; a container's also ≤ {} × and ≥ {} × the host's durable flush (a native server's disk is the host's: no ratio); the end-of-run measurement within {} × the start's.",
            f.max_server_flush_ms, f.min_flush_ms, f.max_ratio_to_host, f.min_ratio_to_host, f.max_drift_ratio
        ),
    ];
    for line in lines {
        text.push_str(&line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::caveats;
    use crate::server::BenchServer;

    #[test]
    fn the_caveats_name_every_harness_threshold() -> anyhow::Result<()> {
        let text = caveats(None, &BenchServer::load()?);
        for needle in [
            "f99 is a proxy",
            "growth, not level",
            "no drift",
            "Capacity",
            "Storage gate",
            "one process",
        ] {
            assert!(text.contains(needle), "{needle} missing from {text}");
        }
        Ok(())
    }
}
