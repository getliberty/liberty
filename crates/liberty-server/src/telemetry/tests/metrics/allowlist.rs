//! No id or token can label an instrument (security): the allowlist has
//! no key for one, or only a per-request key no catalog row lists, and the
//! recorder refuses an attribute its row does not list.

use liberty_api::telemetry::{Attribute, AttributeValue, Recorder as _};
use liberty_core::telemetry::{AttributeKey, AttributeValues, Histogram, instruments};
use opentelemetry::metrics::MeterProvider as _;
use opentelemetry_sdk::metrics::SdkMeterProvider;

use super::super::super::recorder::{OtelRecorder, well_formed};

/// No id or token can label an instrument: a key for one is either not on
/// the allowlist at all (it cannot be named) or a per-request key, which no
/// catalog row lists and no attribute value fits; the recorder refuses such
/// a recording (in debug builds, where every test runs).
#[test]
fn ids_and_tokens_cannot_label_an_instrument() {
    for unlisted in [
        "user.id",
        "enduser.id",
        "session.id",
        "document.id",
        "http.request.header.authorization",
        "liberty.token",
        "url.query",
    ] {
        assert!(unlisted.parse::<AttributeKey>().is_err(), "{unlisted}");
    }
    let per_request = AttributeKey::ALL
        .iter()
        .filter(|key| key.values() == AttributeValues::PerRequest);
    for key in per_request {
        for value in [AttributeValue::Static("x"), AttributeValue::Integer(1)] {
            assert!(!value.fits(key.values()), "{}", key.as_str());
            let attribute = Attribute { key: *key, value };
            for spec in instruments() {
                assert!(!well_formed(spec.attributes, &[attribute]), "{}", spec.name);
            }
        }
    }
}

#[test]
#[should_panic(expected = "well_formed")]
fn the_recorder_refuses_an_attribute_its_row_does_not_list() {
    let meters = SdkMeterProvider::builder().build();
    let recorder = OtelRecorder::new(&meters.meter("test"));
    let request_id = Attribute {
        key: AttributeKey::LibertyRequestId,
        value: AttributeValue::Static("a request id"),
    };
    recorder.record(Histogram::CommitDuration, 0.1, &[request_id]);
}
