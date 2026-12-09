//! Integration tests for [`FailureThrottle`]: strict read-only `check`,
//! per-address and per-account GCRA failure counting, case-insensitive account
//! normalization, dual-key `check_both` / `record_failure_both`, and bounded
//! earliest-TAT eviction under distinct-key floods.

use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use liberty_auth::{ClientKey, FailureThrottle};
use liberty_core::AuthLimits;

#[test]
fn throttle_counts_failures_per_address_and_account() {
    let limits = AuthLimits {
        failed_auth_per_minute_per_address: 3,
        failed_login_per_hour_per_account: 2,
        token_cache_misses: 8,
        ..AuthLimits::DEFAULT
    };
    let throttle = FailureThrottle::new(&limits).unwrap();

    let ip_a = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    let ip_b = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
    let key_ip_a = ClientKey::Address(ip_a);
    let key_ip_b = ClientKey::Address(ip_b);
    let acct_a_mixed = ClientKey::Account("Alice@Example.test".to_owned());
    let acct_a_lower = ClientKey::Account("alice@example.test".to_owned());
    let acct_b = ClientKey::Account("bob@example.test".to_owned());

    // Strict separation: repeated read-only `check` / `check_both` calls NEVER consume quota.
    for _ in 0..100 {
        assert_eq!(throttle.check(&key_ip_a), Ok(()));
        assert_eq!(throttle.check(&acct_a_mixed), Ok(()));
        assert_eq!(throttle.check_both(ip_a, "Alice@Example.test"), Ok(()));
    }

    // Per-address quota = 3 failures/minute: first 3 failures consume burst,
    // then `check` blocks immediately before attempt #4 runs Argon2id.
    assert_eq!(throttle.record_failure(&key_ip_a), Ok(()));
    assert_eq!(throttle.check(&key_ip_a), Ok(()));
    assert_eq!(throttle.record_failure(&key_ip_a), Ok(()));
    assert_eq!(throttle.check(&key_ip_a), Ok(()));
    assert_eq!(throttle.record_failure(&key_ip_a), Ok(()));

    let blocked_check = throttle.check(&key_ip_a).unwrap_err();
    assert!(blocked_check.retry_after > Duration::ZERO);
    let blocked_record = throttle.record_failure(&key_ip_a).unwrap_err();
    assert!(blocked_record.retry_after > Duration::ZERO);

    // Other client addresses are unaffected.
    assert_eq!(throttle.check(&key_ip_b), Ok(()));
    assert_eq!(throttle.record_failure(&key_ip_b), Ok(()));

    // Per-account quota = 2 failures/hour, case-insensitively normalized.
    assert_eq!(throttle.record_failure(&acct_a_mixed), Ok(()));
    assert_eq!(throttle.check(&acct_a_lower), Ok(()));
    assert_eq!(throttle.record_failure(&acct_a_lower), Ok(()));

    let acct_blocked = throttle.check(&acct_a_mixed).unwrap_err();
    assert!(acct_blocked.retry_after > Duration::ZERO);
    let acct_record_blocked = throttle.record_failure(&acct_a_lower).unwrap_err();
    assert!(acct_record_blocked.retry_after > Duration::ZERO);

    // Dual-key `check_both` returns the larger retry_after (account: ~30 min vs address: ~20 s).
    let both = throttle.check_both(ip_a, "alice@example.test").unwrap_err();
    assert!(
        both.retry_after >= blocked_check.retry_after,
        "check_both must return max retry_after across address and account"
    );
    assert!(both.retry_after > Duration::from_secs(60));

    // Other accounts are unaffected.
    assert_eq!(throttle.check(&acct_b), Ok(()));
}

#[test]
fn flood_of_distinct_keys_stays_bounded_and_never_evicts_attacked_account() {
    let cap = 32;
    let limits = AuthLimits {
        failed_auth_per_minute_per_address: 2,
        failed_login_per_hour_per_account: 2,
        token_cache_misses: cap,
        ..AuthLimits::DEFAULT
    };
    let throttle = FailureThrottle::new(&limits).unwrap();

    let victim_ip = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 99));
    let victim_email = "victim@example.test";
    // Exhaust quota on the actively attacked account and IP (2 strikes -> high TAT).
    assert_eq!(
        throttle.record_failure_both(victim_ip, victim_email),
        Ok(())
    );
    assert_eq!(
        throttle.record_failure_both(victim_ip, victim_email),
        Ok(())
    );
    assert!(throttle.check_both(victim_ip, victim_email).is_err());

    // Flood > 3 * cap distinct random 1-strike IPs and accounts (including huge
    // hostile account strings).
    for i in 0..(cap * 3 + 10) {
        let spray_ip = IpAddr::V4(Ipv4Addr::new(
            10,
            u8::try_from((i >> 8) & 0xff).unwrap(),
            u8::try_from(i & 0xff).unwrap(),
            1,
        ));
        let spray_acct = format!("spray-{i}-{}@attacker.test", "x".repeat(256));
        assert_eq!(throttle.record_failure_both(spray_ip, &spray_acct), Ok(()));
    }

    let (addr_keys, acct_keys) = throttle.tracked_keys();
    assert!(
        addr_keys <= cap,
        "address store grew past cap: {addr_keys} > {cap}"
    );
    assert!(
        acct_keys <= cap,
        "account store grew past cap: {acct_keys} > {cap}"
    );

    // Earliest-TAT eviction drops 1-strike spray keys, NEVER the actively
    // attacked account or IP!
    assert!(
        throttle.check(&ClientKey::Address(victim_ip)).is_err(),
        "attacked IP must stay throttled through a spray flood"
    );
    assert!(
        throttle
            .check(&ClientKey::Account(victim_email.to_owned()))
            .is_err(),
        "attacked account must stay throttled through a spray flood"
    );
    throttle.retain_recent();
}
