//! [`PresenceSession`]: RAII guard for one authenticated WebSocket connection.
//!
//! Tracks every subscription and announced presence session id for a socket,
//! enforces per-socket caps from [`PresenceLimits`](liberty_core::PresenceLimits),
//! stamps the authenticated `user_id` server-side on every event, and
//! guarantees `disconnect` broadcast for every active session on close or drop.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use liberty_core::DatasetScope;
use liberty_wire::presence::{DisconnectPayload, PresenceEvent, StatePayload};

use super::error::PresenceError;
use super::hub::PresenceHub;
use super::subscription::PresenceSubscription;

/// RAII presence session bound to one authenticated user and dataset scope.
pub struct PresenceSession {
    hub: PresenceHub,
    scope: DatasetScope,
    user_id: String,
    subscriptions: HashMap<String, u64>,
    announced_sessions: HashSet<String>,
}

impl PresenceSession {
    pub(super) fn new(hub: PresenceHub, scope: DatasetScope, user_id: String) -> Self {
        Self {
            hub,
            scope,
            user_id,
            subscriptions: HashMap::new(),
            announced_sessions: HashSet::new(),
        }
    }

    /// Authenticated user id stamped onto every outgoing event (`i`).
    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// Dataset scope this session operates in.
    pub fn scope(&self) -> &DatasetScope {
        &self.scope
    }

    /// Registers a new presence subscription on this socket, returning its
    /// server-generated subscription id and event stream.
    pub fn subscribe(&mut self) -> Result<(String, PresenceSubscription), PresenceError> {
        let max = self.hub.limits().max_subscriptions_per_socket;
        if self.subscriptions.len() >= max {
            return Err(PresenceError::TooManySubscriptions { max });
        }
        let (room_id, sub) = self.hub.subscribe(&self.scope);
        let sub_id = format!("p{room_id}");
        self.subscriptions.insert(sub_id.clone(), room_id);
        Ok((sub_id, sub))
    }

    /// Cancels a previously created subscription on this socket. Returns
    /// `false` if `sub_id` is unknown on this socket.
    pub fn unsubscribe(&mut self, sub_id: &str) -> bool {
        let Some(room_id) = self.subscriptions.remove(sub_id) else {
            return false;
        };
        self.hub.remove_subscriber(&self.scope, room_id);
        true
    }

    /// Broadcasts a `state` event with server-stamped `i = self.user_id` and
    /// tracks `session_id` for automatic `disconnect` on close.
    pub async fn announce(
        &mut self,
        session_id: String,
        locations: Vec<serde_json::Value>,
    ) -> Result<(), PresenceError> {
        self.validate_session_id(&session_id)?;
        let max_locations = self.hub.limits().max_locations;
        if locations.len() > max_locations {
            return Err(PresenceError::TooManyLocations {
                count: locations.len(),
                max: max_locations,
            });
        }
        self.check_session_capacity(&session_id)?;
        let event = PresenceEvent::State {
            i: self.user_id.clone(),
            m: StatePayload {
                session_id: session_id.clone(),
                locations,
            },
        };
        self.hub.publish(&self.scope, &event).await?;
        self.announced_sessions.insert(session_id);
        Ok(())
    }

    /// Broadcasts a `rollCall` event with server-stamped `i = self.user_id`
    /// and tracks `session_id` for automatic `disconnect` on close.
    pub async fn roll_call(&mut self, session_id: String) -> Result<(), PresenceError> {
        self.validate_session_id(&session_id)?;
        self.check_session_capacity(&session_id)?;
        let event = PresenceEvent::RollCall {
            i: self.user_id.clone(),
            session: session_id.clone(),
        };
        self.hub.publish(&self.scope, &event).await?;
        self.announced_sessions.insert(session_id);
        Ok(())
    }

    /// Explicitly ends one presence session previously announced on this
    /// socket and broadcasts its `disconnect` event with server-stamped
    /// `i = self.user_id`. Unknown session ids are a no-op so clients cannot
    /// broadcast disconnect events for unannounced ids.
    pub async fn disconnect_session(&mut self, session_id: &str) -> Result<(), PresenceError> {
        self.validate_session_id(session_id)?;
        if !self.announced_sessions.remove(session_id) {
            return Ok(());
        }
        let event = PresenceEvent::Disconnect {
            i: self.user_id.clone(),
            m: DisconnectPayload {
                session: session_id.to_owned(),
            },
        };
        self.hub.publish(&self.scope, &event).await
    }

    /// Updates the authenticated `user_id` after token renewal on an open
    /// socket. If the user changed, disconnects any sessions announced under
    /// the previous user first.
    pub async fn switch_user(&mut self, new_user_id: String) {
        if self.user_id == new_user_id {
            return;
        }
        self.broadcast_all_disconnects().await;
        self.user_id = new_user_id;
    }

    /// Cleanly removes all subscriptions and broadcasts `disconnect` (both
    /// locally and across nodes) for every announced session.
    pub async fn close(mut self) {
        self.clear_subscriptions();
        self.broadcast_all_disconnects().await;
    }

    async fn broadcast_all_disconnects(&mut self) {
        let sessions: Vec<String> = self.announced_sessions.drain().collect();
        for session in sessions {
            let event = PresenceEvent::Disconnect {
                i: self.user_id.clone(),
                m: DisconnectPayload { session },
            };
            if let Err(error) = self.hub.publish(&self.scope, &event).await {
                tracing::warn!(
                    project = %self.scope.project,
                    dataset = %self.scope.dataset,
                    %error,
                    "failed to publish presence disconnect on session close"
                );
            }
        }
    }

    fn clear_subscriptions(&mut self) {
        for (_, room_id) in self.subscriptions.drain() {
            self.hub.remove_subscriber(&self.scope, room_id);
        }
    }

    fn validate_session_id(&self, session_id: &str) -> Result<(), PresenceError> {
        let max = self.hub.limits().max_session_id_bytes;
        if session_id.len() > max {
            return Err(PresenceError::SessionIdTooLong {
                len: session_id.len(),
                max,
            });
        }
        Ok(())
    }

    fn check_session_capacity(&self, session_id: &str) -> Result<(), PresenceError> {
        if self.announced_sessions.contains(session_id) {
            return Ok(());
        }
        let max = self.hub.limits().max_sessions_per_socket;
        if self.announced_sessions.len() >= max {
            return Err(PresenceError::TooManySessions { max });
        }
        Ok(())
    }
}

impl Drop for PresenceSession {
    fn drop(&mut self) {
        self.clear_subscriptions();
        if self.announced_sessions.is_empty() {
            return;
        }
        let sessions: Vec<String> = self.announced_sessions.drain().collect();
        let mut remote_events: Vec<Arc<str>> = Vec::with_capacity(sessions.len());
        for session in sessions {
            let event = PresenceEvent::Disconnect {
                i: self.user_id.clone(),
                m: DisconnectPayload { session },
            };
            match serde_json::to_string(&event) {
                Ok(json) => {
                    let shared: Arc<str> = json.into();
                    self.hub.deliver_local_raw(&self.scope, &shared);
                    remote_events.push(shared);
                }
                Err(error) => {
                    tracing::error!(%error, "failed to serialize disconnect event on drop");
                }
            }
        }
        let transport = self.hub.transport();
        for event_json in remote_events {
            transport.try_publish(&self.scope, event_json);
        }
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::PresenceLimits;
    use serde_json::json;

    use super::*;
    use crate::presence::PresenceRecv;

    fn scope(project: &str, dataset: &str) -> DatasetScope {
        DatasetScope {
            project: project.parse().unwrap(),
            dataset: dataset.parse().unwrap(),
        }
    }

    #[tokio::test]
    async fn fans_out_within_dataset_and_isolates_other_datasets() {
        let hub = PresenceHub::local(PresenceLimits::DEFAULT);
        let scope_a = scope("proj1", "prod");
        let scope_b = scope("proj1", "staging");
        let scope_c = scope("proj2", "prod");

        let mut alice = hub.open_session(scope_a.clone(), "u-alice".into());
        let mut bob = hub.open_session(scope_a.clone(), "u-bob".into());
        let mut charlie = hub.open_session(scope_b, "u-charlie".into());
        let mut dana = hub.open_session(scope_c, "u-dana".into());

        let (_sub_a, mut rx_a) = alice.subscribe().unwrap();
        let (_sub_b, mut rx_b) = bob.subscribe().unwrap();
        let (_sub_c, mut rx_c) = charlie.subscribe().unwrap();
        let (_sub_d, mut rx_d) = dana.subscribe().unwrap();

        alice
            .announce(
                "sess-a".into(),
                vec![json!({"type": "document", "documentId": "doc1", "path": ["title"]})],
            )
            .await
            .unwrap();

        // Both Alice (own echo, filtered client-side by Studio) and Bob receive it.
        let PresenceRecv::Event(ev_a) = rx_a.recv().await else {
            panic!("expected event for alice");
        };
        let PresenceRecv::Event(ev_b) = rx_b.recv().await else {
            panic!("expected event for bob");
        };
        assert_eq!(ev_a, ev_b);
        let parsed: PresenceEvent = serde_json::from_str(&ev_b).unwrap();
        assert!(matches!(parsed, PresenceEvent::State { i, .. } if i == "u-alice"));

        // Other datasets and projects receive nothing.
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), rx_c.recv())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), rx_d.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn slow_subscriber_is_cut_off_without_blocking_peers() {
        let limits = PresenceLimits {
            subscriber_queue: 2,
            ..PresenceLimits::DEFAULT
        };
        let hub = PresenceHub::local(limits);
        let ds = scope("proj1", "prod");

        let mut sender = hub.open_session(ds.clone(), "u-send".into());
        let mut slow = hub.open_session(ds.clone(), "u-slow".into());
        let mut fast = hub.open_session(ds, "u-fast".into());

        let (_sub_slow, mut rx_slow) = slow.subscribe().unwrap();
        let (_sub_fast, mut rx_fast) = fast.subscribe().unwrap();

        for n in 0..5 {
            sender.roll_call(format!("s{n}")).await.unwrap();
            let PresenceRecv::Event(_) = rx_fast.recv().await else {
                panic!("fast subscriber must receive every event");
            };
        }

        // Slow subscriber never drained: cut off immediately as Lagged.
        assert_eq!(rx_slow.recv().await, PresenceRecv::Lagged);
    }

    #[tokio::test]
    async fn dropping_session_automatically_broadcasts_disconnect() {
        let hub = PresenceHub::local(PresenceLimits::DEFAULT);
        let ds = scope("proj1", "prod");

        let mut observer = hub.open_session(ds.clone(), "u-obs".into());
        let (_sub, mut rx) = observer.subscribe().unwrap();

        {
            let mut editor = hub.open_session(ds, "u-ed".into());
            editor.announce("sess-ed".into(), vec![]).await.unwrap();
            let PresenceRecv::Event(_) = rx.recv().await else {
                panic!("expected state event");
            };
            // Drop `editor` without calling `close()` explicitly.
        }

        let PresenceRecv::Event(ev) = rx.recv().await else {
            panic!("expected disconnect event on drop");
        };
        let parsed: PresenceEvent = serde_json::from_str(&ev).unwrap();
        assert_eq!(
            parsed,
            PresenceEvent::Disconnect {
                i: "u-ed".into(),
                m: DisconnectPayload {
                    session: "sess-ed".into(),
                },
            }
        );
    }

    #[tokio::test]
    async fn enforces_subscription_location_and_event_byte_caps() {
        let limits = PresenceLimits {
            max_subscriptions_per_socket: 1,
            max_locations: 1,
            max_event_bytes: 120,
            ..PresenceLimits::DEFAULT
        };
        let hub = PresenceHub::local(limits);
        let mut session = hub.open_session(scope("proj1", "prod"), "u1".into());

        let (sub1, _rx1) = session.subscribe().unwrap();
        assert!(matches!(
            session.subscribe(),
            Err(PresenceError::TooManySubscriptions { max: 1 })
        ));
        assert!(session.unsubscribe(&sub1));
        assert!(!session.unsubscribe(&sub1));

        assert!(matches!(
            session
                .announce("s1".into(), vec![json!({}), json!({})])
                .await,
            Err(PresenceError::TooManyLocations { count: 2, max: 1 })
        ));
        assert!(matches!(
            session
                .announce("s1".into(), vec![json!({"pad": "x".repeat(200)})])
                .await,
            Err(PresenceError::EventTooLarge { .. })
        ));
    }

    #[tokio::test]
    async fn failed_oversized_announce_does_not_consume_slot_or_emit_disconnect() {
        let limits = PresenceLimits {
            max_sessions_per_socket: 1,
            max_event_bytes: 120,
            ..PresenceLimits::DEFAULT
        };
        let hub = PresenceHub::local(limits);
        let ds = scope("proj1", "prod");
        let mut observer = hub.open_session(ds.clone(), "u-obs".into());
        let (_sub, mut rx) = observer.subscribe().unwrap();

        let mut editor = hub.open_session(ds, "u-ed".into());
        assert!(matches!(
            editor
                .announce("s-rejected".into(), vec![json!({"pad": "x".repeat(200)})])
                .await,
            Err(PresenceError::EventTooLarge { .. })
        ));

        // Slot must still be free for a valid session id.
        editor.announce("s-valid".into(), vec![]).await.unwrap();
        let PresenceRecv::Event(_) = rx.recv().await else {
            panic!("expected state event for s-valid");
        };

        // Closing emits disconnect ONLY for s-valid, never for s-rejected.
        editor.close().await;
        let PresenceRecv::Event(ev) = rx.recv().await else {
            panic!("expected disconnect event for s-valid");
        };
        let parsed: PresenceEvent = serde_json::from_str(&ev).unwrap();
        assert_eq!(
            parsed,
            PresenceEvent::Disconnect {
                i: "u-ed".into(),
                m: DisconnectPayload {
                    session: "s-valid".into(),
                },
            }
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), rx.recv())
                .await
                .is_err(),
            "rejected oversized announce must not emit a phantom disconnect"
        );
    }

    #[tokio::test]
    async fn disconnect_session_ignores_unannounced_session_ids() {
        let hub = PresenceHub::local(PresenceLimits::DEFAULT);
        let ds = scope("proj1", "prod");
        let mut observer = hub.open_session(ds.clone(), "u-obs".into());
        let (_sub, mut rx) = observer.subscribe().unwrap();

        let mut editor = hub.open_session(ds, "u-ed".into());
        editor.disconnect_session("never-announced").await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(25), rx.recv())
                .await
                .is_err(),
            "unannounced session id must not broadcast a disconnect event"
        );
    }

    #[tokio::test]
    async fn dropping_session_enqueues_remote_disconnect_synchronously_without_spawning() {
        use std::sync::Mutex;

        use crate::presence::{InboundDeliver, PresenceTransport, PublishFuture};

        #[derive(Debug, Default)]
        struct RecordingTransport {
            published: Mutex<Vec<String>>,
        }

        impl PresenceTransport for RecordingTransport {
            fn publish<'a>(
                &'a self,
                _scope: &'a DatasetScope,
                event_json: Arc<str>,
            ) -> PublishFuture<'a> {
                self.published.lock().unwrap().push(event_json.to_string());
                Box::pin(async { Ok(()) })
            }

            fn try_publish(&self, _scope: &DatasetScope, event_json: Arc<str>) {
                self.published.lock().unwrap().push(event_json.to_string());
            }

            fn spawn_inbound(&self, _deliver: InboundDeliver) -> Option<tokio::task::AbortHandle> {
                None
            }
        }

        let transport = Arc::new(RecordingTransport::default());
        let hub = PresenceHub::with_transport(
            Arc::clone(&transport) as Arc<dyn PresenceTransport>,
            PresenceLimits::DEFAULT,
        );
        let ds = scope("proj1", "prod");
        let mut editor = hub.open_session(ds, "u-ed".into());
        editor.announce("s-drop".into(), vec![]).await.unwrap();
        transport.published.lock().unwrap().clear();

        // Drop without yielding: disconnect must already be handed off
        // synchronously (never deferred to an uncapped `tokio::spawn`).
        drop(editor);
        let after_drop = transport.published.lock().unwrap().clone();
        assert_eq!(
            after_drop.len(),
            1,
            "drop must enqueue remote disconnect synchronously before any yield"
        );
        assert!(after_drop[0].contains("s-drop"), "{after_drop:?}");
    }
}
