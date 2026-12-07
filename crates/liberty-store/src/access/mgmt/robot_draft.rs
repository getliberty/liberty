//! A robot to create, as both robot writers show it (`robots::NewRobot`,
//! the management catalog's `RobotDraft`): every field but the token
//! digest, which shows as `<redacted>`. Human review: auth.

use std::fmt;

use liberty_core::{REDACTED, RobotId, Timestamp};

/// The `Debug` of a robot to create named `name`: its id, label, creator
/// and expiry, the digest redacted. The caller adds the fields only its
/// draft has, then finishes it.
pub(crate) fn debug_draft<'f, 'b>(
    f: &'f mut fmt::Formatter<'b>,
    name: &str,
    (id, label, created_by, expires_at): (&RobotId, &str, &str, Option<Timestamp>),
) -> fmt::DebugStruct<'f, 'b> {
    let mut shown = f.debug_struct(name);
    shown
        .field("id", id)
        .field("label", &label)
        .field("token_sha256", &REDACTED)
        .field("created_by", &created_by)
        .field("expires_at", &expires_at);
    shown
}
