//! Fresh ids for stored access records (invitations, access requests).

/// A fresh id for a stored access record: 128 random bits as 32
/// lowercase hex digits, never reused and opaque. `make` is the id type's
/// checked constructor; every segment id accepts 32 hex digits.
pub(in crate::command) fn fresh_segment_id<T, E>(make: fn(String) -> Result<T, E>) -> T {
    match make(format!("{:032x}", rand::random::<u128>())) {
        Ok(id) => id,
        Err(_) => unreachable!("32 hex digits are a segment id"),
    }
}
