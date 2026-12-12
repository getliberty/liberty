//! The tenant rule (plan 2026-12-04-observability §3): a pair is named
//! only after a success, at most `max_tenants` pairs, then one overflow
//! bucket that is counted.

use std::sync::{Arc, Mutex};

use http::StatusCode;
use liberty_core::telemetry::{AttributeKey, Counter, Histogram, TenantPlaceholder};
use liberty_core::{DatasetName, Limits, ProjectId, TelemetryLimits};

use super::super::{Attribute, AttributeValue, Completion, Recorder, Telemetry, TenantAttribution};

/// Keeps every counter addition.
#[derive(Debug, Default)]
struct Additions(Mutex<Vec<(Counter, u64)>>);

impl Recorder for Additions {
    fn add(&self, counter: Counter, value: u64, _: &[Attribute]) {
        self.0.lock().unwrap().push((counter, value));
    }

    fn record(&self, _: Histogram, _: f64, _: &[Attribute]) {}
}

fn telemetry(max_tenants: usize) -> (Telemetry, Arc<Additions>) {
    let additions = Arc::new(Additions::default());
    let limits = TelemetryLimits {
        max_tenants,
        ..Limits::DEFAULT.telemetry
    };
    (Telemetry::new(additions.clone(), limits), additions)
}

fn project(id: &str) -> ProjectId {
    id.parse().unwrap()
}

fn dataset(name: &str) -> DatasetName {
    name.parse().unwrap()
}

fn admitted(project: &'static str, dataset: Option<&'static str>) -> TenantAttribution {
    TenantAttribution::Admitted { project, dataset }
}

#[test]
fn a_success_admits_the_pair_and_later_failures_keep_it() {
    let (telemetry, _) = telemetry(4);
    let (p, d) = (project("p1"), dataset("production"));
    let first = telemetry.tenant(&p, Some(&d), Completion::Success);
    assert_eq!(first, admitted("p1", Some("production")));
    let failed = telemetry.tenant(&p, Some(&d), Completion::Failure);
    assert_eq!(failed, first);
}

#[test]
fn failures_from_unknown_pairs_create_no_tenant() {
    let (telemetry, _) = telemetry(1);
    for n in 0..1000 {
        let sprayed = dataset(&format!("guess{n}"));
        let attribution = telemetry.tenant(&project("p1"), Some(&sprayed), Completion::Failure);
        assert_eq!(attribution, TenantAttribution::Unresolved);
    }
    // The spray took no room: the one slot is still free.
    let real = telemetry.tenant(
        &project("p1"),
        Some(&dataset("production")),
        Completion::Success,
    );
    assert_eq!(real, admitted("p1", Some("production")));
}

#[test]
fn the_cap_overflows_to_one_counted_bucket() {
    let (telemetry, additions) = telemetry(2);
    let d = dataset("production");
    for id in ["p1", "p2"] {
        assert_eq!(
            telemetry.tenant(&project(id), Some(&d), Completion::Success),
            admitted(id, Some("production"))
        );
    }
    let late = project("p3");
    for _ in 0..3 {
        assert_eq!(
            telemetry.tenant(&late, Some(&d), Completion::Success),
            TenantAttribution::Overflow
        );
    }
    assert_eq!(
        telemetry.tenant(&late, Some(&d), Completion::Failure),
        TenantAttribution::Unresolved
    );
    assert_eq!(
        *additions.0.lock().unwrap(),
        [(Counter::TenantOverflow, 1); 3]
    );
    // Admitted pairs keep their names at the cap.
    assert_eq!(
        telemetry.tenant(&project("p1"), Some(&d), Completion::Failure),
        admitted("p1", Some("production"))
    );
}

#[test]
fn a_project_and_its_datasets_are_separate_pairs() {
    let (telemetry, _) = telemetry(2);
    let p = project("p1");
    let project_only = telemetry.tenant(&p, None, Completion::Success);
    assert_eq!(project_only, admitted("p1", None));
    let with_dataset = telemetry.tenant(&p, Some(&dataset("production")), Completion::Success);
    assert_eq!(with_dataset, admitted("p1", Some("production")));
    let third = telemetry.tenant(&p, Some(&dataset("staging")), Completion::Success);
    assert_eq!(third, TenantAttribution::Overflow);
}

#[test]
fn attributions_render_names_or_placeholders() {
    let value =
        |attributes: [Attribute; 2]| attributes.map(|attribute| (attribute.key, attribute.value));
    assert_eq!(
        value(admitted("p1", None).attributes()),
        [
            (AttributeKey::LibertyProject, AttributeValue::Tenant("p1")),
            (
                AttributeKey::LibertyDataset,
                AttributeValue::Placeholder(TenantPlaceholder::NoDataset)
            ),
        ]
    );
    assert_eq!(
        value(TenantAttribution::Overflow.attributes()),
        [
            (
                AttributeKey::LibertyProject,
                AttributeValue::Placeholder(TenantPlaceholder::Overflow)
            ),
            (
                AttributeKey::LibertyDataset,
                AttributeValue::Placeholder(TenantPlaceholder::Overflow)
            ),
        ]
    );
}

#[test]
fn disabled_telemetry_admits_nothing() {
    let telemetry = Telemetry::disabled();
    let attribution = telemetry.tenant(&project("p1"), None, Completion::Success);
    assert_eq!(attribution, TenantAttribution::Unresolved);
}

#[test]
fn every_constructed_attribute_fits_its_key() {
    let constructed = [
        Attribute::status_code(StatusCode::NOT_FOUND),
        Attribute::route("/{version}/data/query/{dataset}"),
    ];
    let tenants = [
        admitted("p1", Some("production")),
        admitted("p1", None),
        TenantAttribution::Unresolved,
        TenantAttribution::Overflow,
    ];
    let all = constructed
        .into_iter()
        .chain(tenants.into_iter().flat_map(TenantAttribution::attributes));
    for attribute in all {
        assert!(
            attribute.value.fits(attribute.key.values()),
            "{attribute:?}"
        );
    }
    assert_eq!(
        Attribute::status_code(StatusCode::NOT_FOUND).value,
        AttributeValue::Integer(404)
    );
}

#[test]
fn no_value_fits_a_per_request_key() {
    let values = AttributeKey::LibertyRequestId.values();
    for value in [
        AttributeValue::Static("x"),
        AttributeValue::Tenant("p1"),
        AttributeValue::Placeholder(TenantPlaceholder::Overflow),
        AttributeValue::Integer(1),
    ] {
        assert!(!value.fits(values), "{value:?}");
    }
    assert!(!AttributeValue::Integer(1).fits(AttributeKey::HttpRoute.values()));
}
