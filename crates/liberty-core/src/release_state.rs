//! The lifecycle state of a content release document (`_.releases.<id>`).

use serde::{Deserialize, Serialize};

/// The `state` field of a `system.release` document.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::Display,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "camelCase")]
pub enum ReleaseState {
    /// Editable and accepting document versions.
    Active,
    /// Transitioning to [`Self::Scheduled`].
    Scheduling,
    /// Frozen and waiting for `publishAt`.
    Scheduled,
    /// Transitioning back from [`Self::Scheduled`] to [`Self::Active`].
    Unscheduling,
    /// Transitioning to [`Self::Published`].
    Publishing,
    /// Published; versions applied and removed, kept as a historical record.
    Published,
    /// Transitioning to [`Self::Archived`].
    Archiving,
    /// Archived; versions removed from live queries, restorable from history.
    Archived,
    /// Transitioning from [`Self::Archived`] back to [`Self::Active`].
    Unarchiving,
}

impl ReleaseState {
    /// Every release state, in lifecycle order.
    pub const ALL: [Self; 9] = [
        Self::Active,
        Self::Scheduling,
        Self::Scheduled,
        Self::Unscheduling,
        Self::Publishing,
        Self::Published,
        Self::Archiving,
        Self::Archived,
        Self::Unarchiving,
    ];

    /// The wire spelling of this state.
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// Whether an action is refused because a transition is in flight.
    pub const fn is_transient(self) -> bool {
        matches!(
            self,
            Self::Scheduling
                | Self::Unscheduling
                | Self::Publishing
                | Self::Archiving
                | Self::Unarchiving
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_state_round_trips_serde_and_display() {
        for state in ReleaseState::ALL {
            let json = serde_json::to_string(&state).unwrap();
            assert_eq!(json, format!("\"{}\"", state.as_str()));
            assert_eq!(state.to_string(), state.as_str());
            let decoded: ReleaseState = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, state);
        }
    }

    #[test]
    fn transient_states_are_the_in_flight_ones() {
        for state in [
            ReleaseState::Scheduling,
            ReleaseState::Unscheduling,
            ReleaseState::Publishing,
            ReleaseState::Archiving,
            ReleaseState::Unarchiving,
        ] {
            assert!(state.is_transient(), "{state}");
        }
        for state in [
            ReleaseState::Active,
            ReleaseState::Scheduled,
            ReleaseState::Published,
            ReleaseState::Archived,
        ] {
            assert!(!state.is_transient(), "{state}");
        }
    }
}
