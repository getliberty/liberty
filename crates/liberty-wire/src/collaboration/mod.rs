//! Wire DTOs for the Comments v2 collaboration API
//! (`/v{v}/collaboration/comments/*`).
//!
//! Matches `@sanity/client` `src/collaboration/{comments.ts,types.ts}` and
//! Sanity Studio v7 `core/comments-v2/`.

mod params;
mod request;
mod response;

pub use params::{CollaborationParamError, CollaborationParams, CommentResource};
pub use request::{
    CommentAnchorInput, CommentCreateRequest, CommentRangeInput, CommentReactionRequest,
    CommentTargetInput, CommentUpdateRequest, NullableField, PortableTextPoint,
};
pub use response::{CommentMutationResponse, CommentMutationResult};
