//! Budgets have one home, `liberty_core::Limits` (structure §6): the code
//! that spends a group holds no copy of its defaults. Until tidy
//! `fact-echo` reads numeric facts (code audit 2026-12-03 row 2), these
//! tests are that check, one per group and the sources that spend it.
//! Values too common to scan for are left to review: the `Parallelism`
//! defaults (assets: 1 and 4 per core; import: 2 per core), the blob
//! client's `max_retries` (10) and `max_detached_aborts` (4), and the
//! import's `max_gzip_ratio` (500).

#![expect(
    clippy::disallowed_methods,
    reason = "a test of the source tree: it reads the crates' files, the product stays I/O-free"
)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use liberty_core::Limits;

/// Every `.rs` file under `dir`.
fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
}

/// `value` as Rust writes a count: plain, with `_` every three digits,
/// and as `n << k` for a whole number of KiB, MiB or GiB.
fn count_spellings(value: u64) -> Vec<String> {
    let plain = value.to_string();
    let mut grouped = String::new();
    for (index, digit) in plain.chars().enumerate() {
        if index > 0 && (plain.len() - index).is_multiple_of(3) {
            grouped.push('_');
        }
        grouped.push(digit);
    }
    let mut spellings = vec![plain, grouped];
    for shift in [10, 20, 30] {
        if value != 0 && value.trailing_zeros() >= shift {
            spellings.push(format!("{} << {shift}", value >> shift));
        }
    }
    spellings
}

/// `duration` as Rust writes it: in seconds, and in whole minutes, hours
/// or days of hours.
fn duration_spellings(duration: Duration) -> Vec<String> {
    let secs = duration.as_secs();
    let mut spellings = vec![format!("from_secs({secs})")];
    if secs.is_multiple_of(60) {
        spellings.push(format!("from_mins({})", secs / 60));
    }
    if secs.is_multiple_of(3_600) {
        spellings.push(format!("from_hours({})", secs / 3_600));
    }
    if secs.is_multiple_of(86_400) {
        spellings.push(format!("from_hours({} * 24)", secs / 86_400));
    }
    spellings
}

/// Every spelling of every image and asset budget.
fn asset_spellings() -> Vec<String> {
    let Limits { image, assets, .. } = Limits::DEFAULT;
    let counts = [
        image.max_input_pixels,
        image.max_effect_cost,
        image.max_heif_meta_bytes,
        u64::from(image.max_heif_boxes),
        assets.max_image_upload_bytes,
        assets.max_file_upload_bytes,
        assets.max_derived_bytes,
        assets.upload_memory_bytes,
        assets.decode_memory_bytes,
        assets.l1_cache_bytes,
        assets.asset_index_bytes,
        assets.blob.min_upload_rate.get(),
    ];
    let durations = [
        assets.asset_index_ttl,
        assets.gc_period,
        assets.gc_grace.get(),
        assets.gc_delete_deadline,
        assets.staging_max_age.get(),
        assets.blob.connect_timeout,
        assets.blob.response_timeout,
        assets.blob.read_idle_timeout,
        assets.blob.tcp_keepalive,
        assets.blob.pool_idle_timeout,
        assets.blob.retry_timeout,
    ];
    let mut spellings: Vec<String> = counts.into_iter().flat_map(count_spellings).collect();
    spellings.extend(durations.into_iter().flat_map(duration_spellings));
    spellings
}

#[test]
fn spellings_cover_the_forms_rust_code_uses() {
    let bytes = count_spellings(100 << 20);
    for expected in ["104857600", "104_857_600", "102400 << 10", "100 << 20"] {
        assert!(
            bytes.contains(&expected.to_owned()),
            "{expected} missing from {bytes:?}"
        );
    }
    let week = duration_spellings(Duration::from_hours(7 * 24));
    for expected in ["from_secs(604800)", "from_hours(168)", "from_hours(7 * 24)"] {
        assert!(
            week.contains(&expected.to_owned()),
            "{expected} missing from {week:?}"
        );
    }
}

/// Whether a digit or `_` continues a number: `100000` holds no `10000`.
fn continues_number(c: char) -> bool {
    c.is_ascii_digit() || c == '_'
}

/// Whether `text` holds `spelling` as a whole number token: where the
/// spelling starts or ends with a digit, no digit or `_` may touch it there.
fn holds(text: &str, spelling: &str) -> bool {
    let open_start = spelling.starts_with(|c: char| c.is_ascii_digit());
    let open_end = spelling.ends_with(|c: char| c.is_ascii_digit());
    text.match_indices(spelling).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + spelling.len()..].chars().next();
        let joins_before = open_start && before.is_some_and(continues_number);
        let joins_after = open_end && after.is_some_and(continues_number);
        !joins_before && !joins_after
    })
}

#[test]
fn spellings_match_whole_numbers_only() {
    for (text, spelling) in [
        ("let n = 100000;", "10000"),
        ("let n = 110000;", "10000"),
        ("let n = 110_000;", "10_000"),
        ("let n = 164 << 20;", "64 << 20"),
        ("let n = 64 << 200;", "64 << 20"),
    ] {
        assert!(!holds(text, spelling), "{text} holds no {spelling}");
    }
    for (text, spelling) in [
        ("let n = 10000;", "10000"),
        ("f(10_000)", "10_000"),
        ("[64 << 20]", "64 << 20"),
        ("Duration::from_secs(60)", "from_secs(60)"),
    ] {
        assert!(holds(text, spelling), "{text} holds {spelling}");
    }
}

/// Every spelling of every import budget that is not too common to scan.
fn import_spellings() -> Vec<String> {
    let import = Limits::DEFAULT.import;
    [
        import.chunk_bytes,
        import.max_document_bytes,
        import.max_entry_bytes,
        import.pipeline_bytes,
        u64::from(import.max_system_documents),
        u64::from(import.max_rehashed_assets),
        u64::from(import.max_held_references),
    ]
    .into_iter()
    .flat_map(count_spellings)
    .collect()
}

/// Each `spelling` found in a Rust file under the `sources` directories
/// (relative to `crates/`).
fn copies(sources: &[&str], spellings: &[String]) -> Vec<String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for source in sources {
        rust_files(&crates.join(source), &mut files);
    }
    let mut copies = Vec::new();
    for file in &files {
        let text = std::fs::read_to_string(file).unwrap();
        for spelling in spellings {
            if holds(&text, spelling) {
                copies.push(format!("{} holds {spelling}", file.display()));
            }
        }
    }
    copies
}

#[test]
fn limits_have_one_home() {
    let sources = ["liberty-image/src", "liberty-assets/src"];
    let copies = copies(&sources, &asset_spellings());
    assert!(
        copies.is_empty(),
        "read these from liberty_core::Limits::DEFAULT (image or assets): {copies:#?}"
    );
}

/// The importer and the store's bulk writer read the import budgets from
/// `Limits::DEFAULT.import` (or the configured `Limits`).
#[test]
fn import_limits_have_one_home() {
    let sources = ["liberty-import/src", "liberty-store/src/seed"];
    let copies = copies(&sources, &import_spellings());
    assert!(
        copies.is_empty(),
        "read these from liberty_core::Limits::DEFAULT.import: {copies:#?}"
    );
}
