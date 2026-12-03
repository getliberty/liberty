//! The instruments: [`Counter`]s and [`Histogram`]s, recorded on the
//! request path through the recording port, and [`ObservableUpDownCounter`]s, read from
//! existing snapshots at collection time. One row each, with its
//! [`InstrumentSpec`].
//!
//! The rows themselves are in `table` (one `instruments!` table per kind,
//! with the shared bucket bounds); a task adds its rows when it records
//! them.

use super::{AttributeKey, Unit};

/// The most attributes one instrument carries, so a recording fits an
/// inline buffer (checked for every row by a test).
pub const MAX_ATTRIBUTES: usize = 6;

/// How an instrument is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InstrumentKind {
    /// A monotonic sum, added to on the request path.
    Counter,
    /// A distribution, recorded on the request path.
    Histogram,
    /// A current value that goes up and down (slots in use, connections),
    /// read from a snapshot at collection time.
    ObservableUpDownCounter,
    /// A cumulative sum read from the cache's or sweeper's own counter at
    /// collection time (no second count).
    ObservableCounter,
    /// A current value that is neither summed nor monotonic (an age),
    /// read at collection time.
    ObservableGauge,
}

/// Who defines an instrument's name and meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// An OpenTelemetry semantic convention marked Stable.
    SemconvStable,
    /// An OpenTelemetry semantic convention still in Development: its name
    /// may change upstream.
    SemconvDevelopment,
    /// Liberty's own, under `liberty.`.
    Liberty,
}

/// One instrument, as created and documented.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InstrumentSpec {
    /// The exported name (`http.server.request.duration`).
    pub name: &'static str,
    /// How it is recorded.
    pub kind: InstrumentKind,
    /// Its unit.
    pub unit: Unit,
    /// What it measures, as exported.
    pub description: &'static str,
    /// The attributes it carries, all from the allowlist.
    pub attributes: &'static [AttributeKey],
    /// Explicit bucket bounds, ascending (histograms only; empty otherwise).
    pub buckets: &'static [f64],
    /// Who defines it.
    pub origin: Origin,
}

/// Declares an instrument enum from its rows: `Name = "description" =>
/// ("name", Unit, Origin, [attributes], buckets);`. The description is
/// the variant's doc and the exported description, so they cannot differ.
macro_rules! instruments {
    (
        $(#[doc = $enum_doc:literal])*
        $kind:ident $enum:ident {
            $( $name:ident = $description:literal => (
                $otel:literal, $unit:ident, $origin:ident, [$($attribute:ident),*], $buckets:expr
            ); )+
        }
    ) => {
        $(#[doc = $enum_doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $enum {
            $( #[doc = $description] $name, )+
        }

        impl $enum {
            /// Every instrument of this kind, in table order.
            pub const ALL: &'static [Self] = &[$(Self::$name),+];

            /// The instrument's catalog row.
            pub const fn spec(self) -> InstrumentSpec {
                match self {
                    $(Self::$name => InstrumentSpec {
                        name: $otel,
                        kind: InstrumentKind::$kind,
                        unit: Unit::$unit,
                        description: $description,
                        attributes: &[$($attribute),*],
                        buckets: $buckets,
                        origin: Origin::$origin,
                    },)+
                }
            }
        }
    };
}

mod table;

pub use table::{Counter, Histogram, ObservableCounter, ObservableGauge, ObservableUpDownCounter};

/// Every instrument of the catalog: counters, histograms, observables.
pub fn instruments() -> impl Iterator<Item = InstrumentSpec> {
    let counters = Counter::ALL.iter().map(|counter| counter.spec());
    let histograms = Histogram::ALL.iter().map(|histogram| histogram.spec());
    let observables = ObservableUpDownCounter::ALL
        .iter()
        .map(|observable| observable.spec());
    let observable_counters = ObservableCounter::ALL.iter().map(|counter| counter.spec());
    let gauges = ObservableGauge::ALL.iter().map(|gauge| gauge.spec());
    counters
        .chain(histograms)
        .chain(observables)
        .chain(observable_counters)
        .chain(gauges)
}
