//! PAX/GNU tar metadata state-machine tests and panicking reader-thread wakeup.

use std::io::{self, Cursor, Read};
use std::time::{Duration, Instant};

use liberty_import::{ArchiveReader, Error};
use tar::EntryType;

use super::fixtures::{default_limits, drain, pax_record, raw_tar_block};

#[test]
fn refuses_pax_size_smuggling_global_path_size_duplicates_and_dangling_meta() {
    // 1. PAX size=512 disagreeing with header size=0 (smuggled tar header in body).
    let pax_size = pax_record("size=512");
    let mut smuggle = raw_tar_block(
        b"PaxHeaders/a",
        EntryType::XHeader,
        pax_size.len() as u64,
        &pax_size,
    );
    smuggle.extend_from_slice(&raw_tar_block(
        b"export/data.ndjson",
        EntryType::Regular,
        0,
        &[],
    ));
    smuggle.extend_from_slice(&raw_tar_block(
        b"export/smuggled",
        EntryType::Regular,
        0,
        &[],
    ));
    smuggle.resize(smuggle.len() + 1024, 0);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(smuggle),
        default_limits(),
    ))
    .unwrap_err();
    assert!(matches!(err, Error::MalformedTar { .. }), "got {err:?}");

    // 2. XGlobalHeader carrying `path` or `size` is refused.
    let global_path = pax_record("path=evil.ndjson");
    let mut global_tar = raw_tar_block(
        b"pax_global_header",
        EntryType::XGlobalHeader,
        global_path.len() as u64,
        &global_path,
    );
    global_tar.extend_from_slice(&raw_tar_block(
        b"export/data.ndjson",
        EntryType::Regular,
        0,
        &[],
    ));
    global_tar.resize(global_tar.len() + 1024, 0);
    let err = drain(ArchiveReader::from_reader(
        Cursor::new(global_tar),
        default_limits(),
    ))
    .unwrap_err();
    assert!(matches!(err, Error::MalformedTar { .. }), "got {err:?}");

    // 3. Consecutive duplicate XHeader and GNULongName headers are refused.
    let pax_ok = pax_record("path=export/a.ndjson");
    let mut dup_pax = raw_tar_block(
        b"PaxHeaders/1",
        EntryType::XHeader,
        pax_ok.len() as u64,
        &pax_ok,
    );
    dup_pax.extend_from_slice(&raw_tar_block(
        b"PaxHeaders/2",
        EntryType::XHeader,
        pax_ok.len() as u64,
        &pax_ok,
    ));
    dup_pax.extend_from_slice(&raw_tar_block(b"a", EntryType::Regular, 0, &[]));
    dup_pax.resize(dup_pax.len() + 1024, 0);
    assert!(matches!(
        drain(ArchiveReader::from_reader(
            Cursor::new(dup_pax),
            default_limits()
        )),
        Err(Error::MalformedTar { .. })
    ));

    let long_name = b"export/data.ndjson\0";
    let mut dup_gnu = raw_tar_block(
        b"././@LongLink",
        EntryType::GNULongName,
        long_name.len() as u64,
        long_name,
    );
    dup_gnu.extend_from_slice(&raw_tar_block(
        b"././@LongLink",
        EntryType::GNULongName,
        long_name.len() as u64,
        long_name,
    ));
    dup_gnu.extend_from_slice(&raw_tar_block(b"a", EntryType::Regular, 0, &[]));
    dup_gnu.resize(dup_gnu.len() + 1024, 0);
    assert!(matches!(
        drain(ArchiveReader::from_reader(
            Cursor::new(dup_gnu),
            default_limits()
        )),
        Err(Error::MalformedTar { .. })
    ));

    // 4. Dangling XHeader at EOF with no target entry is refused.
    let mut dangling = raw_tar_block(b"export/data.ndjson", EntryType::Regular, 0, &[]);
    dangling.extend_from_slice(&raw_tar_block(
        b"PaxHeaders/eof",
        EntryType::XHeader,
        pax_ok.len() as u64,
        &pax_ok,
    ));
    dangling.resize(dangling.len() + 1024, 0);
    assert!(matches!(
        drain(ArchiveReader::from_reader(
            Cursor::new(dangling),
            default_limits()
        )),
        Err(Error::MalformedTar { .. })
    ));
}

#[test]
fn panicking_reader_wakes_consumer_with_reader_panicked() {
    struct PanickingReader;
    impl Read for PanickingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            panic!("simulated reader thread panic");
        }
    }

    let mut reader = ArchiveReader::from_reader(PanickingReader, default_limits());
    let start = Instant::now();
    let res = reader.next_blocking();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(
        matches!(res, Some(Err(Error::ReaderPanicked))),
        "got {res:?}"
    );
}
