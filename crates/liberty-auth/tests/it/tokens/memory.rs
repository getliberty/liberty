//! The in-memory token table the authenticator tests read: it counts
//! lookups and records `last_used_at` touches.

use std::future::{Future, ready};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_auth::{TokenSource, token_sha256};
use liberty_core::{ProjectId, RobotId, Timestamp};
use liberty_store::{StoreError, StoredToken};
use uuid::Uuid;

/// An in-memory token table that counts lookups and records touches.
#[derive(Debug, Default)]
pub(crate) struct Table {
    pub(crate) rows: Mutex<Vec<([u8; 32], StoredToken)>>,
    pub(crate) finds: AtomicUsize,
    pub(crate) touched: Mutex<Vec<RobotId>>,
}

impl Table {
    pub(crate) fn with(token: &str, project: &str, role: &str) -> Self {
        let table = Self::default();
        table.insert(token, project, role);
        table
    }

    pub(crate) fn insert(&self, token: &str, project: &str, role: &str) {
        self.insert_with_expiry(token, project, role, None);
    }

    pub(crate) fn insert_with_expiry(
        &self,
        token: &str,
        project: &str,
        role: &str,
        expires_at: Option<Timestamp>,
    ) {
        let stored = StoredToken {
            id: Uuid::now_v7().to_string().parse().unwrap(),
            project: project.parse().unwrap(),
            roles: vec![role.to_owned()],
            label: "ci".to_owned(),
            expires_at,
        };
        self.rows
            .lock()
            .unwrap()
            .push((token_sha256(token), stored));
    }

    pub(crate) fn revoke_all(&self) {
        self.rows.lock().unwrap().clear();
    }

    pub(crate) fn finds(&self) -> usize {
        self.finds.load(Ordering::SeqCst)
    }
}

impl TokenSource for &'static Table {
    fn find(
        &self,
        digest: &[u8; 32],
        project: &ProjectId,
        now: Timestamp,
    ) -> impl Future<Output = Result<Option<StoredToken>, StoreError>> + Send {
        self.finds.fetch_add(1, Ordering::SeqCst);
        let rows = self.rows.lock().unwrap();
        ready(Ok(rows
            .iter()
            .find(|(d, t)| {
                d == digest && t.project == *project && t.expires_at.is_none_or(|exp| exp > now)
            })
            .map(|(_, t)| t.clone())))
    }

    fn touch(&self, ids: &[RobotId]) -> impl Future<Output = Result<(), StoreError>> + Send {
        self.touched.lock().unwrap().extend_from_slice(ids);
        ready(Ok(()))
    }
}
