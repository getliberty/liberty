//! The OTLP flags: the endpoint gets its signal path, headers are checked
//! by us (the exporter would drop a bad one silently), no secret is echoed
//! by an error or by `Debug`, and every SDK variable we do not honour is
//! refused. Flags are built directly, so the shell's `OTEL_*` variables
//! never reach a test.

use std::collections::BTreeSet;
use std::ffi::OsString;

use clap::Parser;

use super::endpoint::{EndpointError, OtlpEndpoint, Signal};
use super::headers::{HeadersError, OtlpHeaders};
use super::sampler::{RemoteSampled, SamplerName};
use super::unhonoured::{Instead, UNHONOURED};
use super::{HEADERS_VAR, SecretText, TelemetryConfigError, TelemetryFlags};

mod sampler;

/// The flags as clap parses them.
#[derive(Debug, Parser)]
struct Cli {
    #[command(flatten)]
    flags: TelemetryFlags,
}

fn secret(text: &str) -> SecretText {
    SecretText(text.to_owned())
}

fn flags(endpoint: Option<&str>, headers: Option<&str>) -> TelemetryFlags {
    TelemetryFlags {
        otlp_endpoint: endpoint.map(secret),
        otlp_traces_endpoint: None,
        otlp_metrics_endpoint: None,
        otlp_logs_endpoint: None,
        otlp_headers: headers.map(secret),
        service_name: "liberty".to_owned(),
        traces_sampler: SamplerName::ParentBasedTraceIdRatio,
        traces_sampler_arg: None,
        traces_remote_sampled: RemoteSampled::Capped,
    }
}

/// An environment where only `set` is set, to `value`.
fn env(set: &'static str, value: &'static str) -> impl Fn(&str) -> Option<OsString> {
    move |name| (name == set).then(|| value.into())
}

fn no_env(_: &str) -> Option<OsString> {
    None
}

fn metrics_url(base: &str) -> String {
    OtlpEndpoint::parse(base).unwrap().signal(Signal::Metrics)
}

#[test]
fn the_endpoint_gets_the_signal_path_appended() {
    for (base, url) in [
        ("http://collector:4318", "http://collector:4318/v1/metrics"),
        ("http://collector:4318/", "http://collector:4318/v1/metrics"),
        (
            "https://gateway.example/otlp",
            "https://gateway.example/otlp/v1/metrics",
        ),
        (
            "https://gateway.example/otlp/",
            "https://gateway.example/otlp/v1/metrics",
        ),
    ] {
        assert_eq!(metrics_url(base), url);
    }
}

#[test]
fn logs_show_the_endpoint_origin_only() {
    let endpoint = OtlpEndpoint::parse("https://gateway.example:4318/tenant-7/otlp").unwrap();
    assert_eq!(endpoint.origin(), "https://gateway.example:4318");
}

#[test]
fn endpoints_that_cannot_be_a_plain_base_url_are_refused() {
    let refused = |text: &str| OtlpEndpoint::parse(text).err().unwrap();
    assert_eq!(refused("grpc://collector:4317"), EndpointError::Scheme);
    assert_eq!(
        refused("http://user:hunter2@collector:4318"),
        EndpointError::Credentials
    );
    assert_eq!(
        refused("http://collector:4318/?token=hunter2"),
        EndpointError::QueryOrFragment
    );
    assert!(matches!(
        refused("collector:4318:x"),
        EndpointError::NotUrl(_) | EndpointError::Scheme
    ));
    for error in [
        refused("http://user:hunter2@collector:4318"),
        refused("http://c/?t=hunter2"),
    ] {
        assert!(!error.to_string().contains("hunter2"), "{error}");
    }
}

#[test]
fn headers_parse_with_percent_decoded_values() {
    let headers = OtlpHeaders::parse(" Authorization=Basic%20abc= , x-scope=team-1,").unwrap();
    let map: BTreeSet<_> = headers.to_map().into_iter().collect();
    assert_eq!(
        map,
        [
            ("authorization".to_owned(), "Basic abc=".to_owned()),
            ("x-scope".to_owned(), "team-1".to_owned()),
        ]
        .into()
    );
}

#[test]
fn an_invalid_header_names_its_position_or_name_never_its_text() {
    use HeadersError::{Duplicate, InvalidName, InvalidValue, MissingEquals, ValueNotUtf8};

    let invalid = |text: &str| OtlpHeaders::parse(text).err().unwrap();
    assert!(matches!(
        invalid("bad key=hunter2"),
        InvalidName { entry: 1, .. }
    ));
    assert!(matches!(
        invalid("a=1,=hunter2"),
        InvalidName { entry: 2, .. }
    ));
    assert!(matches!(invalid("x-key=hunter2%0A"), InvalidValue { key, .. } if key == "x-key"));
    assert!(matches!(invalid("x-key=hunter2%FF"), ValueNotUtf8 { key, .. } if key == "x-key"));
    assert!(matches!(invalid("a=1,hunter2"), MissingEquals { entry: 2 }));
    assert!(matches!(invalid("a=1,A=hunter2"), Duplicate { key } if key == "a"));
    for text in [
        // A credential pasted whole as the key: `Authorization: Basic …`.
        "Authorization: Basic hunter2==",
        "x-key=hunter2%0A",
        "x-key=hunter2%FF",
        "a=1,hunter2",
    ] {
        let error = invalid(text);
        let shown = format!("{error} {error:?}");
        assert!(
            !shown.contains("hunter2") && !shown.contains("Basic"),
            "{shown}"
        );
    }
}

#[test]
fn debug_never_shows_header_values_or_the_raw_flags() {
    let headers = OtlpHeaders::parse("x-api-key=hunter2").unwrap();
    let shown = format!("{headers:?}");
    assert!(
        shown.contains("x-api-key") && !shown.contains("hunter2"),
        "{shown}"
    );
    let args = [
        "liberty",
        "--otlp-endpoint",
        "http://c:4318",
        "--otlp-headers",
        "k=hunter2",
    ];
    let raw = Cli::try_parse_from(args).unwrap().flags;
    assert!(!format!("{raw:?}").contains("hunter2"));
}

#[test]
fn no_endpoint_means_no_export() {
    assert!(matches!(flags(None, None).export(no_env), Ok(None)));
}

#[test]
fn headers_without_an_endpoint_are_refused() {
    let error = flags(None, Some("a=1")).export(no_env).err().unwrap();
    assert!(matches!(
        error,
        TelemetryConfigError::HeadersWithoutEndpoint
    ));
}

#[test]
fn every_unhonoured_variable_is_refused_naming_what_to_use() {
    let names: BTreeSet<_> = UNHONOURED.iter().map(|row| row.variable).collect();
    assert_eq!(names.len(), UNHONOURED.len(), "a variable is listed twice");
    for row in UNHONOURED {
        assert!(row.variable.starts_with("OTEL_"), "{}", row.variable);
        let error = flags(Some("http://c:4318"), None)
            .export(env(row.variable, "x"))
            .err()
            .unwrap();
        assert!(
            matches!(error, TelemetryConfigError::Unhonoured(refused) if refused == *row),
            "{error}"
        );
        let shown = error.to_string();
        assert!(shown.contains(row.variable), "{shown}");
        if let Instead::Flag(flag) = row.instead {
            assert!(flag.starts_with("--") && shown.contains(flag), "{shown}");
        }
    }
}

#[test]
fn headers_given_as_a_flag_while_the_variable_holds_others_are_refused() {
    let given = flags(Some("http://c:4318"), Some("x-api-key=new"));
    let error = given
        .export(env(HEADERS_VAR, "x-api-key=old"))
        .err()
        .unwrap();
    assert!(matches!(error, TelemetryConfigError::HeadersShadowed));
    assert!(!error.to_string().contains("old"), "{error}");
    // The value clap took from the variable itself, or no variable: fine.
    assert!(given.export(env(HEADERS_VAR, "x-api-key=new")).is_ok());
    assert!(given.export(no_env).is_ok());
}

#[test]
fn a_full_configuration_exports_to_the_endpoint() {
    let export = flags(Some("http://c:4318"), Some("a=1"))
        .export(no_env)
        .unwrap()
        .unwrap();
    assert_eq!(
        export.endpoints.url(Signal::Metrics).as_deref(),
        Some("http://c:4318/v1/metrics")
    );
    assert_eq!(export.service_name, "liberty");
}

#[test]
fn a_signal_endpoint_is_used_as_given_and_overrides_the_base() {
    let mut given = flags(Some("http://base:4318/otlp"), None);
    given.otlp_traces_endpoint = Some(secret("https://tempo.example/ingest/spans"));
    let export = given.export(no_env).unwrap().unwrap();
    let url = |signal| export.endpoints.url(signal);
    assert_eq!(
        url(Signal::Traces).as_deref(),
        Some("https://tempo.example/ingest/spans")
    );
    assert_eq!(
        url(Signal::Logs).as_deref(),
        Some("http://base:4318/otlp/v1/logs")
    );
    assert_eq!(
        export.endpoints.origin(Signal::Traces).as_deref(),
        Some("https://tempo.example")
    );
}

#[test]
fn a_signal_endpoint_alone_exports_that_signal_only() {
    let mut given = flags(None, Some("a=1"));
    given.otlp_metrics_endpoint = Some(secret("http://mimir:9009/otlp/v1/metrics"));
    let export = given.export(no_env).unwrap().unwrap();
    assert!(export.endpoints.url(Signal::Metrics).is_some());
    assert_eq!(export.endpoints.url(Signal::Traces), None);
    assert_eq!(export.endpoints.url(Signal::Logs), None);
}

#[test]
fn a_bad_signal_endpoint_names_its_flag_never_its_text() {
    let mut given = flags(Some("http://c:4318"), None);
    given.otlp_logs_endpoint = Some(secret("http://user:hunter2@loki:3100"));
    let shown = given.export(no_env).err().unwrap().to_string();
    assert!(
        shown.contains("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT")
            && shown.contains("--otlp-logs-endpoint"),
        "{shown}"
    );
    assert!(!shown.contains("hunter2"), "{shown}");
}
