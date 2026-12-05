//! Which reference implementation patch application follows.
//!
//! Every difference between the two has its own named check below, so
//! each one can be settled (and changed) on its own once its
//! reference-oracle case has been run.

/// The behaviour patch application follows where the two references
/// differ. See the crate documentation for the list of differences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Semantics {
    /// Exactly `@sanity/mutator` 6.26.0, quirks included: what Studio
    /// computes for its optimistic updates. Every recorded fixture runs
    /// under this.
    MutatorJs,
    /// Sanity's Content Lake, the server: the default. Where the server's
    /// behaviour is not yet confirmed, the crate documentation says so and
    /// names the reference-oracle case that settles it.
    #[default]
    ContentLake,
}

impl Semantics {
    fn is_content_lake(self) -> bool {
        match self {
            Self::MutatorJs => false,
            Self::ContentLake => true,
        }
    }

    /// Leads that reach the same value are merged so it is visited once,
    /// and an operation changes each target slot once (oracle cases
    /// `distinct-range-lead`, `distinct-union`, `distinct-insert-range`).
    pub(crate) fn visits_each_location_once(self) -> bool {
        self.is_content_lake()
    }

    /// Each matcher keeps the recursive descents (`..`) found on its own
    /// way down, instead of one list shared by the whole walk (oracle case
    /// `distinct-recursive`).
    pub(crate) fn scopes_recursive_descent(self) -> bool {
        self.is_content_lake()
    }

    /// Ranges are clipped to the array (one past its end where `set` and
    /// `insert` can write) before they are expanded (oracle case
    /// `range-clip-set`).
    pub(crate) fn clips_ranges(self) -> bool {
        self.is_content_lake()
    }

    /// `set` runs before `setIfMissing` (oracle case
    /// `order-set-setIfMissing`).
    pub(crate) fn sets_before_set_if_missing(self) -> bool {
        self.is_content_lake()
    }

    /// `inc`/`dec` to a non-finite number is an error instead of `null`
    /// (oracle case `inc-overflow`).
    pub(crate) fn refuses_inc_overflow(self) -> bool {
        self.is_content_lake()
    }

    /// Text after a complete path is a path error instead of ignored
    /// (oracle case `trailing-path-text`).
    pub(crate) fn refuses_trailing_path_text(self) -> bool {
        self.is_content_lake()
    }
}
