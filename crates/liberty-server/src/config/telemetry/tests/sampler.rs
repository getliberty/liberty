//! `--traces-sampler` and `--traces-sampler-arg`: the OpenTelemetry
//! names, the default, and the refusals where the SDK would fall back to
//! sampling every trace.

use clap::Parser as _;

use super::super::sampler::{RemoteSampled, RootSampling, SampleRatio, TraceSampling};
use super::super::{OtlpExport, TelemetryConfigError};
use super::{Cli, no_env};

/// What `liberty --otlp-endpoint http://c:4318 <args>` exports, or
/// clap's refusal.
fn parsed(args: &[&str]) -> Result<Result<Option<OtlpExport>, TelemetryConfigError>, clap::Error> {
    let base = ["liberty", "--otlp-endpoint", "http://c:4318"];
    Cli::try_parse_from(base.iter().chain(args)).map(|cli| cli.flags.export(no_env))
}

#[test]
fn default_sampler_is_parent_based_ratio() {
    let export = parsed(&[]).unwrap().unwrap().unwrap();
    let ratio: SampleRatio = "0.05".parse().unwrap();
    assert_eq!(
        export.sampling,
        TraceSampling {
            root: RootSampling::Ratio(ratio),
            parent_based: true,
            remote_sampled: RemoteSampled::Capped,
        }
    );
}

#[test]
fn every_otel_sampler_name_parses_and_its_arg_is_checked() {
    for name in [
        "always_on",
        "always_off",
        "traceidratio",
        "parentbased_always_on",
        "parentbased_always_off",
        "parentbased_traceidratio",
    ] {
        assert!(
            parsed(&["--traces-sampler", name]).unwrap().is_ok(),
            "{name}"
        );
    }
    // A name this SDK does not implement, or a ratio out of range, fails
    // instead of falling back to sampling everything (the SDK's way).
    for args in [
        ["--traces-sampler", "jaeger_remote"],
        ["--traces-sampler-arg", "1.5"],
        ["--traces-sampler-arg", "NaN"],
        ["--traces-sampler-arg", "half"],
    ] {
        assert!(parsed(&args).is_err(), "{args:?}");
    }
    let ignored = parsed(&[
        "--traces-sampler",
        "always_on",
        "--traces-sampler-arg",
        "0.5",
    ]);
    assert!(matches!(
        ignored.unwrap(),
        Err(TelemetryConfigError::Sampler(_))
    ));
    let ratio = parsed(&[
        "--traces-sampler",
        "traceidratio",
        "--traces-sampler-arg",
        "0.25",
    ]);
    assert_eq!(
        ratio.unwrap().unwrap().unwrap().sampling,
        TraceSampling {
            root: RootSampling::Ratio("0.25".parse().unwrap()),
            parent_based: false,
            remote_sampled: RemoteSampled::Capped,
        }
    );
}
