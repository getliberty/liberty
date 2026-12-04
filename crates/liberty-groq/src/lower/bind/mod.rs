//! Parameter analysis and binding: zero-clone [`BoundParams`](crate::eval::BoundParams)
//! when no structural rewrite or param-only fold is needed (`groq/bind-clones-ir`),
//! else clone, substitute and refold.

mod analyze;
mod apply;

pub(crate) use analyze::finalize_params;
pub(crate) use apply::bind;
