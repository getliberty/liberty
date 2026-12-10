//! [`InvitationPolicy`]: how long an invitation's code accepts, and who may
//! accept with it ([`Acceptance`]). One value, [`InvitationPolicy::DEFAULT`],
//! until the owner decides whether an instance may configure it.
//! Human review: auth.

use std::time::Duration;

/// Who may accept an invitation with its code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Acceptance {
    /// Only a signed-in user whose e-mail address is the invited one
    /// (case-insensitively): a leaked link alone joins no one.
    InvitedAddress,
    /// Any signed-in user presenting the code.
    #[expect(
        dead_code,
        reason = "the looser choice of the open owner decision, kept typed until it is made"
    )]
    CodeHolder,
}

impl Acceptance {
    /// Whether the accepting user's address must equal the invited one.
    pub(crate) const fn email_must_match(self) -> bool {
        matches!(self, Self::InvitedAddress)
    }
}

/// How invitations behave on this instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvitationPolicy {
    /// How long a code accepts after it is issued or reissued.
    pub(crate) valid_for: Duration,
    /// Who may accept.
    pub(crate) acceptance: Acceptance,
}

impl InvitationPolicy {
    /// Require a recent Console password login before delegating instance access.
    pub(crate) fn recent_admin_login(
        login: Option<liberty_core::Timestamp>,
        now: liberty_core::Timestamp,
    ) -> bool {
        let Some(login) = login else { return false };
        let age = now.to_offset_date_time() - login.to_offset_date_time();
        !age.is_negative() && age < Duration::from_mins(10)
    }

    /// unverified: Sanity documents neither an invitation's lifetime nor
    /// whether its link is bound to the address; until the owner decides,
    /// a week, and the stricter [`Acceptance::InvitedAddress`].
    pub(crate) const DEFAULT: Self = Self {
        valid_for: Duration::from_hours(7 * 24),
        acceptance: Acceptance::InvitedAddress,
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use liberty_core::Timestamp;

    #[test]
    fn invitations_default_to_the_stricter_acceptance() {
        assert_eq!(
            InvitationPolicy::DEFAULT.acceptance,
            Acceptance::InvitedAddress
        );
        assert!(Acceptance::InvitedAddress.email_must_match());
    }

    #[test]
    fn delegated_admin_requires_a_recent_login() {
        let at = Timestamp::from_micros(0).unwrap();
        let allowed = |seconds: i64| {
            InvitationPolicy::recent_admin_login(
                Some(at),
                Timestamp::from_micros(seconds * 1_000_000).unwrap(),
            )
        };
        assert!(allowed(0));
        assert!(allowed(599));
        assert!(!allowed(600));
        assert!(!allowed(-1));
        assert!(!InvitationPolicy::recent_admin_login(None, at));
    }
}
