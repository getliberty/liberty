//! Streaming SHA-1 + SHA-256: one pass, the byte count, and the cap.

use liberty_assets::{ContentHasher, TooLarge, WireHasher};
use proptest::prelude::*;
use sha1::Digest as _;

/// The digests of `bytes` straight from the reference hashers.
fn reference(bytes: &[u8]) -> (String, String) {
    (
        hex::encode(sha1::Sha1::digest(bytes)),
        hex::encode(sha2::Sha256::digest(bytes)),
    )
}

#[test]
fn hashing_one_pass_matches_reference_digests() {
    // FIPS 180 "abc" vectors.
    let mut hasher = ContentHasher::new(u64::MAX);
    hasher.update(b"ab").expect("under the cap");
    hasher.update(b"c").expect("under the cap");
    let digests = hasher.finish();
    assert_eq!(
        digests.sha1.to_string(),
        "a9993e364706816aba3e25717850c26c9cd0d89d"
    );
    assert_eq!(
        digests.sha256.to_string(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(digests.size, 3);
}

#[test]
fn empty_input_has_the_empty_digests() {
    let digests = ContentHasher::new(0).finish();
    assert_eq!(
        (digests.sha1.to_string(), digests.sha256.to_string()),
        reference(b"")
    );
    assert_eq!(digests.size, 0);
}

#[test]
fn hasher_stops_at_cap_plus_one_byte() {
    let mut hasher = ContentHasher::new(10);
    hasher.update(&[7; 4]).expect("4 of 10");
    hasher.update(&[7; 6]).expect("exactly the cap is allowed");
    assert_eq!(hasher.update(&[7]), Err(TooLarge { limit: 10 }));

    // One chunk that crosses the cap is refused as a whole.
    let mut hasher = ContentHasher::new(10);
    assert_eq!(hasher.update(&[7; 11]), Err(TooLarge { limit: 10 }));
}

#[test]
fn a_chunk_after_too_large_is_still_refused() {
    let mut hasher = ContentHasher::new(1);
    assert_eq!(hasher.update(&[1, 2]), Err(TooLarge { limit: 1 }));
    assert_eq!(hasher.update(&[]), Err(TooLarge { limit: 1 }));
}

#[test]
fn export_digest_keeps_only_accepted_bytes_across_strides() {
    let bytes = vec![37; 65537];
    let limit = bytes.len() as u64;
    let mut wire = WireHasher::new(limit);
    wire.update(&bytes).expect("exactly the cap");
    assert_eq!(wire.update(&[1]), Err(TooLarge { limit }));
    assert_eq!(wire.update(&[]), Err(TooLarge { limit }));
    assert_eq!(wire.finish().to_string(), reference(&bytes).0);
}

proptest! {
    /// However the stream is cut into chunks, the digests are the reference's.
    #[test]
    fn chunking_never_changes_the_digests(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
        cuts in proptest::collection::vec(any::<prop::sample::Index>(), 0..8),
    ) {
        let mut cuts: Vec<usize> = cuts.iter().map(|cut| cut.index(bytes.len() + 1)).collect();
        cuts.sort_unstable();
        let mut hasher = ContentHasher::new(bytes.len() as u64);
        let mut wire = WireHasher::new(bytes.len() as u64);
        let mut start = 0;
        for cut in cuts.into_iter().chain([bytes.len()]) {
            hasher.update(&bytes[start..cut]).expect("never over the cap");
            wire.update(&bytes[start..cut]).expect("never over the cap");
            start = cut;
        }
        let digests = hasher.finish();
        prop_assert_eq!(wire.finish(), digests.sha1);
        prop_assert_eq!((digests.sha1.to_string(), digests.sha256.to_string()), reference(&bytes));
        prop_assert_eq!(digests.size, bytes.len() as u64);
    }
}
