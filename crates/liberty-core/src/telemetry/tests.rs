//! The catalog holds together: names in OpenTelemetry form and unique, the
//! allowlist closed, tenant attributes only where the tenant rule allows.

use std::collections::BTreeSet;

use super::{
    AttributeKey, AttributeValues, InstrumentKind, MAX_ATTRIBUTES, Origin, UnlistedAttribute,
    instruments,
};

/// OpenTelemetry's name syntax, narrowed to the semantic-convention style:
/// lowercase dot-separated segments of `[a-z0-9_]`, each starting with a
/// letter.
fn is_semconv_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
}

#[test]
fn instrument_names_follow_otel_rules() {
    for spec in instruments() {
        assert!(is_semconv_name(spec.name), "{}", spec.name);
        // Exporters add `_total` and unit suffixes; a name never carries them.
        for suffix in ["_total", ".total", "_seconds", "_bytes"] {
            assert!(!spec.name.ends_with(suffix), "{}", spec.name);
        }
        let ours = spec.name.starts_with("liberty.");
        assert_eq!(ours, spec.origin == Origin::Liberty, "{}", spec.name);
    }
}

#[test]
fn instrument_names_are_unique() {
    let mut seen = BTreeSet::new();
    for spec in instruments() {
        assert!(seen.insert(spec.name), "{} is declared twice", spec.name);
    }
}

#[test]
fn attribute_keys_are_unique_and_in_semconv_form() {
    let mut seen = BTreeSet::new();
    for key in AttributeKey::ALL {
        assert!(is_semconv_name(key.as_str()), "{}", key.as_str());
        // Namespaced: no key is a bare Rust name, so an event's bare field
        // (`%error`) stays a local line field (tidy `telemetry-allowlist`
        // leaves those unjudged because the log export drops them).
        assert!(key.as_str().contains('.'), "{}", key.as_str());
        assert!(
            seen.insert(key.as_str()),
            "{} is listed twice",
            key.as_str()
        );
    }
}

#[test]
fn the_allowlist_accepts_listed_keys_and_rejects_others() {
    for key in AttributeKey::ALL {
        assert_eq!(key.as_str().parse::<AttributeKey>(), Ok(*key));
    }
    for unlisted in [
        "error",
        "exception.message",
        "url.query",
        "db.query.text",
        "http.request.header.authorization",
        "",
    ] {
        assert_eq!(
            unlisted.parse::<AttributeKey>(),
            Err(UnlistedAttribute(unlisted.to_owned()))
        );
    }
}

#[test]
fn tenant_attributes_only_on_tenant_instruments() {
    for spec in instruments() {
        let tenant = spec.attributes.iter().any(|key| key.is_tenant());
        assert_eq!(
            tenant,
            spec.name.starts_with("liberty.tenant.") && spec.name != "liberty.tenant.overflow",
            "{}",
            spec.name
        );
    }
}

#[test]
fn per_request_keys_never_label_an_instrument() {
    assert_eq!(
        AttributeKey::LibertyRequestId.values(),
        AttributeValues::PerRequest
    );
    for spec in instruments() {
        for key in spec.attributes {
            assert_ne!(
                key.values(),
                AttributeValues::PerRequest,
                "{} lists {}",
                spec.name,
                key.as_str()
            );
        }
    }
}

#[test]
fn every_instrument_fits_the_inline_attribute_bound() {
    for spec in instruments() {
        assert!(spec.attributes.len() <= MAX_ATTRIBUTES, "{}", spec.name);
    }
}

#[test]
fn histograms_alone_have_ascending_buckets() {
    for spec in instruments() {
        if spec.kind == InstrumentKind::Histogram {
            assert!(!spec.buckets.is_empty(), "{}", spec.name);
            assert!(spec.buckets.is_sorted_by(|a, b| a < b), "{}", spec.name);
        } else {
            assert!(spec.buckets.is_empty(), "{}", spec.name);
        }
    }
}

#[test]
fn tenant_placeholders_never_equal_a_tenant() {
    use crate::{DatasetName, ProjectId};

    use super::TenantPlaceholder::{NoDataset, Overflow, Unresolved};

    for placeholder in [Unresolved, Overflow, NoDataset] {
        assert!(placeholder.as_str().parse::<ProjectId>().is_err());
        assert!(placeholder.as_str().parse::<DatasetName>().is_err());
    }
}

#[test]
fn the_slo_thresholds_are_bucket_bounds() {
    // A latency SLO counts the requests at or below a threshold, which a
    // histogram answers exactly only at one of its bounds (plan §8).
    let http = super::Histogram::HttpServerRequestDuration.spec();
    for threshold in [0.25, 1.0] {
        assert!(http.buckets.contains(&threshold), "{threshold}");
    }
    let listen = super::Histogram::ListenDeliveryLag.spec();
    assert!(listen.buckets.contains(&1.0));
}

#[test]
fn write_and_delivery_instruments_carry_closed_labels_only() {
    // Commit, listener and webhook signals name no tenant, document,
    // transaction, hook or URL: only closed result classes.
    for histogram in [
        super::Histogram::CommitDuration,
        super::Histogram::ListenDeliveryLag,
        super::Histogram::WebhookAttemptDuration,
        super::Histogram::WebhookDeliveryLag,
    ] {
        let spec = histogram.spec();
        assert_eq!(spec.unit, super::Unit::Seconds, "{}", spec.name);
        assert!(
            spec.attributes
                .iter()
                .all(|key| key.values() == AttributeValues::Closed),
            "{}",
            spec.name
        );
    }
}

#[test]
fn periodic_worker_histograms_use_only_closed_labels() {
    for (name, keys) in [
        (
            "liberty.worker.pass.duration",
            &["liberty.worker", "liberty.worker.result"][..],
        ),
        ("liberty.worker.backoff", &["liberty.worker"][..]),
    ] {
        let spec = instruments()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(spec.kind, InstrumentKind::Histogram);
        assert_eq!(spec.unit, super::Unit::Seconds);
        assert_eq!(
            spec.attributes
                .iter()
                .map(|key| key.as_str())
                .collect::<Vec<_>>(),
            keys
        );
        assert!(
            spec.attributes
                .iter()
                .all(|key| key.values() == AttributeValues::Closed)
        );
    }
}

/// The operator's metric list (`deploy/README.md`, "Metrics") names every
/// catalog instrument and no other: the catalog stays the one home of what
/// each measures, the list only says where to look.
#[test]
fn the_deploy_metric_list_names_every_instrument() {
    let readme = include_str!("../../../../deploy/README.md");
    let start = readme.find("### Metrics").expect("a Metrics section");
    let section = &readme[start..];
    let section = &section[..section.find("\n## ").unwrap_or(section.len())];
    let listed: BTreeSet<&str> = section
        .lines()
        .filter(|line| line.starts_with("| ") && !line.starts_with("| Area"))
        .filter_map(|line| line.split('|').nth(2))
        .flat_map(|instruments| instruments.split('`').skip(1).step_by(2))
        .collect();
    let catalog: BTreeSet<&str> = instruments().map(|spec| spec.name).collect();
    assert_eq!(listed, catalog);
}
