//! `Pipeline::observe*`: the catalog's observable instruments, built from
//! their rows on the pipeline's meter. Each callback reads an existing
//! snapshot at collection time, so the request path does no work for them.

use liberty_api::telemetry::Attribute;
use liberty_core::telemetry::{
    InstrumentSpec, ObservableCounter, ObservableGauge, ObservableUpDownCounter,
};
use opentelemetry::metrics::{
    AsyncInstrumentBuilder, Meter, MeterProvider as _, ObservableCounter as OtelCounter,
    ObservableGauge as OtelGauge, ObservableUpDownCounter as OtelUpDownCounter,
};

use super::pipeline::{Pipeline, SCOPE};
use super::recorder::{key_values, well_formed};

/// An observable instrument the pipeline keeps for its life.
#[derive(Debug)]
pub(super) enum Observed {
    UpDown(OtelUpDownCounter<i64>),
    Counter(OtelCounter<u64>),
    Gauge(OtelGauge<i64>),
    Ratio(OtelGauge<f64>),
}

type Emit<'a, T> = &'a mut (dyn FnMut(T, &[Attribute]) + 'a);

/// Applies `spec`'s unit, description and validated point-emitting callback to
/// an OpenTelemetry async instrument builder.
fn configure_points<I, M: 'static>(
    builder: AsyncInstrumentBuilder<'_, I, M>,
    spec: InstrumentSpec,
    collect: impl Fn(Emit<'_, M>) + Send + Sync + 'static,
) -> AsyncInstrumentBuilder<'_, I, M> {
    builder
        .with_unit(spec.unit.as_str())
        .with_description(spec.description)
        .with_callback(move |observer| {
            let mut emit = |value: M, attributes: &[Attribute]| {
                debug_assert!(well_formed(spec.attributes, attributes));
                observer.observe(value, &key_values(attributes));
            };
            collect(&mut emit);
        })
}

impl Pipeline {
    fn register(&mut self, build: impl FnOnce(Meter) -> Observed) {
        if let Some(meters) = &self.meters {
            self.observed.push(build(meters.meter(SCOPE)));
        }
    }

    /// Exports `observable` (a catalog row) with the value `read` returns
    /// at each collection, when metrics are exported (else nothing). The
    /// pipeline keeps the instrument for its life.
    pub(crate) fn observe(
        &mut self,
        observable: ObservableUpDownCounter,
        read: impl Fn() -> i64 + Send + Sync + 'static,
    ) {
        self.observe_up_down(observable, move |emit| emit(read(), &[]));
    }

    /// Exports `observable` (a catalog row) by calling `collect` at each
    /// collection to emit zero or more `(value, attributes)` points, when
    /// metrics are exported (else nothing). The pipeline keeps the
    /// instrument for its life.
    pub(crate) fn observe_up_down(
        &mut self,
        observable: ObservableUpDownCounter,
        collect: impl Fn(Emit<'_, i64>) + Send + Sync + 'static,
    ) {
        let spec = observable.spec();
        self.register(|meter| {
            let builder = meter.i64_observable_up_down_counter(spec.name);
            Observed::UpDown(configure_points(builder, spec, collect).build())
        });
    }

    /// Exports `counter` (a catalog row), a cumulative sum some existing
    /// counter keeps, by calling `collect` at each collection to emit its
    /// `(total, attributes)` points, when metrics are exported.
    pub(crate) fn observe_counter(
        &mut self,
        counter: ObservableCounter,
        collect: impl Fn(Emit<'_, u64>) + Send + Sync + 'static,
    ) {
        let spec = counter.spec();
        self.register(|meter| {
            let builder = meter.u64_observable_counter(spec.name);
            Observed::Counter(configure_points(builder, spec, collect).build())
        });
    }

    /// Exports `gauge` (a catalog row) with the value `read` returns at
    /// each collection, none when it returns `None`, when metrics are
    /// exported.
    pub(crate) fn observe_gauge(
        &mut self,
        gauge: ObservableGauge,
        read: impl Fn() -> Option<i64> + Send + Sync + 'static,
    ) {
        let spec = gauge.spec();
        self.register(|meter| {
            let builder = meter.i64_observable_gauge(spec.name);
            Observed::Gauge(configure_points(builder, spec, optional_point(read)).build())
        });
    }

    /// Fractional observations keep their precision on the wire.
    pub(crate) fn observe_ratio(
        &mut self,
        gauge: ObservableGauge,
        read: impl Fn() -> Option<f64> + Send + Sync + 'static,
    ) {
        let spec = gauge.spec();
        self.register(|meter| {
            let builder = meter.f64_observable_gauge(spec.name);
            Observed::Ratio(configure_points(builder, spec, optional_point(read)).build())
        });
    }
}

fn optional_point<T>(read: impl Fn() -> Option<T>) -> impl Fn(Emit<'_, T>) {
    move |emit| {
        if let Some(value) = read() {
            emit(value, &[]);
        }
    }
}
