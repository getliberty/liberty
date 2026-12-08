//! History read bounds tests:
//! - `statements`: round trips for empty and filtered transaction pages.
//! - `queries`: EB1 tuple-count gate (`events_page_reads_o_limit_rows`) and
//!   HB3 `time=` probe plan gate (`time_probe_reads_o_log_n_rows`).
//! - `props`: EB1 pagination parity property test
//!   (`events_pages_equal_the_whole_derivation`).

mod props;
mod queries;
mod statements;
