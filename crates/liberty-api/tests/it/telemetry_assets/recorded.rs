//! Reading what a capturing recorder holds.

/// A recorded counter value as a count (values here are small whole numbers).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "recorded counter values are small whole numbers"
)]
pub(super) fn count(value: f64) -> u64 {
    value as u64
}
