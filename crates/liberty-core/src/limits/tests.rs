//! The defaults hold together: the const default, parallelism, the
//! query memory split and the staging age floor.

use std::num::NonZeroUsize;
use std::time::Duration;

use super::{
    DatabaseLimits, EvaluationMemory, GcGrace, GcGraceError, Limits, Parallelism, QueryMemory,
};

#[test]
fn default_is_the_const_default() {
    assert_eq!(Limits::default(), Limits::DEFAULT);
}

/// Each client's part of the default request text pool holds the
/// largest default body once parsed: no default body is always refused.
#[test]
fn the_default_text_pool_admits_the_largest_default_body() {
    let largest = Limits::DEFAULT.request.largest_body_bytes();
    assert_eq!(largest, 10 << 20);
    let http = Limits::DEFAULT.http;
    let text = Limits::DEFAULT.largest_request_text();
    assert_eq!(text, largest + 8192 + 4096 * 100);
    assert!(http.body_memory_per_client >= super::HttpLimits::body_memory_for(text));
    assert!(http.body_memory_per_client <= http.body_memory);
    assert_eq!(
        super::HttpLimits::body_memory_for(10),
        10 * super::HttpLimits::PARSED_BYTES_PER_TEXT_BYTE
    );
    assert_eq!(super::HttpLimits::body_memory_for(usize::MAX), usize::MAX);
}

/// A client's part is an eighth of a large pool, one largest request of
/// a smaller one, and never more than the pool.
#[test]
fn a_client_holds_an_eighth_or_one_largest_request() {
    use super::HttpLimits;
    let one = HttpLimits::body_memory_for(100);
    assert_eq!(HttpLimits::body_share(64 * one, 100), 8 * one);
    assert_eq!(HttpLimits::body_share(2 * one, 100), one);
    assert_eq!(HttpLimits::body_share(one / 2, 100), one / 2);
    assert_eq!(HttpLimits::body_share(usize::MAX, usize::MAX), usize::MAX);
}

#[test]
fn parallelism_scales_with_cores() {
    use std::num::{NonZeroU32, NonZeroUsize};

    let cores = NonZeroUsize::new(8).unwrap();
    let n = |n| NonZeroU32::new(n).unwrap();
    assert_eq!(Parallelism::PerCore(n(4)).resolve(cores).get(), 32);
    assert_eq!(Parallelism::Fixed(n(3)).resolve(cores).get(), 3);
    assert_eq!(
        Parallelism::PerCore(n(u32::MAX))
            .resolve(NonZeroUsize::MAX)
            .get(),
        usize::MAX
    );
    let assets = Limits::DEFAULT.assets;
    assert_eq!(assets.compute_permits.resolve(cores).get(), 8);
    assert_eq!(assets.compute_queue.resolve(cores).get(), 32);
}

/// SEC-1: every slot's evaluation memory, its serialised output included,
/// summed over all slots stays within the query memory, from a small
/// configured budget to a large host.
#[test]
fn all_slots_together_stay_within_the_query_memory() {
    for memory in [1 << 20, 2 << 30, 256 << 30] {
        for slots in [1, 28, 64, 1000] {
            let slots = NonZeroUsize::new(slots).unwrap();
            let each = QueryMemory::new(memory).per_evaluation(slots);
            assert!(
                each.total() * slots.get() as u64 <= memory,
                "{each:?} × {slots}"
            );
            assert!(each.total() <= EvaluationMemory::CAP);
            assert!(each.cache > 0, "{memory} over {slots} leaves every share");
        }
    }
}

#[test]
fn a_lone_evaluation_keeps_the_fixed_ceilings() {
    let each = EvaluationMemory::DEFAULT;
    assert_eq!((each.output, each.scan), (128 << 20, 128 << 20));
    assert_eq!(Limits::DEFAULT.query.memory, each);
}

#[test]
fn gc_grace_has_a_floor_of_one_day() {
    let day = Duration::from_hours(24);
    assert_eq!(GcGrace::new(day).map(GcGrace::get), Ok(day));
    let hour = Duration::from_hours(1);
    assert_eq!(GcGrace::new(hour), Err(GcGraceError::TooShort(hour)));
    let long = GcGrace::MAX + Duration::from_secs(1);
    assert_eq!(GcGrace::new(long), Err(GcGraceError::TooLong(long)));
    let default = Limits::DEFAULT.assets.gc_grace;
    assert_eq!(GcGrace::new(default.get()), Ok(default));
}

#[test]
fn the_staging_age_has_a_floor() {
    use super::{StagingAgeTooShort, StagingMaxAge};

    let floor = StagingMaxAge::MIN;
    assert_eq!(StagingMaxAge::new(floor).map(StagingMaxAge::get), Ok(floor));
    let short = floor
        .checked_sub(Duration::from_nanos(1))
        .expect("the floor is above zero");
    assert_eq!(StagingMaxAge::new(short), Err(StagingAgeTooShort(short)));
    assert!(Limits::DEFAULT.assets.staging_max_age.get() > floor);
}

#[test]
fn staging_max_age_exceeds_the_longest_upload() {
    use super::{StagingAgeBelowUploads, StagingMaxAge};

    assert_eq!(Limits::DEFAULT.check_staging_age(), Ok(()));
    // 2 GiB at 8 s/MiB is 16384 s plus the 15 s base.
    assert_eq!(
        Limits::DEFAULT.longest_upload(),
        Some(Duration::from_secs(16_384 + 15))
    );
    let mut limits = Limits::DEFAULT;
    limits.assets.staging_max_age = StagingMaxAge::new(Duration::from_hours(4)).expect("age");
    let needed = Duration::from_secs(16_384 + 15 + 2 * 60 + 5 * 60);
    assert_eq!(
        limits.check_staging_age(),
        Err(StagingAgeBelowUploads {
            age: Duration::from_hours(4),
            needed: Some(needed),
        })
    );
    limits.assets.max_file_upload_bytes = u64::MAX;
    assert!(
        limits.check_staging_age().is_err(),
        "an unbounded upload never fits"
    );
}

#[test]
fn upload_memory_must_hold_one_largest_image() {
    use super::{AssetLimits, UploadMemoryBelowImageCap};

    assert_eq!(AssetLimits::DEFAULT.check_upload_memory(), Ok(()));
    let limits = AssetLimits {
        upload_memory_bytes: 10 << 20,
        max_image_upload_bytes: 20 << 20,
        ..AssetLimits::DEFAULT
    };
    let error = limits.check_upload_memory().unwrap_err();
    assert_eq!(
        error,
        UploadMemoryBelowImageCap {
            upload_memory_bytes: 10 << 20,
            max_image_upload_bytes: 20 << 20,
        }
    );
    let message = error.to_string();
    assert!(message.contains("upload_memory_bytes") && message.contains("max_image_upload_bytes"));
}

#[test]
fn telemetry_export_ends_before_its_shutdown_deadline() {
    let telemetry = Limits::DEFAULT.telemetry;
    assert!(telemetry.export_timeout < telemetry.shutdown_deadline);
    assert!(telemetry.export_timeout < telemetry.export_interval);
}

#[test]
fn mcp_request_holds_the_largest_spec() {
    use super::{McpLimits, McpRequestBelowSpec};

    assert_eq!(Limits::DEFAULT.check_mcp_request(), Ok(()));
    let mut limits = Limits::DEFAULT;
    limits.graphql.max_spec_bytes *= 2;
    let needed = limits.graphql.max_spec_bytes + McpLimits::ENVELOPE_BYTES;
    let error = limits.check_mcp_request().unwrap_err();
    assert_eq!(
        error,
        McpRequestBelowSpec {
            max_request_bytes: Limits::DEFAULT.mcp.max_request_bytes,
            needed,
        }
    );
    assert!(error.to_string().contains("max_request_bytes"));
    limits.mcp.max_request_bytes = needed;
    assert_eq!(limits.check_mcp_request(), Ok(()));
    limits.graphql.max_spec_bytes = usize::MAX;
    assert!(limits.check_mcp_request().is_err(), "no request holds that");
}

#[test]
fn limits_m5_groups_have_defaults() {
    let history = Limits::DEFAULT.history;
    assert_eq!(history, super::HistoryLimits::DEFAULT);
    assert!(history.maintenance_period > Duration::ZERO);
    assert_eq!(history.snapshot_every, std::num::NonZeroU32::new(200));

    let releases = Limits::DEFAULT.releases;
    assert_eq!(releases, super::ReleaseLimits::DEFAULT);
    assert_eq!(releases.max_releases_per_dataset, None);
    assert_eq!(releases.max_versions_per_release, 10_000);
    assert_eq!(releases.scheduler_period, Duration::from_secs(1));
    assert_eq!(releases.claim_ttl, Duration::from_secs(60));
    assert_eq!(releases.max_attempts, 5);
    assert_eq!(releases.claim_batch_limit, 32);
}

/// One pause policy before a commit re-reads (mutations, actions and
/// release publishes): uniform in 0..=20 ms, the same every retry.
#[test]
fn a_commit_retry_pauses_up_to_20_ms_at_random() {
    let pause = Limits::DEFAULT.write.commit_retry_pause;
    let ms = Duration::from_millis(20);
    let mut top = pause.retry_with(|span: Duration| span);
    assert_eq!([top.next_delay(), top.next_delay()], [ms, ms]);
    let mut bottom = pause.retry_with(|_| Duration::ZERO);
    assert_eq!(bottom.next_delay(), Duration::ZERO);
}

#[test]
fn limits_auth_has_defaults() {
    let auth = Limits::DEFAULT.auth;
    assert_eq!(auth, super::AuthLimits::DEFAULT);
    assert_eq!(auth.token_cache_ttl, Duration::from_secs(5));
    assert_eq!(auth.token_cache_entries, 10_000);
    assert_eq!(auth.token_cache_misses, 10_000);
    assert_eq!(auth.token_lookups, 8);
    assert_eq!(auth.credential_waiters, 32);
    assert_eq!(auth.access_revalidate, Duration::from_millis(500));
    assert_eq!(auth.access_pass_budget, Duration::from_secs(1));
    assert_eq!(auth.access_projects, 20_000);
    assert_eq!(auth.last_used_flush, Duration::from_mins(1));
    assert_eq!(auth.argon2_m_kib, 19_456);
    assert_eq!(auth.argon2_t, 2);
    assert_eq!(auth.argon2_p, 1);
    assert_eq!(auth.verify_permits, 4);
    assert_eq!(auth.session_ttl, Duration::from_hours(24 * 30));
    assert_eq!(auth.sid_ttl, Duration::from_secs(60));
    assert_eq!(auth.failed_auth_per_minute_per_address, 30);
    assert_eq!(auth.failed_login_per_hour_per_account, 20);
    assert_eq!(auth.max_keys_per_user, 1_000);
    assert_eq!(auth.max_datasets_per_project, 100);
}

/// The import defaults hold together: a chunk's `txn_log` field stays far
/// below PostgreSQL's 1 GiB, one document fits a chunk, and the entry cap
/// never refuses an asset the upload limit admits.
#[test]
fn import_defaults_hold_together() {
    let Limits { import, assets, .. } = Limits::DEFAULT;
    assert!(import.chunk_bytes * 8 <= 1 << 30, "{import:?}");
    assert!(import.max_document_bytes <= import.chunk_bytes);
    assert!(import.max_entry_bytes >= assets.max_file_upload_bytes);
    let cores = NonZeroUsize::new(8).unwrap();
    assert_eq!(import.asset_concurrency.resolve(cores).get(), 16);
}

/// Every database bound outlasts the request it serves: the API state
/// refuses an idle-in-transaction timeout within the request timeout.
#[test]
fn the_idle_in_transaction_timeout_outlasts_a_request() {
    let request = Limits::DEFAULT.http.request_timeout;
    for limits in [DatabaseLimits::DEFAULT, DatabaseLimits::TEST] {
        assert!(limits.idle_in_transaction_timeout > request, "{limits:?}");
        assert!(limits.statement_timeout < limits.idle_in_transaction_timeout);
    }
    assert_eq!(Limits::DEFAULT.database, DatabaseLimits::DEFAULT);
}
