//! Untrusted tar stream reading, raw header validation, and logical path rules.
//!
//! - `path`: logical `/`-separated entry-name validation, consistent top-level
//!   prefix enforcement, and dotfile filtering.
//! - `meta`: bounded PAX (`x`/`g`) and GNU long-name (`L`) metadata parsing.
//! - `io`: bounded NDJSON line streaming, chunked asset body streaming, header
//!   peeking and container header checksums.
//! - `stream`: `raw(true)` tar iteration enforcing all header and size caps.
//! - `trailer`: tar padding and gzip trailer validation.

mod io;
mod meta;
mod path;
mod stream;
mod trailer;

pub(super) use io::{
    ASSET_CHUNK_BYTES, AssetStreamMeta, is_gzip_magic, is_tar_header, peek_bytes,
    read_ndjson_stream, stream_asset_body,
};
pub(super) use path::is_ndjson_name;
pub(super) use stream::read_tar_stream;
