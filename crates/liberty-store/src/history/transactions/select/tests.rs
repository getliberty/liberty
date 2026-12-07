//! Shaping a stored transaction for a request and a caller.

use super::*;

/// A publish of `a`: the published document written, the draft deleted.
fn publish() -> StoredTransaction {
    StoredTransaction {
        seq: Seq::from(3),
        txn: "t3".parse().unwrap(),
        committed_at: Timestamp::from_micros(0).unwrap(),
        author: Some("u1".to_owned()),
        doc_ids: vec!["a".to_owned(), "drafts.a".to_owned()],
        effects:
            r#"{"drafts.a":{"apply":[0,null],"revert":[1]},"a":{"apply":[2],"revert":[0,null]}}"#
                .to_owned(),
        mutations: Some(
            r#"[{"delete":{"id":"drafts.a"}},{"createOrReplace":{"_id":"a","_type":"t"}}]"#
                .to_owned(),
        ),
    }
}

fn request(ids: &[&str], identified_only: bool) -> TransactionsRequest {
    TransactionsRequest {
        ids: Some(ids.iter().map(|id| id.parse().unwrap()).collect()),
        identified_only,
        authors: None,
        from: None,
        to: None,
        from_time: None,
        to_time: None,
        reverse: false,
        limit: None,
        mutations: true,
    }
}

fn ids(shaped: &HistoryTransaction) -> Vec<String> {
    shaped.documents.iter().map(|d| d.id.to_string()).collect()
}

#[test]
fn select_identified_only_drops_other_documents() {
    let only = Selection::new(&request(&["drafts.a"], true), ReadAccess::All);
    let shaped = only.shape(publish()).unwrap().unwrap();
    assert_eq!(ids(&shaped), ["drafts.a"]);
    assert_eq!(
        &*shaped.documents[0].effects,
        r#"{"apply":[0,null],"revert":[1]}"#
    );
    assert_eq!(
        shaped.mutations.as_deref(),
        Some(r#"[{"delete":{"id":"drafts.a"}}]"#)
    );
    let all = Selection::new(&request(&["drafts.a"], false), ReadAccess::All);
    let shaped = all.shape(publish()).unwrap().unwrap();
    assert_eq!(ids(&shaped), ["a", "drafts.a"]);
    assert_eq!(shaped.mutations.as_deref(), publish().mutations.as_deref());
}

/// Anonymous callers never see a draft: not its id, effects or mutations.
#[test]
fn select_never_shows_what_access_hides() {
    let public = Selection::new(&request(&["a"], false), ReadAccess::PublicRootIds);
    let shaped = public.shape(publish()).unwrap().unwrap();
    assert_eq!(ids(&shaped), ["a"]);
    let mutations = shaped.mutations.unwrap();
    assert!(!mutations.contains("drafts."), "{mutations}");
    let drafts_only = Selection::new(&request(&["drafts.a"], true), ReadAccess::PublicRootIds);
    assert_eq!(drafts_only.shape(publish()).unwrap(), None);
}

/// A no-op mutation (a `createIfNotExists` of an existing document) is
/// stored but writes nothing, so its id is not in `doc_ids`; it must not
/// carry a hidden draft's content past the access check (review S1).
#[test]
fn a_no_op_mutation_naming_a_hidden_id_is_dropped() {
    let mut stored = publish();
    stored.doc_ids = vec!["a".to_owned()];
    stored.effects = r#"{"a":{"apply":[2],"revert":[0,null]}}"#.to_owned();
    stored.mutations = Some(
        r#"[{"createIfNotExists":{"_id":"drafts.a","_type":"t","secret":"TOPSECRET"}},{"createOrReplace":{"_id":"a","_type":"t"}}]"#
            .to_owned(),
    );
    let public = Selection::new(&request(&["a"], false), ReadAccess::PublicRootIds);
    let mutations = public.shape(stored).unwrap().unwrap().mutations.unwrap();
    assert_eq!(
        &*mutations,
        r#"[{"createOrReplace":{"_id":"a","_type":"t"}}]"#
    );
}

#[test]
fn effects_missing_for_a_written_document_is_an_error() {
    let mut broken = publish();
    broken.effects = r#"{"a":{"apply":[],"revert":[]}}"#.to_owned();
    let all = Selection::new(&request(&["a"], false), ReadAccess::All);
    assert!(all.shape(broken).is_err());
}
