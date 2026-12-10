//! [`AccessRequestPolicy`]: how long an access request stays live, how many
//! one user may hold pending, and who may make one: the one decision table
//! that `access_request.state` answers from and `access_request.create`
//! enforces.
//! Human review: auth.

use std::time::Duration;

use liberty_core::ManagementLimits;
use liberty_store::{AccessRequestKind, AccessRequestStanding};

use crate::command::access_requests::Eligibility;
use crate::error::{Conflict, Error, Result};

/// How access requests behave on this instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AccessRequestPolicy {
    /// How long a request counts: a pending one older than this is stale
    /// (its requester may ask again), a declined one younger than this
    /// blocks asking again.
    pub(crate) lifetime: Duration,
    /// Live pending requests one user may hold across every project.
    pub(crate) max_pending: i64,
}

impl AccessRequestPolicy {
    /// Two weeks: Sanity's request lifetime as Studio derives it
    /// (`@sanity/access-ui` `deriveAccessRequestState.ts`
    /// `REQUEST_LIFETIME_MS`, `types.ts` "less than 2 weeks old";
    /// `useRoleRequestsStatus.tsx` `addWeeks(createdAt, 2)`).
    pub(crate) const DEFAULT: Self = Self {
        lifetime: Duration::from_hours(14 * 24),
        max_pending: ManagementLimits::MAX_PENDING_ACCESS_REQUESTS,
    };

    /// What the request-access screen should offer a user standing as
    /// `standing` (`None`: the project does not exist).
    pub(crate) const fn eligibility(standing: Option<AccessRequestStanding>) -> Eligibility {
        match standing {
            None => Eligibility::ResourceNotAvailable,
            Some(standing) if standing.member => Eligibility::AlreadyMember,
            Some(standing) if standing.pending => Eligibility::Pending,
            Some(standing) if standing.declined => Eligibility::RecentlyDeclined,
            Some(_) => Eligibility::Eligible,
        }
    }

    /// Whether a user standing as `standing` may ask for `kind`: `Ok`, or
    /// the refusal its client shows. A user asks to join a project it is
    /// not a member of, and for a role in one it is.
    pub(crate) fn admits(
        self,
        kind: AccessRequestKind,
        standing: AccessRequestStanding,
    ) -> Result<()> {
        let conflict = match kind {
            AccessRequestKind::Access if standing.member => Some(Conflict::RequesterIsMember),
            AccessRequestKind::Role if !standing.member => Some(Conflict::RequesterNotMember),
            _ if standing.pending => Some(Conflict::RequestPending),
            _ if standing.declined => Some(Conflict::RequestDeclined),
            _ => None,
        };
        if let Some(conflict) = conflict {
            return Err(Error::Conflict(conflict));
        }
        if standing.pending_total >= self.max_pending {
            return Err(Error::TooManyPending {
                limit: self.max_pending,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POLICY: AccessRequestPolicy = AccessRequestPolicy::DEFAULT;

    const CLEAR: AccessRequestStanding = AccessRequestStanding {
        member: false,
        pending: false,
        declined: false,
        pending_total: 0,
    };

    fn conflict(result: Result<()>) -> Option<Conflict> {
        match result {
            Err(Error::Conflict(conflict)) => Some(conflict),
            Ok(()) => None,
            Err(other) => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn access_request_lifetime_is_two_weeks() {
        assert_eq!(POLICY.lifetime, Duration::from_hours(14 * 24));
    }

    #[test]
    fn access_request_eligibility_follows_the_first_matching_state() {
        let member = AccessRequestStanding {
            member: true,
            pending: true,
            ..CLEAR
        };
        let pending = AccessRequestStanding {
            pending: true,
            declined: true,
            ..CLEAR
        };
        let declined = AccessRequestStanding {
            declined: true,
            ..CLEAR
        };
        let cases = [
            (None, Eligibility::ResourceNotAvailable),
            (Some(member), Eligibility::AlreadyMember),
            (Some(pending), Eligibility::Pending),
            (Some(declined), Eligibility::RecentlyDeclined),
            (Some(CLEAR), Eligibility::Eligible),
        ];
        for (standing, expected) in cases {
            assert_eq!(AccessRequestPolicy::eligibility(standing), expected);
        }
    }

    #[test]
    fn access_request_kinds_need_the_matching_membership() {
        let member = AccessRequestStanding {
            member: true,
            ..CLEAR
        };
        let access = AccessRequestKind::Access;
        let role = AccessRequestKind::Role;
        assert_eq!(conflict(POLICY.admits(access, CLEAR)), None);
        assert_eq!(conflict(POLICY.admits(role, member)), None);
        assert_eq!(
            conflict(POLICY.admits(access, member)),
            Some(Conflict::RequesterIsMember)
        );
        assert_eq!(
            conflict(POLICY.admits(role, CLEAR)),
            Some(Conflict::RequesterNotMember)
        );
        let pending = AccessRequestStanding {
            pending: true,
            declined: true,
            ..member
        };
        assert_eq!(
            conflict(POLICY.admits(role, pending)),
            Some(Conflict::RequestPending)
        );
        let declined = AccessRequestStanding {
            declined: true,
            ..CLEAR
        };
        assert_eq!(
            conflict(POLICY.admits(access, declined)),
            Some(Conflict::RequestDeclined)
        );
    }

    #[test]
    fn access_request_limit_counts_live_pending_requests() {
        let at = |pending_total| AccessRequestStanding {
            pending_total,
            ..CLEAR
        };
        let below = POLICY.max_pending - 1;
        assert!(POLICY.admits(AccessRequestKind::Access, at(below)).is_ok());
        assert!(matches!(
            POLICY.admits(AccessRequestKind::Access, at(POLICY.max_pending)),
            Err(Error::TooManyPending { limit }) if limit == POLICY.max_pending
        ));
    }
}
