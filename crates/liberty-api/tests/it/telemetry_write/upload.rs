//! An upload's asset document commit is a timed commit
//! (`liberty.commit.duration`): a new image and its deduplicated second
//! upload each record one, `committed`.

use std::sync::Arc;

use liberty_api::telemetry::{AttributeValue, Telemetry};
use liberty_core::Limits;
use liberty_core::telemetry::{AttributeKey, Histogram};
use liberty_testkit::{CapturingRecorder, Instrument};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, Setup, png};
use crate::data::lake::{ADMIN, HOST, store};

#[sqlx::test]
async fn an_upload_times_its_document_commit(pool: PgPoolOptions, connect: PgConnectOptions) {
    let recorder = Arc::new(CapturingRecorder::default());
    let telemetry = Telemetry::new(recorder.clone(), Limits::DEFAULT.telemetry);
    let setup = Setup {
        state: Box::new(move |state| state.telemetry(telemetry)),
        ..Setup::default()
    };
    let cdn = Cdn::with(store(pool, &connect, &[]).await, setup).await;
    let headers = [ADMIN, ("content-type", "image/png")];
    let path = "/v2021-06-07/assets/images/d1";
    let image = png(8, 6);
    for _ in 0..2 {
        let response = cdn.server.send("POST", HOST, path, &headers, &image).await;
        assert_eq!(response.status, 200, "{:?}", response.body);
    }
    let results: Vec<_> = recorder
        .of(Instrument::Histogram(Histogram::CommitDuration))
        .iter()
        .map(|commit| commit.get(AttributeKey::LibertyCommitResult).unwrap())
        .collect();
    assert_eq!(results, [AttributeValue::Static("committed"); 2]);
}
