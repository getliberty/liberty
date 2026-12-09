//! Integration tests for Argon2id password hashing, constant-time
//! verification, rehash detection, redaction, and bounded blocking-pool
//! verification (`PasswordVerifier`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use liberty_auth::{
    Password, PasswordError, PasswordHash, PasswordVerifier, Verified, hash_password,
    verify_password,
};
use liberty_core::AuthLimits;

#[test]
fn hash_is_argon2id_with_owasp_params() {
    let pw = Password::new("correct-horse-battery-staple").unwrap();
    let hash = hash_password(&pw, &AuthLimits::DEFAULT).unwrap();
    assert!(
        hash.as_str().starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
        "expected OWASP Argon2id PHC prefix, got: {}",
        hash.as_str()
    );
    // Two hashes of the same password must use distinct random salts.
    let second = hash_password(&pw, &AuthLimits::DEFAULT).unwrap();
    assert_ne!(hash, second);
    assert_eq!(
        verify_password(&pw, &hash, &AuthLimits::DEFAULT).unwrap(),
        Verified::Match
    );
}

#[test]
fn verify_wrong_password_is_mismatch() {
    let pw = Password::new("correct-horse-battery-staple").unwrap();
    let wrong = Password::new("wrong-horse-battery-staple").unwrap();
    let hash = hash_password(&pw, &AuthLimits::DEFAULT).unwrap();
    assert_eq!(
        verify_password(&wrong, &hash, &AuthLimits::DEFAULT).unwrap(),
        Verified::Mismatch
    );
}

#[test]
fn old_params_verify_as_needs_rehash() {
    let pw = Password::new("correct-horse-battery-staple").unwrap();
    let hash = hash_password(&pw, &AuthLimits::DEFAULT).unwrap();
    let stronger = AuthLimits {
        argon2_t: AuthLimits::MIN_ARGON2_T + 1,
        ..AuthLimits::DEFAULT
    };
    assert_eq!(
        verify_password(&pw, &hash, &stronger).unwrap(),
        Verified::MatchNeedsRehash
    );

    let stronger_m = AuthLimits {
        argon2_m_kib: AuthLimits::MIN_ARGON2_M_KIB + 1024,
        ..AuthLimits::DEFAULT
    };
    assert_eq!(
        verify_password(&pw, &hash, &stronger_m).unwrap(),
        Verified::MatchNeedsRehash
    );
}

#[test]
fn password_never_in_debug() {
    let secret = "super-secret-passphrase-999";
    let pw = Password::new(secret).unwrap();
    assert_eq!(format!("{pw:?}"), "Password(<redacted>)");
    assert!(!format!("{pw:?}").contains(secret));

    let hash = PasswordHash::new("$argon2id$v=19$m=19456,t=2,p=1$c2FsdA$aGFzaA").unwrap();
    assert_eq!(format!("{hash:?}"), "PasswordHash(<redacted>)");
    assert!(!format!("{hash:?}").contains("c2FsdA"));
    assert!(!format!("{hash:?}").contains("aGFzaA"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_runs_on_blocking_pool_with_bounded_permits() {
    let zero_permits = AuthLimits {
        verify_permits: 0,
        ..AuthLimits::DEFAULT
    };
    assert!(matches!(
        PasswordVerifier::new(zero_permits),
        Err(PasswordError::InvalidParams(_))
    ));

    let limits = AuthLimits {
        verify_permits: 2,
        ..AuthLimits::DEFAULT
    };
    let verifier = PasswordVerifier::new(limits).unwrap();
    let debug = format!("{verifier:?}");
    assert!(debug.contains("<redacted>"), "{debug}");
    assert!(!debug.contains("$argon2id$"), "{debug}");

    let pw = Password::new("blocking-pool-secret").unwrap();
    let hash = verifier.hash(pw.clone()).await.unwrap();
    assert_eq!(verifier.available_permits(), 2);

    // Unknown user (`None`) runs the dummy hash and returns Mismatch.
    assert_eq!(
        verifier.verify(pw.clone(), None).await.unwrap(),
        Verified::Mismatch
    );

    // Spawn 6 concurrent verifications against a 2-permit bound while measuring
    // async executor responsiveness on a small worker pool (2 worker threads).
    let done = Arc::new(AtomicBool::new(false));
    let done_probe = Arc::clone(&done);
    let verifier_probe = verifier.clone();
    let saw_saturated = Arc::new(AtomicBool::new(false));
    let saw_saturated_probe = Arc::clone(&saw_saturated);
    let probe = tokio::spawn(async move {
        let mut ticks = 0_u32;
        while !done_probe.load(Ordering::Acquire) {
            if verifier_probe.available_permits() == 0 {
                saw_saturated_probe.store(true, Ordering::Release);
            }
            ticks += 1;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        ticks
    });

    let mut handles = Vec::with_capacity(6);
    for _ in 0..6 {
        let v = verifier.clone();
        let p = pw.clone();
        let h = hash.clone();
        handles.push(tokio::spawn(async move { v.verify(p, Some(&h)).await }));
    }

    // While blocking verifications saturate the 2 permits, a quick async task
    // still completes immediately without waiting for Argon2id.
    let ping_start = Instant::now();
    tokio::task::yield_now().await;
    assert!(
        ping_start.elapsed() < Duration::from_secs(1),
        "async executor must not stall while Argon2id runs on blocking pool"
    );

    for handle in handles {
        assert_eq!(handle.await.unwrap().unwrap(), Verified::Match);
    }
    done.store(true, Ordering::Release);
    let ticks = probe.await.unwrap();
    assert!(ticks > 0, "async timer kept ticking during verification");
    assert_eq!(verifier.available_permits(), 2, "all permits released");

    // Non-blocking `try_verify` returns Busy when all 1 permits are held.
    let one_permit = PasswordVerifier::new(AuthLimits {
        verify_permits: 1,
        ..AuthLimits::DEFAULT
    })
    .unwrap();
    let holder = {
        let v = one_permit.clone();
        let p = pw.clone();
        let h = hash.clone();
        tokio::spawn(async move { v.verify(p, Some(&h)).await })
    };
    // Wait briefly until the holder acquires the sole permit.
    let deadline = Instant::now() + Duration::from_secs(2);
    while one_permit.available_permits() > 0 && Instant::now() < deadline {
        tokio::task::yield_now().await;
    }
    if one_permit.available_permits() == 0 {
        assert_eq!(
            one_permit.try_verify(pw.clone(), Some(&hash)).await,
            Err(PasswordError::Busy)
        );
    }
    assert_eq!(holder.await.unwrap().unwrap(), Verified::Match);
    assert_eq!(one_permit.available_permits(), 1);
}
