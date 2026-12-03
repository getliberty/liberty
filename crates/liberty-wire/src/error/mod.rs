//! Errors on the wire: the code table and the two body shapes.

mod body;
pub mod codes;

pub use body::{
    BoomErrorBody, ErrorValue, ErrorValueKind, LakeError, LakeErrorBody, LakeErrorItem,
};
