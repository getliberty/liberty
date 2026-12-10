//! Untrusted archive security tests: symlinks/devices, path traversal, gzip
//! bombs, entry/document size caps, NUL bytes, and duplicate `.ndjson` refusal.

use std::fs;
use std::io::{Cursor, Write as _};

use flate2::Compression;
use flate2::write::GzEncoder;
use liberty_import::{ArchiveReader, Error};
use tar::EntryType;
use tempfile::TempDir;

use super::fixtures::{
    Collected, FILE_SHA1, IMG_SHA1, build_raw_path_tar, build_tar, default_limits, drain,
};

#[test]
fn refuses_symlink_hardlink_device() {
    for kind in [
        EntryType::Symlink,
        EntryType::Link,
        EntryType::Char,
        EntryType::Block,
        EntryType::Fifo,
        EntryType::GNUSparse,
    ] {
        let tar_bytes = build_raw_path_tar(b"export/evil", kind, 0, &[]);
        let err = drain(ArchiveReader::from_reader(
            Cursor::new(tar_bytes),
            default_limits(),
        ))
        .unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedEntryType { .. }),
            "expected UnsupportedEntryType for {kind:?}, got {err:?}"
        );
    }

    #[cfg(unix)]
    {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("data.ndjson"),
            "{\"_id\":\"a\",\"_type\":\"p\"}\n",
        )
        .unwrap();
        fs::create_dir(dir.path().join("images")).unwrap();
        std::os::unix::fs::symlink(
            "/etc/hosts",
            dir.path()
                .join("images")
                .join(format!("{IMG_SHA1}-800x600.jpg")),
        )
        .unwrap();
        let err = drain(ArchiveReader::open(dir.path(), default_limits()).unwrap()).unwrap_err();
        assert!(
            matches!(err, Error::UnsupportedEntryType { .. }),
            "expected UnsupportedEntryType for directory symlink, got {err:?}"
        );
    }
}

#[test]
fn refuses_parent_and_absolute_names() {
    for bad_name in [
        b"../data.ndjson".as_slice(),
        b"export/../../etc/passwd",
        b"images/../data.ndjson",
        b"/etc/passwd",
        b"/data.ndjson",
        b"images\\..\\data.ndjson",
        b"export//data.ndjson",
        b"export/\xffinvalid",
    ] {
        let tar_bytes = build_raw_path_tar(bad_name, EntryType::Regular, 0, &[]);
        let err = drain(ArchiveReader::from_reader(
            Cursor::new(tar_bytes),
            default_limits(),
        ))
        .unwrap_err();
        assert!(
            matches!(err, Error::UnsafeEntryName { .. }),
            "expected UnsafeEntryName for {bad_name:?}, got {err:?}"
        );
    }
}

#[test]
fn gzip_ratio_and_entry_size_are_capped() {
    // 1. Real synthetic gzip bomb: 10 MiB of zeros compresses to ~10 KiB (~1000x ratio).
    let mut bomb_encoder = GzEncoder::new(Vec::new(), Compression::best());
    let zero_block = vec![0u8; 64 * 1024];
    for _ in 0..160 {
        bomb_encoder.write_all(&zero_block).unwrap();
    }
    let bomb_gz = bomb_encoder.finish().unwrap();
    assert!(bomb_gz.len() < 32 * 1024, "bomb should compress tightly");

    let err = drain(ArchiveReader::from_reader(
        Cursor::new(bomb_gz),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::GzipRatioExceeded { .. }),
        "expected GzipRatioExceeded for gzip bomb, got {err:?}"
    );

    // 2. Lying tar header claiming 10 GiB (above max_entry_bytes): refused immediately.
    let sparse_tar = build_raw_path_tar(
        format!("export/files/{FILE_SHA1}.pdf").as_bytes(),
        EntryType::Regular,
        10_u64 << 30,
        &[],
    );
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(sparse_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::EntryTooLarge { .. }),
        "expected EntryTooLarge for 10 GiB header, got {err:?}"
    );

    // 3. Document line exceeding max_document_bytes.
    let mut tight = default_limits();
    tight.max_document_bytes = 64;
    let long_line = format!(
        "{{\"_id\":\"a\",\"_type\":\"p\",\"body\":\"{}\"}}\n",
        "x".repeat(200)
    );
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(long_line.into_bytes()),
        tight,
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::DocumentTooLarge { line: 1, .. }),
        "expected DocumentTooLarge, got {err:?}"
    );

    // 4. U+0000 byte in document line refused.
    let nul_line = b"{\"_id\":\"a\",\"_type\":\"p\",\"body\":\"hi\0there\"}\n".to_vec();
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(nul_line),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::NulByteInDocument { line: 1 }),
        "expected NulByteInDocument, got {err:?}"
    );
}

#[test]
fn two_ndjson_files_are_refused() {
    let doc = b"{\"_id\":\"a\",\"_type\":\"p\"}\n";
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, doc),
        ("export/second.ndjson", EntryType::Regular, doc),
    ]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(tar_bytes),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::DuplicateNdjson { .. }),
        "expected DuplicateNdjson for tarball, got {err:?}"
    );

    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.ndjson"), doc).unwrap();
    fs::write(dir.path().join("b.ndjson"), doc).unwrap();
    let err = drain(ArchiveReader::open(dir.path(), default_limits()).unwrap()).unwrap_err();
    assert!(
        matches!(err, Error::DuplicateNdjson { .. }),
        "expected DuplicateNdjson for directory, got {err:?}"
    );
}

#[test]
fn enforces_path_rules_consistent_prefix_checksum_dotfiles_and_crlf() {
    for bad in [
        build_raw_path_tar(b"C:/data.ndjson", EntryType::Regular, 0, &[]),
        build_raw_path_tar(b".", EntryType::Regular, 0, &[]),
        build_raw_path_tar(b"export/", EntryType::Directory, 512, &[0u8; 512]),
    ] {
        let err = drain(ArchiveReader::from_reader(
            Cursor::new(bad),
            default_limits(),
        ))
        .unwrap_err();
        assert!(
            matches!(
                err,
                Error::UnsafeEntryName { .. } | Error::EntryTooLarge { .. }
            ),
            "expected refusal, got {err:?}"
        );
    }

    let mixed = build_tar(&[
        (
            "foo/data.ndjson",
            EntryType::Regular,
            b"{\"_id\":\"a\",\"_type\":\"p\"}\n",
        ),
        (
            &format!("bar/files/{FILE_SHA1}.pdf"),
            EntryType::Regular,
            b"pdf",
        ),
    ]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(mixed),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::UnsafeEntryName { .. }),
        "expected UnsafeEntryName for mixed prefixes, got {err:?}"
    );

    let prefix = "{\"_id\":\"u1\",\"_type\":\"p\",\"t\":\"";
    let pad = "x".repeat(257 - prefix.len());
    let ustar_ndjson = format!("{prefix}{pad}ustar \"}}{}\n", " ".repeat(300));
    assert!(ustar_ndjson.len() >= 512);
    assert_eq!(&ustar_ndjson.as_bytes()[257..263], b"ustar ");
    let got = drain(ArchiveReader::from_reader(
        Cursor::new(ustar_ndjson.clone().into_bytes()),
        default_limits(),
    ))
    .unwrap();
    assert_eq!(
        got,
        vec![Collected::Doc(
            1,
            ustar_ndjson.trim_end_matches('\n').to_owned()
        )]
    );

    let with_dotfiles = build_tar(&[
        (
            "export/data.ndjson",
            EntryType::Regular,
            b"{\"_id\":\"d\",\"_type\":\"p\"}\n",
        ),
        ("export/images/.DS_Store", EntryType::Regular, b"junk"),
        ("export/files/._hidden", EntryType::Regular, b"junk"),
        (
            &format!("export/files/{FILE_SHA1}.pdf"),
            EntryType::Regular,
            b"pdf",
        ),
    ]);
    let entries = drain(ArchiveReader::from_reader(
        Cursor::new(with_dotfiles),
        default_limits(),
    ))
    .unwrap();
    assert_eq!(entries.len(), 2);

    let line = "{\"_id\":\"a\",\"_type\":\"p\"}";
    let mut exact = default_limits();
    exact.max_document_bytes = line.len() as u64;
    let crlf = format!("{line}\r\n");
    let got = drain(ArchiveReader::from_reader(
        Cursor::new(crlf.into_bytes()),
        exact,
    ))
    .unwrap();
    assert_eq!(got, vec![Collected::Doc(1, line.to_owned())]);
}
