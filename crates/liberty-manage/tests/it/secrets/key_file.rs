//! `LocalKeyFile`: which files it trusts and how it reads them.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use liberty_manage::secrets::{KeyError, LocalKeyFile, Rewrap, Sealed};

use super::{KEY_1, KEY_2, hook_secret, key_file, provider, secret, signature};

#[test]
fn key_file_refused_unless_0600() {
    let dir = tempfile::tempdir().unwrap();
    for mode in [0o644, 0o640, 0o604, 0o660, 0o606, 0o610, 0o601] {
        let path = key_file(dir.path(), &[("k1", KEY_1)], mode);
        let error = LocalKeyFile::open(&path).unwrap_err();
        assert!(
            matches!(error, KeyError::Exposed { mode: found, .. } if found == mode),
            "{mode:o}: {error}"
        );
        let message = error.to_string();
        assert!(
            message.contains("chmod 600") && message.contains("0400"),
            "{message}"
        );
    }
    for mode in [0o600, 0o400] {
        LocalKeyFile::open(&key_file(dir.path(), &[("k1", KEY_1)], mode)).unwrap();
    }
    let missing = LocalKeyFile::open(&dir.path().join("absent")).unwrap_err();
    assert!(matches!(missing, KeyError::Missing { .. }));
    assert!(
        missing.to_string().contains("liberty key init"),
        "{missing}"
    );
}

#[test]
fn key_file_refuses_directories_fifos_and_oversize() {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().join("keys.d");
    std::fs::create_dir(&directory).unwrap();
    assert!(matches!(
        LocalKeyFile::open(&directory),
        Err(KeyError::NotAFile { .. })
    ));

    // A FIFO with no writer: opening it must not block.
    let fifo = dir.path().join("keys.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    std::fs::set_permissions(&fifo, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || sender.send(LocalKeyFile::open(&fifo)).unwrap());
    let opened = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(opened, Err(KeyError::NotAFile { .. })));

    let large = dir.path().join("keys.large");
    std::fs::write(&large, vec![b'#'; 64 * 1024 + 1]).unwrap();
    std::fs::set_permissions(&large, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(
        LocalKeyFile::open(&large),
        Err(KeyError::TooLarge { .. })
    ));
}

#[test]
fn key_file_symlink_checks_the_target() {
    let dir = tempfile::tempdir().unwrap();
    for (mode, trusted) in [(0o600, true), (0o644, false)] {
        let target = key_file(dir.path(), &[("k1", KEY_1)], mode);
        let link = dir.path().join(format!("link-{mode:o}"));
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(LocalKeyFile::open(&link).is_ok(), trusted, "{mode:o}");
    }
}

#[test]
fn key_file_lines_are_checked_without_echoing_keys() {
    let dir = tempfile::tempdir().unwrap();
    // `+/v7` in every quartet: the characters an id may not contain.
    let key = STANDARD.encode([0xfb; 32]);
    let short = STANDARD.encode([0xfb; 31]);
    let cases = [
        (format!("k1 {short}\n"), "31 bytes"),
        ("k1 not*base64\n".to_owned(), "base64"),
        (format!("k1 {key}{key}{key}\n"), "longer than 32 bytes"),
        ("k1\n".to_owned(), "no key"),
        (format!("k/1 {key}\n"), "key id"),
        (format!("{key}\n"), "key id"),
        (format!("{key} k1\n"), "key id"),
        (format!("k1 {key} k2\n"), "after the key"),
        (format!("k1 {key}\nk1 {key}\n"), "twice"),
        ("# only a comment\n".to_owned(), "holds no key"),
    ];
    for (text, expected) in cases {
        let path = dir.path().join("keys");
        std::fs::write(&path, &text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let message = LocalKeyFile::open(&path).unwrap_err().to_string();
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains(['*', '+', '=']), "{message}");
        // Every 3-byte window of these keys holds `+` or `/`.
        for secret in [key.as_str(), short.as_str()] {
            for window in secret.as_bytes().windows(3) {
                let window = std::str::from_utf8(window).unwrap();
                assert!(!message.contains(window), "{message} quotes {window}");
            }
        }
    }
}

#[test]
fn many_keys_unwrap_with_any_and_wrap_with_the_last() {
    let dir = tempfile::tempdir().unwrap();
    let aad = hook_secret("hook-1");
    let ids = ["k1", "k2", "k3", "k4", "k5", "k6"];
    let mut sealed = Vec::new();
    for count in 1..=ids.len() {
        let keys: Vec<(&str, [u8; 32])> = ids[..count]
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, if i % 2 == 0 { KEY_1 } else { KEY_2 }))
            .collect();
        let provider = provider(dir.path(), &keys);
        let one = Sealed::seal(&provider, &secret(), &aad).unwrap();
        assert_eq!(one.key_id().as_str(), ids[count - 1]);
        sealed.push(one);
    }
    let all: Vec<(&str, [u8; 32])> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (*id, if i % 2 == 0 { KEY_1 } else { KEY_2 }))
        .collect();
    let keys = provider(dir.path(), &all);
    for one in &sealed {
        assert_eq!(
            signature(&one.open(&keys, &aad).unwrap()),
            signature(&secret())
        );
        match one.rewrap(&keys, &aad).unwrap() {
            Rewrap::AlreadyPrimary => assert_eq!(one.key_id().as_str(), "k6"),
            Rewrap::Rewrapped(new) => assert_eq!(new.key_id().as_str(), "k6"),
        }
    }
}
