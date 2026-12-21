//! Non-negative slices of a stream (`base[start...end]`): a [`Window`]
//! over the positions as they pass, and a scan of `*` that asks its source
//! for the slice (`eval::pushdown`). `O(end)` positions passed, a step
//! each, skipped ones included.

use super::traverse;
use crate::Error;
use crate::eval::pushdown::{PushedScan, slice};
use crate::eval::{Consumer, Evaluator, Flow, Scope, Sink};
use crate::ir::Node;
use crate::pipe::leading;
use crate::source::{DocumentSource, Slice};
use crate::value::Value;

/// Positions `start..end` (non-negative) of a stream: the slice of
/// `base[start...end]` as its elements pass.
pub(crate) struct Window {
    /// Positions passed so far: the next one's.
    passed: usize,
    start: usize,
    end: usize,
}

impl Window {
    /// The window of `[start...end]`; `None` when a bound is negative (or
    /// beyond any position), which needs the length.
    pub(crate) fn new(start: i64, end: i64) -> Option<Self> {
        Some(Self {
            passed: 0,
            start: usize::try_from(start).ok()?,
            end: usize::try_from(end).ok()?,
        })
    }

    /// Streams the elements of `base` in the window to `sink`; a scan of
    /// `*` asks its source for the window's slice ([`scanned`]).
    pub(crate) fn stream<'s, S: DocumentSource + ?Sized>(
        mut self,
        ev: &mut Evaluator<'s, S>,
        base: &Node,
        this: &Value,
        scope: &Scope<'_>,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<bool, Error> {
        if let Some(scan) = PushedScan::of(base) {
            return scanned(ev, scan, Some(self), scope, sink);
        }
        match leading(ev, base, self.end, scope)? {
            Some(Value::Array(items)) => {
                for item in items.iter() {
                    if self.offer(ev, item.clone(), sink)?.is_break() {
                        break;
                    }
                }
                Ok(true)
            }
            Some(_) => Ok(false),
            None => {
                let mut offer = |ev: &mut Evaluator<'s, S>, item| self.offer(ev, item, sink);
                traverse::stream(ev, base, this, scope, &mut offer, Consumer::MayStop)
            }
        }
    }

    /// The slice a source may apply for this window.
    pub(crate) fn slice(&self) -> Option<Slice> {
        slice(self.start, self.end)
    }

    /// Hands the next element to `sink` when its position is in the
    /// window; breaks once the window is passed.
    pub(crate) fn offer<'s, S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'s, S>,
        item: Value,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<Flow, Error> {
        self.offer_at(ev, self.passed, item, sink)
    }

    /// [`offer`](Self::offer) for the element at `position` (at least the
    /// next one's): the positions before it, which a source skipped, are
    /// passed too ([`pass_to`](Self::pass_to)). A step per position passed,
    /// skipped ones included: the base may be a value built once and sliced
    /// per document.
    pub(crate) fn offer_at<'s, S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'s, S>,
        position: usize,
        item: Value,
        sink: &mut Sink<'_, 's, S>,
    ) -> Result<Flow, Error> {
        if position >= self.end {
            return Ok(Flow::Break(()));
        }
        self.pass_to(ev, position.saturating_add(1))?;
        let flow = if position >= self.start {
            sink(ev, item)?
        } else {
            Flow::Continue(())
        };
        Ok(if self.passed >= self.end {
            Flow::Break(())
        } else {
            flow
        })
    }

    /// Passes every position before `position` (up to the window's end)
    /// not passed yet: those a source skipped, also when it sent nothing
    /// after them. A step each, as [`offer`](Self::offer) charges.
    pub(crate) fn pass_to<S: DocumentSource + ?Sized>(
        &mut self,
        ev: &mut Evaluator<'_, S>,
        position: usize,
    ) -> Result<(), Error> {
        let position = position.min(self.end);
        if position > self.passed {
            ev.visit(position - self.passed)?;
            self.passed = position;
        }
        Ok(())
    }
}

/// Streams a scan of `*`, limited to `window` if given, pushing the filter,
/// the order and the window's slice to the source (`eval::pushdown`). The
/// scan tells each document's position, so a slice the source applied is
/// not applied again, and its skipped positions are charged as passed.
pub(crate) fn scanned<'s, S: DocumentSource + ?Sized>(
    ev: &mut Evaluator<'s, S>,
    scan: PushedScan<'_>,
    window: Option<Window>,
    scope: &Scope<'_>,
    sink: &mut Sink<'_, 's, S>,
) -> Result<bool, Error> {
    let slice = window.as_ref().and_then(Window::slice);
    let mut window = window;
    let passed = scan.stream(
        ev,
        slice,
        scope,
        &mut |ev, item, position| match &mut window {
            Some(window) => window.offer_at(ev, position, item, sink),
            None => sink(ev, item),
        },
    )?;
    if let Some(window) = &mut window {
        window.pass_to(ev, passed)?;
    }
    Ok(true)
}
