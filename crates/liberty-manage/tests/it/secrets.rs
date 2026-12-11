//! Envelope encryption of stored secrets: `Sealed<T>`, its byte format, the
//! `KeyProvider` port and the `LocalKeyFile` adapter.

mod key_file;

use std::collections::HashSet;
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use liberty_groq::DateTime;
use liberty_manage::secrets::{Aad, DataKey, KeyError, LocalKeyFile, Rewrap, SealError, Sealed};
use liberty_manage::webhook::{Signer, WebhookSecret};
use proptest::prelude::*;
use zeroize::ZeroizeOnDrop;

const PLAINTEXT: &str = "whsec_the-signing-secret";
const KEY_1: [u8; 32] = [0x11; 32];
const KEY_2: [u8; 32] = [0x22; 32];
const TAG_LEN: usize = 16;
const NONCE_LEN: usize = 12;

fn secret() -> WebhookSecret {
    WebhookSecret::new(PLAINTEXT.to_owned()).unwrap()
}

/// The secret's observable behaviour: the signature it produces.
fn signature(secret: &WebhookSecret) -> String {
    let at = DateTime::from_millis(1_700_000_000_000).unwrap();
    let value = Signer::new(secret).sign(at, b"{}").unwrap();
    value.to_str().unwrap().to_owned()
}

fn hook_secret(row: &str) -> Aad {
    Aad::row("webhooks", row, "secret_sealed")
}

/// Writes a key file with `keys` (the last is the primary) and `mode`.
fn key_file(dir: &Path, keys: &[(&str, [u8; 32])], mode: u32) -> PathBuf {
    let names: Vec<&str> = keys.iter().map(|(id, _)| *id).collect();
    let path = dir.join(format!("keys-{}-{mode:o}", names.join("-")));
    let mut text = String::from("# Liberty key-encryption keys\n\n");
    for (id, key) in keys {
        writeln!(text, "{id} {}", STANDARD.encode(key)).unwrap();
    }
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn provider(dir: &Path, keys: &[(&str, [u8; 32])]) -> LocalKeyFile {
    LocalKeyFile::open(&key_file(dir, keys, 0o600)).unwrap()
}

fn sealed_bytes(keys: &LocalKeyFile, aad: &Aad) -> Vec<u8> {
    Sealed::seal(keys, &secret(), aad).unwrap().to_bytes()
}

fn open_bytes(keys: &LocalKeyFile, bytes: &[u8], aad: &Aad) -> Result<WebhookSecret, SealError> {
    Sealed::<WebhookSecret>::from_bytes(bytes)?.open(keys, aad)
}

#[test]
fn seal_open_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let aad = hook_secret("hook-1");
    let bytes = sealed_bytes(&keys, &aad);
    assert!(
        !bytes
            .windows(PLAINTEXT.len())
            .any(|w| w == PLAINTEXT.as_bytes())
    );
    let opened = open_bytes(&keys, &bytes, &aad).unwrap();
    assert_eq!(signature(&opened), signature(&secret()));
}

#[test]
fn ciphertext_bound_to_row() {
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let bytes = sealed_bytes(&keys, &hook_secret("hook-1"));
    for other in [
        hook_secret("hook-2"),
        Aad::row("webhooks", "hook-1", "headers_sealed"),
        Aad::row("robots", "hook-1", "secret_sealed"),
        // Length-prefixed parts: moving a byte between parts is another row.
        Aad::row("webhook", "shook-1", "secret_sealed"),
    ] {
        assert!(matches!(
            open_bytes(&keys, &bytes, &other),
            Err(SealError::Tampered)
        ));
    }
}

#[test]
fn ciphertext_bound_to_key_id() {
    // Two ids for the same key bytes: only the binding of the id refuses a
    // header whose id was swapped.
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1), ("k2", KEY_1)]);
    let aad = hook_secret("hook-1");
    let mut bytes = sealed_bytes(&keys, &aad);
    assert_eq!(&bytes[2..4], b"k2");
    bytes[3] = b'1';
    assert!(matches!(
        open_bytes(&keys, &bytes, &aad),
        Err(SealError::Tampered)
    ));
}

#[test]
fn tampered_ciphertext_fails_typed() {
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let aad = hook_secret("hook-1");
    let bytes = sealed_bytes(&keys, &aad);
    // Every byte after the header (wrapped key, nonce, ciphertext, tag).
    for at in 1 + 1 + "k1".len()..bytes.len() {
        let mut altered = bytes.clone();
        altered[at] ^= 0x01;
        let result = open_bytes(&keys, &altered, &aad);
        assert!(
            matches!(result, Err(SealError::Tampered | SealError::Truncated)),
            "byte {at}"
        );
    }
    let mut version = bytes.clone();
    version[0] = 2;
    assert!(matches!(
        open_bytes(&keys, &version, &aad),
        Err(SealError::UnsupportedVersion(2))
    ));
    for len in 0..bytes.len() {
        assert!(
            matches!(
                open_bytes(&keys, &bytes[..len], &aad),
                Err(SealError::Truncated | SealError::Tampered)
            ),
            "length {len}"
        );
    }
}

#[test]
fn rewrap_keeps_plaintext_and_changes_key_id() {
    let dir = tempfile::tempdir().unwrap();
    let aad = hook_secret("hook-1");
    let old = provider(dir.path(), &[("k1", KEY_1)]);
    let sealed = Sealed::seal(&old, &secret(), &aad).unwrap();
    assert_eq!(sealed.key_id().as_str(), "k1");

    let rotated = provider(dir.path(), &[("k1", KEY_1), ("k2", KEY_2)]);
    assert!(matches!(
        sealed.rewrap(&rotated, &hook_secret("hook-2")),
        Err(SealError::Tampered)
    ));
    let Rewrap::Rewrapped(rewrapped) = sealed.rewrap(&rotated, &aad).unwrap() else {
        panic!("a secret under k1 is rewrapped under k2");
    };
    assert_eq!(rewrapped.key_id().as_str(), "k2");
    // No data re-encryption: the nonce and ciphertext are kept byte for byte.
    let data = TAG_LEN + PLAINTEXT.len() + NONCE_LEN;
    let (old_bytes, new_bytes) = (sealed.to_bytes(), rewrapped.to_bytes());
    assert_eq!(
        old_bytes[old_bytes.len() - data..],
        new_bytes[new_bytes.len() - data..]
    );

    let only_new = provider(dir.path(), &[("k2", KEY_2)]);
    let opened = rewrapped.open(&only_new, &aad).unwrap();
    assert_eq!(signature(&opened), signature(&secret()));
    assert!(matches!(
        sealed.open(&only_new, &aad),
        Err(SealError::Key(KeyError::UnknownKey(id))) if id.as_str() == "k1"
    ));
}

#[test]
fn rewrap_under_the_primary_is_a_no_op() {
    let dir = tempfile::tempdir().unwrap();
    let aad = hook_secret("hook-1");
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let sealed = Sealed::seal(&keys, &secret(), &aad).unwrap();
    assert!(matches!(
        sealed.rewrap(&keys, &aad),
        Ok(Rewrap::AlreadyPrimary)
    ));
}

#[test]
fn sealed_never_in_debug_or_serde() {
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let sealed = Sealed::seal(&keys, &secret(), &hook_secret("hook-1")).unwrap();
    assert_eq!(format!("{sealed:?}"), r#"Sealed { key_id: "k1", .. }"#);
    assert_eq!(serde_json::to_string(&sealed).unwrap(), r#""[redacted]""#);
    assert_eq!(
        format!("{keys:?}"),
        r#"LocalKeyFile { key_ids: ["k1"], .. }"#
    );
}

#[test]
fn keys_zeroized_on_drop() {
    // `LocalKeyFile` derives `ZeroizeOnDrop`, which compiles only while each
    // key's `Aes256Gcm` wipes itself (aes-gcm's `zeroize` feature).
    fn wiped_on_drop<T: ZeroizeOnDrop>() {}
    wiped_on_drop::<DataKey>();
    wiped_on_drop::<LocalKeyFile>();
}

#[test]
fn nonce_never_reused_in_10k_seals() {
    let dir = tempfile::tempdir().unwrap();
    let keys = provider(dir.path(), &[("k1", KEY_1)]);
    let aad = hook_secret("hook-1");
    let mut data_nonces = HashSet::new();
    let mut wrap_nonces = HashSet::new();
    let wrap_at = 1 + 1 + "k1".len() + 2;
    for _ in 0..10_000 {
        let bytes = sealed_bytes(&keys, &aad);
        let data_at = bytes.len() - TAG_LEN - PLAINTEXT.len() - NONCE_LEN;
        assert!(data_nonces.insert(bytes[data_at..data_at + NONCE_LEN].to_vec()));
        assert!(wrap_nonces.insert(bytes[wrap_at..wrap_at + NONCE_LEN].to_vec()));
    }
}

proptest! {
    #[test]
    fn from_bytes_never_panics_and_round_trips(
        bytes in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..200),
            // Mostly well-formed: version 1, a short id, a 60-byte wrapped key.
            proptest::collection::vec(any::<u8>(), 0..120).prop_map(|tail| {
                let mut bytes = vec![1, 2, b'k', b'1', 0, 60];
                bytes.extend(tail);
                bytes
            }),
        ]
    ) {
        if let Ok(sealed) = Sealed::<WebhookSecret>::from_bytes(&bytes) {
            prop_assert_eq!(sealed.to_bytes(), bytes);
        }
    }
}
