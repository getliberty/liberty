//! A command's [`Shape`]: one [`Handler`] for every command of one kind,
//! written once. A [`Shaped`] command names its shape and gets its handler
//! from the shape: a catalog read ([`ReadCommand`], shape [`Reading`]), a
//! removal of one row (`removal`) or a member's role change
//! (`access::roster`). A command of no shape implements [`Handler`]
//! itself. A shape is a type rather than a blanket `Handler` impl per kind
//! because two blanket impls of one trait would overlap.

use std::future::{Future, ready};
use std::num::NonZeroU8;

use futures_util::future::BoxFuture;

use crate::audit::{Change, Subject};
use crate::catalog::Command;
use crate::error::{Error, Result};
use crate::service::confirm::RowIdentity;
use crate::service::handler::{Applied, Call, Handler, Validate, target_gone};
use crate::service::port::ManageTx;

/// The behaviour of every command `C` of one kind: [`Handler`]'s methods,
/// with the command passed in.
pub(crate) trait Shape<C: Command> {
    /// [`Handler::subject`].
    fn subject(command: &C) -> Subject;

    /// [`Handler::plan`].
    fn plan(command: &C) -> Result<Change>;

    /// [`Handler::preview`]; the default is [`plan`](Self::plan).
    fn preview(
        command: &C,
        _call: &Call<'_>,
        _tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Change>> + Send {
        ready(Self::plan(command))
    }

    /// [`Handler::identity`]; the default, for a shape that deletes
    /// nothing, is `Error::NotImplemented`.
    fn identity(
        _command: &C,
        _call: &Call<'_>,
        _tx: &mut ManageTx,
    ) -> impl Future<Output = Result<RowIdentity>> + Send {
        ready(Err(Error::NotImplemented {
            command: C::ENTRY.name(),
        }))
    }

    /// [`Handler::apply`].
    fn apply(
        command: C,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Applied<C::Output>>> + Send;
}

/// A command whose [`Handler`] is its [`Shape`]'s.
pub(crate) trait Shaped: Command + Validate {
    /// Its shape.
    type Shape: Shape<Self>;
}

impl<C: Shaped> Handler for C {
    fn subject(&self) -> Subject {
        C::Shape::subject(self)
    }

    fn plan(&self) -> Result<Change> {
        C::Shape::plan(self)
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(C::Shape::preview(self, call, tx))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(C::Shape::identity(self, call, tx))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Self::Output>>> {
        Box::pin(C::Shape::apply(self, call, tx))
    }
}

/// A read: it changes nothing, and even in dry-run mode the pipeline
/// returns its actual result. Its input schema and target admission
/// validate it, unless the read itself refuses (a page out of bounds).
pub(crate) trait ReadCommand: Command + Validate {
    /// What it reads: the audit row's target. The default is the
    /// command's target.
    fn reads(&self) -> Subject {
        self.target().into()
    }

    /// The answer. A store error naming a target the store no longer finds
    /// is answered as that target's `NotFound` ([`target_gone`]).
    fn read(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Self::Output>> + Send;
}

/// The most rows one page of a list read answers.
pub(crate) const LARGEST_PAGE: NonZeroU8 = NonZeroU8::MAX;

/// The page size a list read's `limit` asks for: [`LARGEST_PAGE`] when it
/// names none.
pub(crate) fn page_limit(limit: Option<NonZeroU8>) -> NonZeroU8 {
    limit.unwrap_or(LARGEST_PAGE)
}

/// The shape of a [`ReadCommand`]: it changes nothing.
pub(crate) struct Reading;

impl<C: ReadCommand> Shape<C> for Reading {
    fn subject(command: &C) -> Subject {
        command.reads()
    }

    fn plan(_command: &C) -> Result<Change> {
        Ok(Change::default())
    }

    async fn apply(command: C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<C::Output>> {
        let output = command.read(call, tx).await.map_err(|error| match error {
            Error::Store(store) => target_gone(store),
            other => other,
        })?;
        Ok(Applied {
            output,
            change: Change::default(),
        })
    }
}

impl<C: ReadCommand> Shaped for C {
    type Shape = Reading;
}
