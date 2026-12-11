//! The one `FromRequestParts` impl of an extractor read from the request
//! head alone (path segments, query, headers, extensions; no I/O): each
//! such extractor names its reader in [`from_parts_extractor!`] instead of
//! spelling out the trait impl again.

use std::future::Ready;

use http::request::Parts;

use crate::error::ApiError;

/// Implements `FromRequestParts<S>` (any state) for `$ty`, read from the
/// request head alone by `$read`, a `fn(&Parts) -> Result<Self, ApiError>`
/// (a path or a closure). Nothing waits, so the future is ready at once.
/// The type's own generic parameters, if any, come first in brackets,
/// each followed by a comma: `from_parts_extractor!([N: Name,] Path<N>, read)`.
macro_rules! from_parts_extractor {
    ([$($generic:tt)*] $ty:ty, $read:expr) => {
        impl<$($generic)* S: Send + Sync> ::axum::extract::FromRequestParts<S> for $ty {
            type Rejection = $crate::error::ApiError;

            fn from_request_parts(
                parts: &mut ::http::request::Parts,
                _state: &S,
            ) -> impl ::core::future::Future<Output = Result<Self, Self::Rejection>> + Send {
                $crate::extract::ready_from(parts, $read)
            }
        }
    };
    ($ty:ty, $read:expr) => {
        $crate::extract::from_parts_extractor!([] $ty, $read);
    };
}
pub(crate) use from_parts_extractor;

/// `read` over `parts`, as the ready future [`from_parts_extractor!`]
/// returns (the bound types a closure's parameter).
pub(crate) fn ready_from<T>(
    parts: &Parts,
    read: impl FnOnce(&Parts) -> Result<T, ApiError>,
) -> Ready<Result<T, ApiError>> {
    std::future::ready(read(parts))
}
