//! A listener's view of one project's access generation and of its user's
//! sessions ([`AccessChanges`], from [`AccessGenerations::follow`]): it is
//! told when the generation moves or one of the user's sessions stops
//! authenticating, to re-authorize, and when the node stops following the
//! project, to end.
//!
//! [`AccessGenerations::follow`]: super::AccessGenerations::follow

use liberty_store::AccessGeneration;
use tokio::sync::watch;

/// Why a listener's [`AccessChanges::changed`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessChange {
    /// The project's access generation moved, or one of the listener's
    /// user's sessions ended: re-authorize.
    Moved,
    /// The node stopped following the project (it was deleted, or the
    /// node's view is gone): the listener cannot be re-authorized again,
    /// so it must end.
    Unfollowed,
}

/// A listener's subscription to one project's access generation and, for
/// a session's listener, to the end of its user's sessions.
#[derive(Debug)]
pub struct AccessChanges {
    project: watch::Receiver<AccessGeneration>,
    sessions: Option<watch::Receiver<()>>,
}

impl AccessChanges {
    pub(super) fn new(
        project: watch::Receiver<AccessGeneration>,
        sessions: Option<watch::Receiver<()>>,
    ) -> Self {
        Self { project, sessions }
    }

    /// Makes the next [`Self::changed`] answer at once, so a listener
    /// checks its access as soon as it starts (a change between its
    /// authentication and this subscription is not missed).
    pub fn check_now(&mut self) {
        self.project.mark_changed();
    }

    /// Waits for the next change of the project's access generation or of
    /// the user's sessions.
    pub async fn changed(&mut self) -> AccessChange {
        // A `changed` fails only when its sender is gone: the node dropped
        // the project, or its whole view, which is the `Unfollowed`
        // outcome itself. The user's channel outlives its receivers.
        let moved = match &mut self.sessions {
            None => self.project.changed().await,
            Some(sessions) => tokio::select! {
                moved = self.project.changed() => moved,
                ended = sessions.changed() => ended,
            },
        };
        if moved.is_ok() {
            AccessChange::Moved
        } else {
            AccessChange::Unfollowed
        }
    }
}
