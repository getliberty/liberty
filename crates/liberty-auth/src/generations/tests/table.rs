//! The in-memory source the generation tests run over.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use liberty_core::{AuthLimits, ProjectId};
use liberty_store::{AccessGeneration, StoreError};
use uuid::Uuid;

use crate::generations::{
    AccessGenerations, GenerationSource, GenerationsFuture, LiveSessionsFuture,
};

/// An in-memory `projects.access_generation` and `public.sessions` that
/// counts its reads and can fail them, or never answer them. Every session
/// is live until ended.
#[derive(Clone, Default)]
pub(super) struct Table {
    pub(super) rows: Arc<Mutex<HashMap<ProjectId, i64>>>,
    pub(super) ended: Arc<Mutex<HashSet<Uuid>>>,
    pub(super) reads: Arc<AtomicUsize>,
    pub(super) session_reads: Arc<AtomicUsize>,
    pub(super) failing: Arc<AtomicBool>,
    pub(super) hanging: Arc<AtomicBool>,
}

impl Table {
    pub(super) fn with(projects: &[&str]) -> Self {
        let table = Self::default();
        for project in projects {
            table.set(project, 0);
        }
        table
    }

    pub(super) fn set(&self, project: &str, generation: i64) {
        self.rows
            .lock()
            .unwrap()
            .insert(project.parse().unwrap(), generation);
    }

    pub(super) fn delete(&self, project: &str) {
        self.rows
            .lock()
            .unwrap()
            .remove(&project.parse::<ProjectId>().unwrap());
    }

    pub(super) fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl GenerationSource for Table {
    fn generations<'a>(&'a self, projects: &'a [ProjectId]) -> GenerationsFuture<'a> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.hanging.load(Ordering::SeqCst) {
            return Box::pin(std::future::pending());
        }
        let answer = if self.failing.load(Ordering::SeqCst) {
            Err(StoreError::ProjectNotFound)
        } else {
            let rows = self.rows.lock().unwrap();
            Ok(projects
                .iter()
                .filter_map(|p| rows.get(p).map(|g| (p.clone(), AccessGeneration::new(*g))))
                .collect())
        };
        Box::pin(std::future::ready(answer))
    }

    fn live_sessions<'a>(&'a self, sessions: &'a [Uuid]) -> LiveSessionsFuture<'a> {
        self.session_reads.fetch_add(1, Ordering::SeqCst);
        if self.hanging.load(Ordering::SeqCst) {
            return Box::pin(std::future::pending());
        }
        let answer = if self.failing.load(Ordering::SeqCst) {
            Err(StoreError::ProjectNotFound)
        } else {
            let ended = self.ended.lock().unwrap();
            Ok(sessions
                .iter()
                .filter(|id| !ended.contains(id))
                .copied()
                .collect())
        };
        Box::pin(std::future::ready(answer))
    }
}

pub(super) fn p(id: &str) -> ProjectId {
    id.parse().unwrap()
}

pub(super) fn view(table: &Table) -> AccessGenerations {
    AccessGenerations::new(table.clone(), &AuthLimits::DEFAULT)
}
