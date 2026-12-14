//! Console history: one background fill per fixed window/metric pair. No network
//! operation or wait for a fill runs in the management transaction.
//! Human review: outbound transport and the shared instance-wide cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use http::{Request, header::AUTHORIZATION};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::TokioExecutor,
};
use liberty_manage::instance::{
    HistoryMetric, HistoryPoint, HistoryResult, HistoryStatus, HistoryWindow, MetricsHistoryReader,
    ProjectUsage,
};
use serde_json::Value;
use time::OffsetDateTime;
use tokio::sync::Semaphore;
use tokio::time::{Instant, timeout};

use super::promql;
use crate::config::HistorySource;
use crate::oidc::public_tls;

#[cfg(test)]
mod tests;

const TIMEOUT: Duration = Duration::from_secs(5);
/// Pending placeholders expire right after the bounded fetch timeout so a cancelled
/// or panicked task cannot wedge a metric slot for a full cache TTL.
const PENDING_TTL: Duration = Duration::from_secs(6);
/// Keep successful and unavailable answers for one UTC minute of query resolution.
/// Any window, including a month, can pick up a new observation at that cadence.
const TTL: Duration = Duration::from_mins(1);
const MAX_BYTES: usize = 1 << 20;

/// Bound client buffers and cache cardinality independently of tenant count.
const MAX_FETCHES: usize = 16;
const MAX_ENTRIES: usize = 512;

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Instance(HistoryWindow, HistoryMetric),
    Project(ProjectUsage, i64),
}

impl Key {
    fn window(&self) -> HistoryWindow {
        match self {
            Self::Instance(window, _) => *window,
            Self::Project(usage, _) => usage.window,
        }
    }

    fn range(&self, now: i64) -> Range {
        let window = self.window();
        let previous = matches!(self, Self::Project(usage, _) if usage.previous);
        let end = if previous {
            now - i64::from(window.seconds())
        } else {
            now
        };
        Range::new(window, end)
    }
}

struct Entry {
    result: HistoryResult,
    expires: Instant,
}

#[derive(Clone)]
pub(crate) struct HistoryReader {
    client: Client<HttpsConnector<HttpConnector>, Body>,
    source: Arc<HistorySource>,
    cache: Arc<Mutex<HashMap<Key, Entry>>>,
    slots: Arc<Semaphore>,
}

impl MetricsHistoryReader for HistoryReader {
    fn history(&self, window: HistoryWindow, metric: HistoryMetric) -> HistoryResult {
        self.lookup(Key::Instance(window, metric))
    }

    fn project_history(&self, usage: ProjectUsage, created_at: i64) -> HistoryResult {
        self.lookup(Key::Project(usage, created_at))
    }
}

impl HistoryReader {
    fn lookup(&self, key: Key) -> HistoryResult {
        let window = key.window();
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if let Some(entry) = cache.get(&key)
            && entry.expires > now
        {
            return entry.result.clone();
        }
        let result = HistoryResult {
            status: HistoryStatus::Pending,
            points: Vec::new(),
            step_seconds: window.step_seconds(),
        };
        // Coalesce hits before taking a slot. Never queue unbounded work
        // inside or behind a management request.
        let Ok(permit) = self.slots.clone().try_acquire_owned() else {
            return HistoryResult {
                status: HistoryStatus::Unavailable,
                ..result
            };
        };
        if cache.len() >= MAX_ENTRIES {
            cache.retain(|_, entry| entry.expires > now);
            if cache.len() >= MAX_ENTRIES {
                return HistoryResult {
                    status: HistoryStatus::Unavailable,
                    ..result
                };
            }
        }
        // A cancelled task must not leave the key permanently pending.
        let expires = now + PENDING_TTL;
        cache.insert(
            key.clone(),
            Entry {
                result: result.clone(),
                expires,
            },
        );
        drop(cache);
        let reader = self.clone();
        tokio::spawn(async move {
            reader.fill(key, expires).await;
            drop(permit);
        });
        result
    }

    pub(crate) fn new(source: HistorySource) -> Result<Self, rustls::Error> {
        // The configured URL is the only destination. Hyper never follows redirects.
        let tls = HttpsConnectorBuilder::new().with_tls_config(public_tls()?);
        let connector = if source.endpoint.scheme() == "https" {
            tls.https_only().enable_http1().build()
        } else {
            tls.https_or_http().enable_http1().build()
        };
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            source: Arc::new(source),
            cache: Arc::default(),
            slots: Arc::new(Semaphore::new(MAX_FETCHES)),
        })
    }

    async fn fill(self, key: Key, expires: Instant) {
        let range = key.range(OffsetDateTime::now_utc().unix_timestamp());
        let reply = timeout(TIMEOUT, self.fetch(&key, &range)).await;
        let (status, points) = match reply.map_err(Failure::Timeout).flatten() {
            Ok(points) => (HistoryStatus::Ready, points),
            Err(reason) => {
                tracing::error!(%reason, "metrics history query failed");
                (HistoryStatus::Unavailable, Vec::new())
            }
        };
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = cache.get_mut(&key)
            && entry.expires == expires
        {
            entry.result.status = status;
            entry.result.points = points;
            entry.expires = Instant::now() + TTL;
        }
    }

    async fn fetch(&self, key: &Key, range: &Range) -> Result<Vec<HistoryPoint>, Failure> {
        let query = match key {
            Key::Instance(window, metric) => promql::query(*metric, *window, &self.source.job),
            Key::Project(usage, _) => promql::usage(usage, &self.source.job),
        };
        let mut url = self.source.endpoint.clone();
        url.query_pairs_mut()
            .append_pair("query", &query)
            .append_pair("start", &range.start.to_string())
            .append_pair("end", &range.end.to_string())
            .append_pair("step", &range.step.to_string());
        let mut request = Request::get(url.as_str()).body(Body::empty())?;
        if let Some(header) = &self.source.authorization {
            request.headers_mut().insert(AUTHORIZATION, header.clone());
        }
        let response = self.client.request(request).await?;
        if !response.status().is_success() {
            return Err(Failure::Status(response.status()));
        }
        let body = to_bytes(Body::new(response.into_body()), MAX_BYTES).await?;
        let mut points = range.decode(&serde_json::from_slice(&body)?)?;
        // Never attribute samples from a previous incarnation of the ID.
        if let Key::Project(_, created_at) = key {
            let cutoff = *created_at + i64::try_from(promql::lookback(range.step))?;
            for point in points.iter_mut().take_while(|point| point.at <= cutoff) {
                point.value = None;
            }
        }
        Ok(points)
    }
}

/// Only Display is logged. Keep the error chain private: it can carry
/// URLs, queries or upstream response text.
#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("request construction")]
    Request(#[from] http::Error),
    #[error("request timeout")]
    Timeout(#[from] tokio::time::error::Elapsed),
    #[error("transport")]
    Transport(#[from] hyper_util::client::legacy::Error),
    #[error("HTTP {0}")]
    Status(http::StatusCode),
    #[error("oversized or incomplete response")]
    Body(#[from] axum::Error),
    #[error("invalid range matrix")]
    Matrix,
    #[error("invalid JSON response")]
    Json(#[from] serde_json::Error),
    #[error("invalid observation")]
    Value(#[from] std::num::ParseFloatError),
    #[error("invalid observation index")]
    Index(#[from] std::num::TryFromIntError),
}

struct Range {
    start: i64,
    end: i64,
    step: u32,
}

impl Range {
    fn new(window: HistoryWindow, now: i64) -> Self {
        let step = window.step_seconds();
        // Align the last point to the minute, not a coarse bucket boundary:
        // a new installation should appear immediately even on the month view.
        let end = now - now.rem_euclid(time::Duration::minutes(1).whole_seconds());
        Self {
            start: end - i64::from(window.seconds()),
            end,
            step,
        }
    }

    /// The query aggregates to one series. Build the inclusive grid in O(slots +
    /// observations), preserving missing slots, including leading and trailing gaps.
    fn decode(&self, body: &Value) -> Result<Vec<HistoryPoint>, Failure> {
        let data = &body["data"];
        if body["status"] != "success" || data["resultType"] != "matrix" {
            return Err(Failure::Matrix);
        }
        let mut points: Vec<_> = (self.start..=self.end)
            .step_by(self.step as usize)
            .map(|at| HistoryPoint { at, value: None })
            .collect();
        let series = data["result"].as_array().ok_or(Failure::Matrix)?;
        let rows = match series.as_slice() {
            [] => return Ok(points),
            [item] => item["values"].as_array().ok_or(Failure::Matrix)?,
            _ => return Err(Failure::Matrix),
        };
        let mut previous = None;
        for row in rows {
            let [stamp, value] = row.as_array().ok_or(Failure::Matrix)?.as_slice() else {
                return Err(Failure::Matrix);
            };
            let at = stamp.as_i64().ok_or(Failure::Matrix)?;
            if !(self.start..=self.end).contains(&at) || previous.is_some_and(|last| at <= last) {
                return Err(Failure::Matrix);
            }
            previous = Some(at);
            let slot = (at - self.start) / i64::from(self.step);
            let point = &mut points[usize::try_from(slot)?];
            if point.at != at {
                return Err(Failure::Matrix);
            }
            let value = value.as_str().ok_or(Failure::Matrix)?.parse::<f64>()?;
            point.value = value.is_finite().then_some(value);
        }
        Ok(points)
    }
}
