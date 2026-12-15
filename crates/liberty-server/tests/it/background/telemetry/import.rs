//! An import must flush even when the report fails or the archive cannot open.

use liberty_testkit::HttpCollector;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{Counter, Data, Key, Value, logs, metrics, number_data_point, spans, text};
use crate::import_cli::{MISSING_BYTES, import_into, job_of, missing_asset, prepare, url_of};

#[sqlx::test(migrations = false)]
async fn import_exports_progress_on_exit(_pool: PgPoolOptions, connect: PgConnectOptions) {
    let url = url_of(&connect);
    prepare(&url);
    let (dir, filename) = missing_asset();
    let run = |source: &std::path::Path, flags: &[&str]| {
        let collector = HttpCollector::answering();
        let endpoint = collector.url();
        let mut args = vec![
            "--otlp-endpoint",
            &endpoint,
            "--otlp-headers",
            "x-test=headercanary",
            "--traces-sampler",
            "always_on",
        ];
        args.extend_from_slice(flags);
        let output = import_into(&url, source, "p1", "privatecanary", &args);
        (output, collector)
    };
    let (failed, first) = run(dir.path(), &[]);
    assert_eq!(failed.status.code(), Some(1), "{failed:?}");
    let job = job_of(std::str::from_utf8(&failed.stdout).unwrap());
    check(&first, "failed", 1, 0);
    std::fs::create_dir(dir.path().join("files")).unwrap();
    std::fs::write(dir.path().join("files").join(&filename), MISSING_BYTES).unwrap();
    let (complete, resumed) = run(dir.path(), &["--resume", &job]);
    assert!(complete.status.success(), "{complete:?}");
    check(&resumed, "complete", 0, 1);
    let (error, absent) = run(&dir.path().join("absent"), &[]);
    assert_eq!(error.status.code(), Some(1));
    check(&absent, "error", 0, 0);
    for export in [first, resumed, absent]
        .iter()
        .flat_map(HttpCollector::exports)
    {
        assert!(
            export
                .headers
                .iter()
                .any(|header| header.contains("headercanary"))
        );
        let body = String::from_utf8_lossy(&export.body);
        for marker in [
            &job,
            &filename,
            dir.path().to_str().unwrap(),
            "privatecanary",
            "headercanary",
        ] {
            assert!(!body.contains(marker), "sensitive data in import telemetry");
        }
    }
}

fn check(collector: &HttpCollector, outcome: &str, writes: i64, assets: i64) {
    let traces = spans(collector);
    assert_eq!(traces.len(), 1);
    let span = &traces[0];
    assert_eq!(span.name, "liberty.import");
    assert_eq!(text(&span.attributes, Key::LibertyOutcome), outcome);
    let mut events = logs(collector);
    let event = events.next().expect("completion log");
    assert_eq!(
        event.body.unwrap().value,
        Some(Value::StringValue("import finished".into()))
    );
    assert_eq!(text(&event.attributes, Key::LibertyOutcome), outcome);
    assert!(events.next().is_none());

    let measurements = metrics(collector);
    for (counter, count) in [
        (Counter::ImportAttempts, 1),
        (Counter::ImportWrites, writes),
        (Counter::ImportAssetFiles, assets),
    ] {
        let metric = measurements
            .iter()
            .rev()
            .find(|m| m.name == counter.spec().name);
        if count == 0 {
            assert!(metric.is_none(), "unexpected {counter:?}");
            continue;
        }
        let Some(Data::Sum(sum)) = metric.and_then(|m| m.data.as_ref()) else {
            panic!("missing counter {counter:?}");
        };
        assert_eq!(sum.data_points.len(), 1);
        let point = &sum.data_points[0];
        assert_eq!(point.value, Some(number_data_point::Value::AsInt(count)));
        assert_eq!(point.attributes.len(), counter.spec().attributes.len());
        if counter == Counter::ImportAttempts {
            assert_eq!(text(&point.attributes, Key::LibertyOutcome), outcome);
        }
    }
}
