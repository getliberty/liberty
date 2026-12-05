//! The fields the transaction stamps on documents that actions write.
//! A document copied to a new id is a new write: it takes the
//! transaction's `_updatedAt`, not its source's (Studio's own operations
//! `omit` the field: `operations/publish.ts`, `operations/unpublish.ts`).

use liberty_mutate::{Action, VersionAction, VersionCreate};
use serde_json::{Value, json};

use crate::actions::lake::{Lake, id, publish, unpublish};
use crate::transaction::memory::NOW_TEXT;

const OLD: &str = "2020-01-01T00:00:00Z";

fn post(id: &str) -> Value {
    json!({"_id": id, "_type": "post", "_createdAt": OLD, "_updatedAt": OLD, "title": "T"})
}

#[test]
fn copies_are_stamped_with_the_transaction_time() {
    let cases: [(&str, Vec<Value>, Action, &str); 4] = [
        (
            "publish, no published",
            vec![post("drafts.a")],
            publish("drafts.a"),
            "a",
        ),
        (
            "unpublish, no draft",
            vec![post("a")],
            unpublish("drafts.a"),
            "drafts.a",
        ),
        (
            "version.create form B",
            vec![post("a")],
            Action::Version(VersionAction::Create(VersionCreate::Copy {
                published: id("a"),
                base: id("a"),
                version: id("versions.r1.a"),
                if_base_revision: None,
            })),
            "versions.r1.a",
        ),
        (
            "version.unpublish, no version",
            vec![post("a")],
            Action::Version(VersionAction::Unpublish {
                version: id("versions.r1.a"),
                published: id("a"),
            }),
            "versions.r1.a",
        ),
    ];
    for (case, docs, action, written) in cases {
        let mut lake = Lake::new(&docs);
        lake.act(&[action])
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        assert_eq!(
            lake.stamped(written, "_updatedAt"),
            Some(json!(NOW_TEXT)),
            "{case}"
        );
        assert_eq!(lake.rev(written).as_deref(), Some("txn1"), "{case}");
    }
}
