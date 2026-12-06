//! Which stored documents a caller may read at all, before any perspective.
//! Document-level filtering lives in [`grant_filter`](super::grant_filter) and
//! SQL pushdown in `pushdown::grant`.

use super::ReadGrant;

/// The read visibility of a caller on a dataset, decided by
/// `liberty_auth::read_access` from identity and ACL mode.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReadAccess {
    /// Every document.
    All,
    /// Only root-path ids (no `.`): anonymous callers on a public dataset
    /// (privacy).
    PublicRootIds,
    /// No document: anonymous callers on a private or custom dataset.
    Nothing,
    /// Restricted by a compiled role read grant (M5-G1/G2a).
    Granted(ReadGrant),
}

impl ReadAccess {
    /// Whether a document with this stored id is unconditionally visible
    /// without inspecting its body.
    ///
    /// Returns `false` for filtered [`ReadGrant`]s (fail-closed): callers with
    /// a document body must use [`allows_doc`](Self::allows_doc) or
    /// [`allows_json_body`](Self::allows_json_body).
    pub fn allows(&self, id: &str) -> bool {
        match self {
            Self::All => true,
            Self::PublicRootIds => !id.contains('.'),
            Self::Nothing => false,
            Self::Granted(grant) => grant.is_allow_all(),
        }
    }

    /// Whether no document can ever be visible under this access (the
    /// api's choice of compiled-query cache for such a caller).
    pub fn allows_nothing(&self) -> bool {
        match self {
            Self::Nothing => true,
            Self::Granted(grant) => grant.is_deny_all(),
            Self::All | Self::PublicRootIds => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReadAccess;
    use crate::documents::ReadGrant;

    #[test]
    fn public_access_sees_root_ids_only() {
        assert!(ReadAccess::All.allows("drafts.a"));
        assert!(ReadAccess::PublicRootIds.allows("a"));
        assert!(!ReadAccess::PublicRootIds.allows("drafts.a"));
        assert!(!ReadAccess::PublicRootIds.allows("_.releases.r"));
        assert!(!ReadAccess::Nothing.allows("a"));
        assert!(ReadAccess::Granted(ReadGrant::allow_all()).allows("drafts.a"));
        assert!(!ReadAccess::Granted(ReadGrant::deny_all()).allows("a"));
        assert!(ReadAccess::Granted(ReadGrant::deny_all()).allows_nothing());
        assert!(!ReadAccess::Granted(ReadGrant::allow_all()).allows_nothing());
    }
}
