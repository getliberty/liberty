//! [`MemoryPlan`] and its parts: the plan for one host, and how it is
//! applied to [`Limits`].

use super::fill::{Claim, fill};
use crate::limits::{HttpLimits, LimitViolation, Limits, QueryMemory};

/// Bytes an operator set for a budget; `None` leaves it to the plan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct MemoryOverrides {
    /// All query evaluations together.
    pub query: Option<u64>,
    /// Request text (`http.body_memory`).
    pub body: Option<u64>,
    /// Image decodes (`assets.decode_memory_bytes`).
    pub decode: Option<u64>,
    /// Upload bodies (`assets.upload_memory_bytes`).
    pub upload: Option<u64>,
    /// Transformed images (`assets.l1_cache_bytes`).
    pub transform_cache: Option<u64>,
}

/// What the plan sizes for: the asset service, when it runs, with the
/// peak of one image decode at the pixel limit (`liberty-assets`
/// `ComputePool::one_decode_bytes`, which needs `liberty-image`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetDemand {
    /// One decode's peak at `image.max_input_pixels`: the decode floor.
    pub one_decode_bytes: u64,
}

/// The asset service's budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetMemory {
    /// `assets.decode_memory_bytes`.
    pub decode: u64,
    /// `assets.upload_memory_bytes`.
    pub upload: u64,
    /// `assets.l1_cache_bytes`.
    pub transform_cache: u64,
}

/// Whether the budgets fit the usable memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanFit {
    /// Every budget fits.
    Within,
    /// The floors (and operator values) need `committed` bytes, more than
    /// the usable memory: under full load the host runs out of memory
    /// before a budget refuses work. Give the host at least
    /// `smallest_host`, or lower the request limits or operator values.
    Overcommitted {
        /// What the budgets add up to.
        committed: u64,
        /// The smallest host they fit.
        smallest_host: u64,
    },
}

/// The memory budgets for one host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoryPlan {
    /// The host memory planned for: the host's, else
    /// [`MemoryPlan::UNKNOWN_HOST_BYTES`].
    pub host: u64,
    /// [`MemoryPlan::USABLE_SHARE`] of `host`.
    pub usable: u64,
    /// All query evaluations together.
    pub query: QueryMemory,
    /// Request text (`http.body_memory`).
    pub body: u64,
    /// The compiled-query cache (`query_cache.bytes`): not sized by the
    /// plan, but counted against the usable memory.
    pub query_cache: u64,
    /// The asset service's budgets, when it runs.
    pub assets: Option<AssetMemory>,
    /// Whether they fit.
    pub fit: PlanFit,
}

impl MemoryPlan {
    /// The share of the host's memory the budgets may use together, as a
    /// fraction (numerator, denominator): three quarters, as the JVM's
    /// `MaxRAMPercentage` advice for a dedicated container.
    pub const USABLE_SHARE: (u64, u64) = (3, 4);

    /// The host planned for when its memory cannot be read.
    pub const UNKNOWN_HOST_BYTES: u64 = 4 << 30;

    /// The least query memory planned: about 10 MiB per evaluation at the
    /// default 24 query slots, 2.5 MiB of it for one result.
    pub const QUERY_FLOOR: u64 = 256 << 20;

    /// The plan for a host with `host` bytes (`None`: unknown) under
    /// `limits` (their request and upload limits set the floors, their
    /// defaults the ceilings), for `assets` when the asset service runs,
    /// keeping `overrides`. `O(log host)`.
    pub fn for_host(
        host: Option<u64>,
        limits: &Limits,
        assets: Option<AssetDemand>,
        overrides: MemoryOverrides,
    ) -> Self {
        let host = host.unwrap_or(Self::UNKNOWN_HOST_BYTES);
        let (share, of) = Self::USABLE_SHARE;
        let usable = host / of * share;
        let body_floor = HttpLimits::body_memory_for(limits.largest_request_text()) as u64;
        let mut claims = [
            claim(12, Self::QUERY_FLOOR, u64::MAX, overrides.query),
            claim(
                4,
                body_floor,
                ceiling_of(HttpLimits::DEFAULT.body_memory),
                overrides.body,
            ),
            Claim::NONE,
            Claim::NONE,
            Claim::NONE,
            claim(0, 0, 0, Some(limits.query_cache.bytes)),
        ];
        if let Some(demand) = assets {
            let ceiling = crate::limits::AssetLimits::DEFAULT;
            let floor = limits.assets.max_image_upload_bytes;
            claims[2] = claim(
                8,
                demand.one_decode_bytes,
                ceiling.decode_memory_bytes,
                overrides.decode,
            );
            claims[3] = claim(2, floor, ceiling.upload_memory_bytes, overrides.upload);
            claims[4] = claim(1, 0, ceiling.l1_cache_bytes, overrides.transform_cache);
        }
        let budgets = fill(usable, claims);
        let [query, body, decode, upload, transform_cache, query_cache] = budgets;
        let committed = budgets
            .iter()
            .fold(0_u64, |sum, bytes| sum.saturating_add(*bytes));
        Self {
            host,
            usable,
            query: QueryMemory::new(query),
            body,
            query_cache,
            assets: assets.map(|_| AssetMemory {
                decode,
                upload,
                transform_cache,
            }),
            fit: fit(committed, usable),
        }
    }

    /// Sets the planned budgets in `limits`: the request text pool and
    /// each client's part of it ([`HttpLimits::body_share`]), and the
    /// asset budgets when planned. The query memory is not a `Limits`
    /// field: it is split over the query slots once they are known
    /// (`QueryMemory::per_evaluation`). Refused, changing nothing, when
    /// the request text pool does not fit this target's address space
    /// (a 32-bit build given more than 4 GiB).
    pub fn apply(&self, limits: &mut Limits) -> Result<(), LimitViolation> {
        let body = usize::try_from(self.body).map_err(|source| {
            LimitViolation::BodyMemoryOverAddressSpace {
                bytes: self.body,
                source,
            }
        })?;
        limits.http.body_memory = body;
        limits.http.body_memory_per_client =
            HttpLimits::body_share(body, limits.largest_request_text());
        if let Some(assets) = self.assets {
            limits.assets.decode_memory_bytes = assets.decode;
            limits.assets.upload_memory_bytes = assets.upload;
            limits.assets.l1_cache_bytes = assets.transform_cache;
        }
        Ok(())
    }
}

impl Claim {
    /// A budget not planned (the asset service does not run).
    const NONE: Self = Self {
        weight: 0,
        floor: 0,
        ceiling: 0,
    };
}

/// A planned claim, or the operator's `fixed` bytes exactly.
const fn claim(weight: u64, floor: u64, ceiling: u64, fixed: Option<u64>) -> Claim {
    match fixed {
        Some(bytes) => Claim {
            weight: 0,
            floor: bytes,
            ceiling: bytes,
        },
        None => Claim {
            weight,
            floor,
            ceiling,
        },
    }
}

/// A `usize` ceiling as bytes.
const fn ceiling_of(bytes: usize) -> u64 {
    bytes as u64
}

/// Whether `committed` bytes fit `usable`, and if not the smallest host
/// whose usable share holds them (saturating).
fn fit(committed: u64, usable: u64) -> PlanFit {
    if committed <= usable {
        return PlanFit::Within;
    }
    let (share, of) = MemoryPlan::USABLE_SHARE;
    PlanFit::Overcommitted {
        committed,
        smallest_host: committed.div_ceil(share).saturating_mul(of),
    }
}
