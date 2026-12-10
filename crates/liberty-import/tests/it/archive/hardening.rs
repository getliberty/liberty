//! Security and concurrency hardening tests from the M6-F1 re-audit:
//! oversized PAX/GNU headers, chained `GNUSparse`, `assets.json` key/entry caps
//! and `\u0000`, `Drop` deadlock freedom, and `rustix` symlink/FIFO refusal.

use std::fs;
use std::io::Cursor;
use std::time::{Duration, Instant};

use liberty_import::{ArchiveEntry, ArchiveReader, Error};
use tar::{EntryType, Header};
use tempfile::TempDir;

use super::fixtures::{
    FILE_SHA1, IMG_SHA1, build_raw_path_tar, build_tar, default_limits, drain, gzip_bytes, img_id,
    pdf_id,
};

#[test]
fn refuses_oversized_pax_gnu_headers_and_chained_sparse() {
    let pax_tar = build_raw_path_tar(b"PaxHeaders/foo", EntryType::XHeader, 10 << 20, &[]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(pax_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(matches!(err, Error::EntryTooLarge { .. }), "got {err:?}");

    let gnu_tar = build_raw_path_tar(b"././@LongLink", EntryType::GNULongName, 10 << 20, &[]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(gnu_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(matches!(err, Error::EntryTooLarge { .. }), "got {err:?}");

    let mut header = Header::new_gnu();
    header.set_entry_type(EntryType::GNUSparse);
    header.set_size(0);
    header.set_mode(0o644);
    let slot = &mut header.as_gnu_mut().unwrap().name;
    slot.fill(0);
    slot[..11].copy_from_slice(b"export/spar");
    header.as_mut_bytes()[482] = 1; // is_extended = 1 (chained sparse map)
    let real_size = b"00000000000\0";
    header.as_mut_bytes()[483..483 + real_size.len()].copy_from_slice(real_size);
    header.set_cksum();
    let mut sparse_tar = Vec::with_capacity(2048);
    sparse_tar.extend_from_slice(header.as_bytes());
    sparse_tar.resize(2048, 0);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(sparse_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::UnsupportedEntryType { .. }),
        "expected UnsupportedEntryType for chained GNUSparse, got {err:?}"
    );
}

#[test]
fn assets_json_caps_key_length_entry_size_and_nul() {
    let long_key = format!("image-{}", "a".repeat(80));
    let json_long_key = format!(r#"{{"{long_key}":{{"label":"x"}}}}"#);
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, b""),
        (
            "export/assets.json",
            EntryType::Regular,
            json_long_key.as_bytes(),
        ),
    ]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(tar_bytes),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::InvalidAssetsJson { .. }),
        "got {err:?}"
    );

    let mut tight = default_limits();
    tight.max_document_bytes = 256;
    let huge_val = format!(
        r#"{{"image-{IMG_SHA1}":{{"description":"{}"}}}}"#,
        "x".repeat(600)
    );
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, b""),
        (
            "export/assets.json",
            EntryType::Regular,
            huge_val.as_bytes(),
        ),
    ]);
    let err = drain(ArchiveReader::from_reader(Cursor::new(tar_bytes), tight)).unwrap_err();
    assert!(
        matches!(err, Error::EntryTooLarge { .. }),
        "expected EntryTooLarge for oversized assets.json entry, got {err:?}"
    );

    let nul_json = format!(r#"{{"image-{IMG_SHA1}":{{"label":"bad\u0000val"}}}}"#);
    let tar_bytes = build_tar(&[
        ("export/data.ndjson", EntryType::Regular, b""),
        (
            "export/assets.json",
            EntryType::Regular,
            nul_json.as_bytes(),
        ),
    ]);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(tar_bytes),
        default_limits(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::InvalidAssetsJson { entry: Some(ref k), .. } if k == &format!("image-{IMG_SHA1}")),
        "expected InvalidAssetsJson naming key for \\u0000, got {err:?}"
    );
}

#[test]
fn drop_reader_with_live_large_body_and_drop_body_early_never_deadlock() {
    let big_a = vec![0x11u8; 1024 * 1024];
    let small_b = b"tail-pdf-bytes".as_slice();
    let tar_bytes = build_tar(&[
        (
            "export/data.ndjson",
            EntryType::Regular,
            b"{\"_id\":\"d1\",\"_type\":\"p\"}\n",
        ),
        (
            &format!("export/images/{IMG_SHA1}-800x600.jpg"),
            EntryType::Regular,
            &big_a,
        ),
        (
            &format!("export/files/{FILE_SHA1}.pdf"),
            EntryType::Regular,
            small_b,
        ),
    ]);

    let mut reader = ArchiveReader::from_reader(Cursor::new(tar_bytes.clone()), default_limits());
    let _doc = reader.next_blocking().unwrap().unwrap();
    let held_body = match reader.next_blocking().unwrap().unwrap() {
        ArchiveEntry::Asset { body, .. } => body,
        other => panic!("expected Asset, got {other:?}"),
    };
    let start = Instant::now();
    drop(reader);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "drop(reader) blocked while AssetBody was alive"
    );
    drop(held_body);

    let mut reader = ArchiveReader::from_reader(Cursor::new(tar_bytes), default_limits());
    let _doc = reader.next_blocking().unwrap().unwrap();
    let first_asset = reader.next_blocking().unwrap().unwrap();
    drop(first_asset);
    let second = reader.next_blocking().unwrap().unwrap();
    let ArchiveEntry::Asset { body, .. } = second else {
        panic!("expected second Asset");
    };
    assert_eq!(body.collect_bytes_blocking().unwrap(), small_b);
    assert!(reader.next_blocking().is_none());
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_subdir_and_fifo_without_hanging() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("data.ndjson"),
        "{\"_id\":\"a\",\"_type\":\"p\"}\n",
    )
    .unwrap();
    let outside = TempDir::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("images")).unwrap();
    let err = drain(ArchiveReader::open(dir.path(), default_limits()).unwrap()).unwrap_err();
    assert!(
        matches!(err, Error::UnsupportedEntryType { .. }),
        "expected UnsupportedEntryType for symlinked images/, got {err:?}"
    );

    let fifo_dir = TempDir::new().unwrap();
    let fifo_path = fifo_dir.path().join("pipe.ndjson");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .unwrap();
    assert!(status.success());
    let start = Instant::now();
    let res = ArchiveReader::open(&fifo_path, default_limits());
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "open() hung on FIFO"
    );
    assert!(
        matches!(res, Err(Error::UnsupportedEntryType { .. })),
        "expected UnsupportedEntryType for FIFO, got {res:?}"
    );
}

#[tokio::test]
async fn verifies_gzip_trailer_after_tar_end_marker() {
    let tar = build_tar(&[(
        "data.ndjson",
        EntryType::Regular,
        br#"{"_id":"a","_type":"post"}"#,
    )]);
    let gzip = gzip_bytes(&tar);
    let trailer = gzip.len() - 8;
    let mut bad_crc = gzip.clone();
    bad_crc[trailer] ^= 1;
    let mut bad_size = gzip.clone();
    bad_size[trailer + 4] ^= 1;
    for bytes in [bad_crc, bad_size, gzip[..trailer].to_vec()] {
        let reader = ArchiveReader::from_reader(Cursor::new(bytes), default_limits());
        let err = liberty_import::check_archive(reader, &[])
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Io { .. }), "{err:?}");
    }
}

#[test]
fn enforces_gzip_ratio_after_tar_end_marker() {
    let mut tar = build_tar(&[("data.ndjson", EntryType::Regular, b"")]);
    tar.resize(128 * 1024, 0);
    let mut limits = default_limits();
    limits.max_gzip_ratio = 100;
    let reader = ArchiveReader::from_reader(Cursor::new(gzip_bytes(&tar)), limits);
    let err = drain(reader).unwrap_err();
    assert!(matches!(err, Error::GzipRatioExceeded { .. }), "{err:?}");
}

#[tokio::test]
async fn import_check_reports_every_mismatched_asset_in_a_compressed_archive() {
    let file = format!("files/{}", pdf_id().file_name());
    let image = format!("images/{}", img_id().file_name());
    let bytes = build_tar(&[
        ("data.ndjson", EntryType::Regular, b""),
        (&file, EntryType::Regular, b"file"),
        (&image, EntryType::Regular, b"image"),
    ]);
    let reader = ArchiveReader::from_reader(Cursor::new(gzip_bytes(&bytes)), default_limits());
    let check = liberty_import::check_archive(reader, &[]).await.unwrap();
    assert!(check.has_blockers());
    assert_eq!(check.asset_files, 2);
    assert_eq!(check.mismatched_assets.total, 2);
    assert_eq!(check.mismatched_assets.first, [pdf_id(), img_id()]);
    let printed = check.to_string();
    assert!(printed.contains("asset SHA-1 mismatches: 2"), "{printed}");
    assert!(
        printed.contains(FILE_SHA1) && printed.contains(IMG_SHA1),
        "{printed}"
    );
}
