//! What a listener asked for: which documents it
//! may see ([`Visible`]), which it selects ([`ListenFilter`]) and which
//! parts each event carries ([`EventShape`]).

use std::sync::Arc;

use liberty_core::{DocumentClasses, DocumentId};
use liberty_store::ReadAccess;
use liberty_wire::ListenVisibility;

use crate::filter::ListenFilter;

/// One listener.
#[derive(Debug, Clone)]
pub struct ListenerSpec {
    /// The compiled top-level filter, shared by every listener with the
    /// same query text, parameters and dialect.
    pub filter: Arc<ListenFilter>,
    /// Which documents it may see at all.
    pub visible: Visible,
    /// The optional parts of its events.
    pub shape: EventShape,
}

/// Which changed documents a listener may see, applied before its filter,
/// so hidden documents never count in `transactionTotalEvents`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Visible {
    /// The caller's read access (anonymous on a public dataset: no drafts
    /// or versions). Decided by the endpoint (human review: auth).
    pub access: ReadAccess,
    /// The variants it sees besides published documents ([`Visible::new`]).
    pub classes: DocumentClasses,
}

impl Visible {
    /// A listener's visibility under `access`: drafts always (OQ-7
    /// default), release versions (`versions.*`) only with
    /// `includeAllVersions` (`all_versions`).
    pub fn new(access: ReadAccess, all_versions: bool) -> Self {
        Self {
            access,
            classes: DocumentClasses {
                drafts: true,
                versions: all_versions,
            },
        }
    }

    /// Whether document `id` (stored as `text`) may be visible, without
    /// its body: `false` only when its class or the read access proves it
    /// never is (fail-open for filtered grants, which need the body).
    pub(crate) fn may_allow(&self, id: &DocumentId, text: &str) -> bool {
        self.classes.admits(id) && self.access.may_allow_id(text)
    }

    /// Whether evaluating this visibility requires document bodies.
    pub(crate) fn needs_body(&self) -> bool {
        self.access.needs_body()
    }
}

/// The optional parts of a listener's `mutation` events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "one field per documented wire flag (wire-protocol.md §6.1)"
)]
pub struct EventShape {
    /// `includeResult`: the document after.
    pub result: bool,
    /// `includePreviousRevision`: the document before, or `null`.
    pub previous: bool,
    /// `includeMutations`: the executed mutations.
    pub mutations: bool,
    /// `effectFormat=mendoza`: the `apply`/`revert` patches.
    pub effects: bool,
    /// `visibility`, echoed in every event.
    pub visibility: ListenVisibility,
}

impl EventShape {
    /// Whether its events carry a document body (read from the log and,
    /// on a cache miss, the store).
    pub(crate) fn needs_bodies(self) -> bool {
        self.result || self.previous
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use liberty_core::DocumentId;
    use liberty_groq::{Constraint, PathPattern, parse};
    use liberty_store::{ReadAccess, ReadGrant};

    use super::Visible;

    fn may(visible: &Visible, text: &str) -> bool {
        let id: DocumentId = text.parse().unwrap();
        visible.may_allow(&id, text)
    }

    #[test]
    fn versions_need_all_versions_and_drafts_never_do() {
        let without = Visible::new(ReadAccess::All, false);
        assert!(may(&without, "drafts.a") && may(&without, "a"));
        assert!(!may(&without, "versions.r1.a"));
        assert!(may(&Visible::new(ReadAccess::All, true), "versions.r1.a"));
    }

    #[test]
    fn anonymous_listener_never_sees_drafts() {
        let anonymous = Visible::new(ReadAccess::PublicRootIds, true);
        assert!(may(&anonymous, "a"));
        assert!(!may(&anonymous, "drafts.a") && !may(&anonymous, "versions.r.a"));
    }

    #[test]
    fn granted_access_respects_allow_and_deny() {
        let allowed = Visible::new(ReadAccess::Granted(ReadGrant::allow_all()), false);
        assert!(may(&allowed, "a") && may(&allowed, "drafts.a"));
        assert!(!may(&allowed, "versions.r.a"));
        let denied = Visible::new(ReadAccess::Granted(ReadGrant::deny_all()), true);
        assert!(!may(&denied, "a") && !may(&denied, "drafts.a"));
    }

    #[test]
    fn id_pattern_grant_pre_filters_non_matching_ids() {
        let filter = r#"_id in path("drafts.**")"#;
        let query = Arc::new(parse(filter).unwrap());
        let pattern = Constraint::IdMatches(Arc::new(PathPattern::new("drafts.**")));
        let grant = ReadGrant::from_compiled(
            Some(pattern),
            true,
            vec![(filter.into(), query)],
            liberty_groq::Caller::default(),
        );
        let visible = Visible::new(ReadAccess::Granted(grant), true);
        assert!(may(&visible, "drafts.a"));
        assert!(!may(&visible, "a"));
    }
}
