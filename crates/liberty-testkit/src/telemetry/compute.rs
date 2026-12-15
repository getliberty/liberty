//! Admission saturation for isolated asset pools. No jobs or blocking
//! threads are needed to exercise the first gate of a render.

use liberty_assets::{Admitted, AssetError, ComputePool};

/// Fill an idle pool, prove one more admission is shed and hold the slots
/// until the caller drops the returned permits.
pub async fn saturate_compute(pool: &ComputePool) -> Result<Vec<Admitted>, AssetError> {
    assert_eq!(pool.admitted(), 0, "expected an idle compute pool");
    let before = pool.shed();
    let mut permits = Vec::with_capacity(pool.capacity());
    for _ in 0..pool.capacity() {
        permits.push(pool.admit(0).await?);
    }
    assert!(matches!(pool.admit(0).await, Err(AssetError::Busy)));
    assert_eq!(pool.shed(), before + 1);
    Ok(permits)
}
