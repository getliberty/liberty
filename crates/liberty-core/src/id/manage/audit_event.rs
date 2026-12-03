//! The id of an audit event: a `UUIDv7` drawn by Postgres (`uuidv7()`), so ids
//! sort by creation time.

use nutype::nutype;
use uuid::Uuid;

/// One row of the management audit log.
#[nutype(derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Display,
    FromStr,
    From,
    Into,
    Serialize,
    Deserialize
))]
pub struct AuditEventId(Uuid);
