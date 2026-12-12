//! The query slots of evaluation: a slot is waited for until the request
//! deadline, and work runs in `spawn_blocking` holding it until it really
//! ends, with a groq deadline that is the request's or the waiting request
//! going away.
//!
//! A slot carries what its work holds besides it (`H`): a query's result
//! memory ([`ResultReservation`]), reserved before the slot and moved with
//! it into the blocking work and back, so a request that goes away while
//! the work still runs frees neither until the work ends (SEC-1). A
//! listener filter's check holds nothing (`()`).

use std::sync::Arc;

use liberty_core::QueryLimits;
use liberty_groq::{Cutoff, Error as GroqError, EvalContext};
use tokio::sync::OwnedSemaphorePermit;

use super::failure::query_error;
use crate::admission::result_memory::{HeldJson, ResultReservation};
use crate::admission::{GateKind, RequestBudget};
use crate::error::ApiError;

/// A query slot, held with the context of the work that runs in it and
/// what that work holds (`H`). Dropping it frees all of them.
pub(super) struct QuerySlot<H = ()> {
    /// Held, never read: dropping it frees the slot.
    _permit: OwnedSemaphorePermit,
    held: H,
    context: EvalContext,
}

impl QuerySlot {
    /// Waits for a query slot until the request deadline (then the
    /// timeout), for work with `context` that holds nothing else.
    pub(super) async fn take(
        budget: &RequestBudget,
        context: EvalContext,
    ) -> Result<Self, ApiError> {
        QuerySlot::holding(budget, context, ()).await
    }
}

impl QuerySlot<ResultReservation> {
    /// Reserves the result memory of one query, then waits for a query
    /// slot, both until the request deadline: memory first, so a slot is
    /// never held idle while finished responses drain.
    pub(super) async fn take_with_result(
        budget: &RequestBudget,
        context: EvalContext,
    ) -> Result<Self, ApiError> {
        let waiting = budget.waiting_gate.enter(GateKind::QuerySlot);
        let reservation = budget.result_memory.reserve(budget).await?;
        let slot = QuerySlot::holding(budget, context, reservation).await;
        drop(waiting);
        slot
    }

    /// The most bytes the result's JSON may take.
    pub(super) fn result_limit(&self) -> u64 {
        self.held.bytes()
    }

    /// `json` plus `extra_bytes` of additional bounded payload (e.g.
    /// `resultSourceMap`), holding their combined length of the result memory;
    /// the slot and the rest of the memory are freed.
    pub(super) fn hold_with_extra(
        self,
        json: String,
        extra_bytes: usize,
    ) -> Result<HeldJson, ApiError> {
        self.held.hold_with_extra(json, extra_bytes)
    }
}

impl<H: Send + 'static> QuerySlot<H> {
    /// The limits the work in this slot runs under.
    pub(super) fn limits(&self) -> &QueryLimits {
        &self.context.limits
    }

    /// Waits for a query slot until the request deadline, for work with
    /// `context` that holds `held`.
    async fn holding(
        budget: &RequestBudget,
        context: EvalContext,
        held: H,
    ) -> Result<Self, ApiError> {
        let permit = budget.query_slots.acquire_for(budget, "query slot").await?;
        Ok(Self {
            _permit: permit,
            held,
            context,
        })
    }

    /// Runs `work` with this slot's context in `spawn_blocking`, holding
    /// the slot and what it carries until it ends (also when the waiting
    /// request is gone), and hands the slot back for the next step. The
    /// context's deadline is the request's, or the waiting request going
    /// away. Return the slot even on GROQ errors so the dataset check
    /// stays admitted. A worker failure aborts the request outright.
    pub(super) async fn run<T: Send + 'static>(
        mut self,
        budget: &RequestBudget,
        text: &str,
        work: impl FnOnce(&EvalContext) -> Result<T, GroqError> + Send + 'static,
    ) -> Result<(Result<T, ApiError>, Self), ApiError> {
        // Dropped (the waiting request gone) or past the request deadline,
        // the evaluation stops.
        let (cutoff, _cancel) = Cutoff::cancellable(budget.deadline.into_std());
        self.context.deadline = Some(Arc::new(cutoff));
        let parent = tracing::Span::current();
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let (outcome, slot) = tokio::task::spawn_blocking(move || {
            tracing::dispatcher::with_default(&dispatch, || {
                parent.in_scope(|| (work(&self.context), self))
            })
        })
        .await?;
        let outcome = outcome.map_err(|error| query_error(error, text, budget.timeout));
        Ok((outcome, slot))
    }
}
