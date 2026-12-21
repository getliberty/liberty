//! Revision checks for draft and version edits.

use liberty_mutate::ActionErrorKind;
use serde_json::json;

use crate::actions::lake::{Lake, edit, failure};

#[test]
fn guarded_edits_require_the_current_target_revision_before_copying_or_patching() {
    for target in ["drafts.a", "versions.r1.a"] {
        let guarded =
            |revision: &str| edit(target, &json!({"ifRevisionID": revision, "inc": {"n": 1}}));
        let published = json!({"_id": "a", "_type": "post"});
        let mut missing = Lake::new(std::slice::from_ref(&published));
        let (_, kind) = failure(missing.act(&[guarded(&missing.rev("a").unwrap())]));
        assert!(matches!(kind, ActionErrorKind::RevisionMismatch { .. }));
        assert_eq!(missing.doc(target), None);

        let mut lake = Lake::new(&[published, json!({"_id": target, "_type": "post", "n": 0})]);
        let rev = lake.rev(target).unwrap();
        lake.act(&[guarded(&rev)]).unwrap();
        let (_, kind) = failure(lake.act(&[guarded(&rev)]));
        assert!(matches!(kind, ActionErrorKind::RevisionMismatch { .. }));
        assert_eq!(lake.doc(target).unwrap()["n"], 1);
    }
}
