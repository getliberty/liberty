//! The shapes of the `Authorization` header on a private asset (where
//! auth bypasses live), and a foreign token steered by
//! `X-Sanity-Project-ID`: the token is always checked for the path's
//! project, whatever the header says.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::cells::matrix;
use super::table::{Dataset, Host};
use crate::cdn::fixture::png;
use crate::data::lake::GLOBAL_HOST;

/// (the `Authorization` headers sent, in order; the status). 200 is the
/// private asset served; RFC 9110 §11.1: the scheme is case-insensitive
/// and separated by one or more spaces.
const SHAPES: &[(&[&str], u16)] = &[
    (&["Bearer viewer-token"], 200),
    (&["bearer viewer-token"], 200),
    (&["BEARER viewer-token"], 200),
    (&["Bearer  viewer-token"], 200),
    (&["Bearer"], 400),
    (&["Bearer "], 400),
    (&["Bearer viewer-token extra"], 400),
    (&["Bearer viewer\ttoken"], 400),
    (&["Token viewer-token"], 400),
    (&["viewer-token"], 400),
    (&["Bearer unknown-token"], 401),
    // `Authorization` is a single value (RFC 9110 §11.6.2): two headers
    // are refused, whichever comes first, so no proxy in front can
    // authorize one while the server reads the other.
    (&["Bearer viewer-token", "Basic dmlld2VyOg=="], 400),
    (&["Basic dmlld2VyOg==", "Bearer viewer-token"], 400),
    (&["Bearer viewer-token", "Bearer viewer-token"], 400),
    (&["Bearer p2-token", "Bearer viewer-token"], 400),
];

#[sqlx::test]
async fn every_header_shape_answers_as_listed(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = matrix(pool, &connect).await;
    let vault = Dataset::PrivateAssets.name();
    let image = cdn.image(vault, png(8, 6)).await;
    let path = format!("/images/p1/{vault}/{}", image.file);
    let mut failures = Vec::new();
    for (values, status) in SHAPES {
        let headers: Vec<_> = values.iter().map(|v| ("authorization", *v)).collect();
        for host in [Host::Api, Host::Cdn] {
            let response = cdn
                .server
                .request("GET", host.name(), &path, &headers)
                .await;
            let served = response.body == image.bytes;
            if response.status != *status || served != (*status == 200) {
                let got = response.status;
                failures.push(format!("{values:?} on {host:?}: {got}, expected {status}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[sqlx::test]
async fn a_project_header_cannot_steer_a_foreign_token(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = matrix(pool, &connect).await;
    let vault = Dataset::PrivateAssets.name();
    let image = cdn.image(vault, png(8, 6)).await;
    let path = format!("/images/p1/{vault}/{}", image.file);
    let sent = [
        ("authorization", "Bearer p2-token"),
        ("x-sanity-project-id", "p2"),
    ];
    let reads = cdn.assets.counters().blob_reads;
    // On the CDN host the header is ignored: the token is checked for the
    // path's project `p1`.
    let response = cdn
        .server
        .request("GET", Host::Cdn.name(), &path, &sent)
        .await;
    assert_eq!(response.status, 401);
    // On the global host the header names `p2`, and a `p1` path is refused.
    let response = cdn.server.request("GET", GLOBAL_HOST, &path, &sent).await;
    assert_eq!(response.status, 404);
    assert_eq!(cdn.assets.counters().blob_reads, reads);
}
