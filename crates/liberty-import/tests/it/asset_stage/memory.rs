//! Import memory bounds and backpressure for the asset stage (Q12).

use std::num::NonZeroUsize;

use liberty_core::Limits;
use liberty_import::ImportStatus;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::support::{Export, env_with, options, png, sha1_of};

#[sqlx::test(migrations = false)]
async fn large_lines_and_images_stay_within_the_byte_budgets(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    // Upload memory for one image buffer at a time (each 3 KiB image
    // holds up to 6 KiB of 8); documents far over the pipeline budget:
    // everything is admitted one by one, nothing refused as busy, nothing
    // deadlocks (review I3, Q12).
    let mut limits = Limits::DEFAULT;
    limits.assets.upload_memory_bytes = 8 << 10;
    limits.assets.max_image_upload_bytes = 8 << 10;
    let env = env_with(pool, connect, &limits).await;
    let big = "x".repeat(20_000);
    let mut docs: Vec<String> = (0..4)
        .map(|i| json!({"_id": format!("big-{i}"), "_type": "t", "text": big}).to_string())
        .collect();
    docs.push(json!({"_id": "small", "_type": "t"}).to_string());
    let mut export = Export::new(&docs);
    let (png, _) = png();
    // Six images hold 6 KiB each; the seventh 8 KiB, the whole budget: it
    // waits for all of it instead of hanging.
    for i in 0..7_u8 {
        let mut bytes = png.clone();
        let size = if i == 6 { 5 << 10 } else { 3 << 10 };
        bytes.extend(std::iter::repeat_n(i, size));
        export = export.asset("images", &format!("{}-1x1.png", sha1_of(&bytes)), &bytes);
    }
    let mut opts = options();
    opts.limits.pipeline_bytes = 4096;
    opts.asset_concurrency = NonZeroUsize::new(8).unwrap();
    let report = env.import(export.path(), &opts).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(
        (report.documents.written, report.assets.created),
        (5, 7),
        "{report}"
    );
}

#[test]
fn the_import_holds_one_largest_image_of_upload_memory() {
    // Q12 (process RSS <= 128 MiB): the import's upload memory is one
    // largest image, not the server's shared budget; with the default
    // limits the asset stage's worst case stays inside Q12 with room for
    // the fixed overhead (`upload_limits`' doc comment).
    let limits = liberty_import::upload_limits(&Limits::DEFAULT);
    assert_eq!(
        limits.assets.upload_memory_bytes,
        Limits::DEFAULT.assets.max_image_upload_bytes
    );
    let worst = liberty_import::asset_stage_worst_case_bytes(&limits);
    assert!(
        worst <= 112 << 20,
        "{worst} bytes leave 16 MiB of 128 MiB for the rest"
    );
}

#[sqlx::test(migrations = false)]
async fn images_at_a_non_kib_import_cap_wait_for_the_whole_budget(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let mut limits = Limits::DEFAULT;
    let cap = 1025;
    limits.assets.max_image_upload_bytes = cap;
    let limits = liberty_import::upload_limits(&limits);
    let env = env_with(pool, connect, &limits).await;
    let (mut bytes, _) = png();
    let mut export = Export::new(&[json!({"_id": "a", "_type": "t"}).to_string()]);
    for (size, padding) in [(cap, 1), (cap - 1, 2), (cap, 3)] {
        bytes.resize(usize::try_from(size).unwrap(), padding);
        export = export.asset("images", &format!("{}-1x1.png", sha1_of(&bytes)), &bytes);
    }
    let report = env.import(export.path(), &options()).await.unwrap();
    assert_eq!(report.status, ImportStatus::Complete, "{report}");
    assert_eq!(report.assets.created, 3, "{report}");
}
