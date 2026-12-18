//! The one table from an `@sanity/client` feature to the milestone that
//! delivers it (`docs/roadmap.md`). `client-unit` finds a request's feature
//! from its route (`route.rs`), `client-integration` from its test group;
//! both seed their expectations from here. The milestones themselves are
//! `expectations::Milestone`, the one vocabulary.

pub(in crate::suites) use crate::expectations::Milestone;

/// The numbered milestones the table names.
const M1: Milestone = Milestone::Numbered(1);
const M2: Milestone = Milestone::Numbered(2);
const M3: Milestone = Milestone::Numbered(3);
const M4: Milestone = Milestone::Numbered(4);
const M5: Milestone = Milestone::Numbered(5);

/// What a request or test exercises, at the grain the roadmap plans it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::suites) enum Feature {
    /// Behaviour of the client alone (e.g. aborting before sending).
    ClientOnly,
    /// `GET`/`POST /data/query`, including content source maps.
    Query,
    /// `GET /data/doc`.
    Doc,
    /// `/ping`, `/data/ping`.
    Ping,
    /// `GET /check/cors`.
    CorsCheck,
    /// `/users/…`.
    Users,
    /// `/projects…` (control plane).
    Projects,
    /// `/datasets…`, including embeddings settings.
    Datasets,
    /// `POST /data/mutate`.
    Mutate,
    /// `POST /data/actions` with document actions (create, edit, publish,
    /// unpublish, discard, delete, replace draft).
    DocumentActions,
    /// `GET /data/listen`.
    Listen,
    /// `GET /data/live/events` (the live content API).
    Live,
    /// `POST /assets/images|files`.
    Assets,
    /// Document versions and their actions (`sanity.action.document.version.*`).
    Versions,
    /// Content releases.
    Releases,
    /// Content variants (`sanity.action.document.variant.*`,
    /// `sanity.action.variant.*`).
    Variants,
    /// `/collaboration/comments`.
    Comments,
    /// `/agent/action/…`.
    AgentActions,
    /// `/context/…` (agent knowledge bases and organisations).
    AgentContext,
    /// `/media-libraries/…`.
    MediaLibrary,
    /// `/canvases/…`.
    Canvases,
    /// `/dashboards/…`.
    Dashboards,
    /// `/functions/…`.
    Functions,
}

impl Feature {
    /// The milestone that delivers the feature: `docs/roadmap.md`, its
    /// `@sanity/client` column and "Delivers" cells.
    pub(in crate::suites) fn milestone(self) -> Milestone {
        match self {
            Self::ClientOnly
            | Self::Query
            | Self::Doc
            | Self::Ping
            | Self::CorsCheck
            | Self::Users
            | Self::Projects
            | Self::Datasets => M1,
            Self::Mutate | Self::DocumentActions => M2,
            Self::Listen | Self::Live => M3,
            Self::Assets => M4,
            Self::Versions | Self::Releases | Self::Variants | Self::Comments => M5,
            // No roadmap milestone plans these. Media Library and Canvas are
            // v1 non-goals (design spec §2; M5 plan Q2).
            Self::AgentActions
            | Self::AgentContext
            | Self::Dashboards
            | Self::Functions
            | Self::MediaLibrary
            | Self::Canvases => Milestone::Later,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Feature, Milestone};

    #[test]
    fn reasons_are_the_expectation_format() {
        assert_eq!(Feature::Mutate.milestone().reason(), "milestone: M2");
        assert_eq!(Feature::Listen.milestone().reason(), "milestone: M3");
        assert_eq!(Feature::Versions.milestone(), Milestone::Numbered(5));
        assert_eq!(Feature::Functions.milestone().reason(), "milestone: Later");
    }

    #[test]
    fn media_library_and_canvas_are_later_as_v1_non_goals() {
        for feature in [Feature::MediaLibrary, Feature::Canvases] {
            assert_eq!(feature.milestone(), Milestone::Later, "{feature:?}");
        }
    }
}
