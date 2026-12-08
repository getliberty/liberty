//! What the read step of an action fetches on a wide family: the bodies
//! of the documents the actions name, and only the id and `_rev` of every
//! other member. Counted through the commit's byte budget
//! (`WriteLimits::max_commit_bytes`), never a clock: reading the whole
//! family passes the budget, reading what the edit names does not.

use liberty_core::WriteLimits;
use liberty_store::StoreOptions;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::flow::edit;
use crate::commit::fixture::Lake;
use crate::fixture::OPTIONS;

const VERSIONS: usize = 10;
/// About 20 KB of text per document.
const TEXT_BYTES: usize = 20_000;

/// An edit on a family of a published document, its draft and ten
/// versions reads and writes about 3 × 20 KB (published and draft read,
/// draft written); the whole family is 12 × 20 KB.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_edit_reads_the_bodies_it_names_not_the_whole_family(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let write = WriteLimits {
        max_commit_bytes: 6 * TEXT_BYTES,
        ..WriteLimits::DEFAULT
    };
    let options = StoreOptions { write, ..OPTIONS };
    let lake = Lake::with_options(pool, &connect, &options).await;
    let text = "x".repeat(TEXT_BYTES);
    let mut ids = vec!["a".to_owned(), "drafts.a".to_owned()];
    ids.extend((0..VERSIONS).map(|v| format!("versions.r{v}.a")));
    for (i, id) in ids.iter().enumerate() {
        let create = format!(r#"[{{"create":{{"_id":"{id}","_type":"t","s":"{text}"}}}}]"#);
        lake.commit(&format!("c{i}"), &create).await.unwrap();
    }
    lake.act("t1", vec![edit("a", r#"{"set":{"n":1}}"#)])
        .await
        .unwrap();
    let draft = lake.body("drafts.a").await.unwrap();
    assert!(draft.contains(r#""n":1"#), "{}", &draft[..80]);
}
