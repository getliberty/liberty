//! The HTTP families of Sanity's management API: which host serves each and
//! the API version the Sanity CLI sends to it. Routing ignores the version segment; the version is the
//! one a contract case or smoke run sends. Each version is a typed
//! [`ApiVersion`], checked at compile time by `liberty_core::api_version!`.

use liberty_core::ApiVersion;

/// Which host a family's routes are served on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostRoute {
    /// `api.<host>` (`useProjectHostname: false`).
    Global,
    /// `<projectId>.<host>`.
    Project,
    /// Both: the CLI uses one host and Sanity's docs the other, or the
    /// family's routes split between them.
    Both,
}

/// One family of management routes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApiFamily {
    /// `/organizations*`.
    Organizations,
    /// `/projects*` (list and create on the global host, one project on its
    /// own host), `/projects/<p>/roles`.
    Projects,
    /// `/invitations/project/<p>`: the CLI sends it to the global host
    /// (`useGlobalApi: true`), at the projects version.
    Invitations,
    /// `/users/me/grants`.
    Grants,
    /// `/users/me`, `/users/<ids>`.
    Users,
    /// `/datasets*`.
    Datasets,
    /// `/projects/<p>/cors*`.
    Cors,
    /// `/access/**`: robots (tokens) and their roles.
    Access,
    /// `/access/requests/me`, `/access/project/<p>/requests*`: Studio's
    /// access requests, through its project client (project host) and on
    /// the global host alike.
    AccessRequests,
    /// `/apis/graphql*`.
    Graphql,
    /// `/hooks/**`: on the global host in the CLI, the project host in
    /// Sanity's docs.
    Webhooks,
    /// `/auth/*`.
    Auth,
    /// Workspace schema deployments under a project and dataset.
    Schemas,
}

impl ApiFamily {
    /// Every family.
    pub const ALL: [Self; 13] = [
        Self::Organizations,
        Self::Projects,
        Self::Invitations,
        Self::Grants,
        Self::Users,
        Self::Datasets,
        Self::Cors,
        Self::Access,
        Self::AccessRequests,
        Self::Graphql,
        Self::Webhooks,
        Self::Auth,
        Self::Schemas,
    ];

    /// The host that serves this family.
    pub const fn host(self) -> HostRoute {
        match self {
            Self::Organizations
            | Self::Grants
            | Self::Users
            | Self::Cors
            | Self::Access
            | Self::Schemas
            | Self::Invitations
            | Self::Auth => HostRoute::Global,
            Self::Datasets | Self::Graphql => HostRoute::Project,
            Self::Projects | Self::Webhooks | Self::AccessRequests => HostRoute::Both,
        }
    }

    /// The API version path segment the Sanity CLI (`@sanity/cli` 8.39.1)
    /// sends to this family; for a family the CLI never calls, the one
    /// Studio sends.
    pub const fn cli_api_version(self) -> ApiVersion {
        match self {
            Self::Organizations => liberty_core::api_version!(2025, 5, 14),
            Self::Projects | Self::Invitations => liberty_core::api_version!(2025, 9, 22),
            Self::Grants => liberty_core::api_version!(2025, 1, 1),
            Self::Users => liberty_core::api_version!(2025, 8, 30),
            Self::Datasets => liberty_core::api_version!(2025, 9, 16),
            Self::Cors => liberty_core::api_version!(2025, 8, 14),
            Self::Access => liberty_core::api_version!(2025, 7, 11),
            // `@sanity/access-ui` `ACCESS_API_VERSION`; "ask to edit" posts
            // at 2024-09-26 (`RequestPermissionDialog.tsx`).
            Self::AccessRequests => liberty_core::api_version!(2024, 7, 1),
            Self::Graphql => liberty_core::api_version!(2025, 9, 19),
            Self::Webhooks => liberty_core::api_version!(2025, 8, 4),
            Self::Schemas => liberty_core::api_version!(2025, 3, 1),
            Self::Auth => liberty_core::api_version!(2025, 9, 23),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The position of `family` in [`ApiFamily::ALL`]. The match is
    /// exhaustive, so a new family fails to compile until it is placed.
    fn position(family: ApiFamily) -> usize {
        match family {
            ApiFamily::Organizations => 0,
            ApiFamily::Projects => 1,
            ApiFamily::Invitations => 2,
            ApiFamily::Grants => 3,
            ApiFamily::Users => 4,
            ApiFamily::Datasets => 5,
            ApiFamily::Cors => 6,
            ApiFamily::Access => 7,
            ApiFamily::AccessRequests => 8,
            ApiFamily::Graphql => 9,
            ApiFamily::Webhooks => 10,
            ApiFamily::Auth => 11,
            ApiFamily::Schemas => 12,
        }
    }

    #[test]
    fn all_lists_every_family_once() {
        for (index, family) in ApiFamily::ALL.into_iter().enumerate() {
            assert_eq!(position(family), index, "{family:?}");
        }
    }
}
