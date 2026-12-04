//! Functions GROQ defines but this engine does not evaluate: `text::`,
//! `media::`, `documents::`, `user::` and `anywhere()`. They resolve and
//! validate like any other function, then fail with [`Error::Unsupported`]
//! (groq-js throws for them too). `text::query(q)` on the right of `match`
//! is not a call: lowering reads it as the pattern `q`
//! (`semantics::text_query`); called anywhere else it is unsupported.

use super::{Call, Library};
use crate::eval::Evaluator;
use crate::ir::{Func, spec};
use crate::source::DocumentSource;
use crate::value::Value;
use crate::{Error, Invariant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UnsupportedFunc {
    Anywhere,
    TextQuery,
    TextSemanticSimilarity,
    MediaAspect,
    DocumentsGet,
    DocumentsIncomingRefCount,
    DocumentsIncomingGlobalReferenceCount,
    UserAttributes,
}

pub(crate) struct UnsupportedLib;

impl Library for UnsupportedLib {
    type Func = UnsupportedFunc;

    fn call<S: DocumentSource + ?Sized>(
        func: Self::Func,
        call: &Call<'_, '_>,
        _ev: &mut Evaluator<'_, S>,
    ) -> Result<Value, Error> {
        let spec = spec(Func::Unsupported(func))
            .ok_or_else(|| Error::internal(Invariant::MissingSpec, call.span))?;
        let function = format!("{}::{}", spec.namespace, spec.name);
        Err(Error::Unsupported {
            function,
            span: call.span.into(),
        })
    }
}
