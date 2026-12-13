//! Host scoping and foreign-project isolation on upload routes (M4 Task A14;
//! human review: authz).

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::table::{Host, Route};
use super::upload_cells::{UploadCreds, upload_matrix_server, upload_path};
use super::upload_table::UploadDataset;
use crate::cdn::fixture::{Cdn, png};
use crate::data::lake::GLOBAL_HOST;

async fn assert_upload_status(
    cdn: &Cdn,
    label: &str,
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    bytes: &[u8],
    expected: u16,
) {
    let resp = cdn.server.send("POST", host, path, headers, bytes).await;
    assert_eq!(resp.status, expected, "{label}: {:?}", resp.body);
}

async fn check_host_scoping(
    cdn: &Cdn,
    creds: &UploadCreds,
    route: Route,
    mime: &str,
    bytes: &[u8],
) {
    let path = upload_path(route, UploadDataset::Public.name(), "");
    let p1_viewer = format!("Bearer {}", creds.viewer);
    let p1_editor = format!("Bearer {}", creds.editor);
    let p1_admin = format!("Bearer {}", creds.admin);
    let p2_admin = format!("Bearer {}", creds.p2_admin);
    let admin = [("authorization", p1_admin.as_str()), ("content-type", mime)];

    assert_upload_status(cdn, "CDN host", Host::Cdn.name(), &path, &admin, bytes, 404).await;
    assert_upload_status(
        cdn,
        "foreign host",
        "p2.localhost",
        &path,
        &admin,
        bytes,
        401,
    )
    .await;
    assert_upload_status(
        cdn,
        "unknown project host",
        "unknownproj.localhost",
        &path,
        &admin,
        bytes,
        401,
    )
    .await;
    assert_upload_status(
        cdn,
        "project host p1 ignores X-Sanity-Project-ID: p2",
        "p1.localhost",
        &path,
        &[
            ("authorization", p2_admin.as_str()),
            ("x-sanity-project-id", "p2"),
            ("content-type", mime),
        ],
        bytes,
        401,
    )
    .await;
    assert_upload_status(
        cdn,
        "global host without project",
        GLOBAL_HOST,
        &path,
        &admin,
        bytes,
        401,
    )
    .await;

    for (label, token, expected) in [
        ("global + p1 header, p2 token", p2_admin.as_str(), 401),
        ("global + p1 header, p1 viewer", p1_viewer.as_str(), 403),
        ("global + p1 header, p1 editor", p1_editor.as_str(), 200),
    ] {
        let headers = [
            ("authorization", token),
            ("x-sanity-project-id", "p1"),
            ("content-type", mime),
        ];
        assert_upload_status(cdn, label, GLOBAL_HOST, &path, &headers, bytes, expected).await;
    }
}

#[sqlx::test]
async fn upload_host_scoping_and_foreign_project_isolation(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (cdn, creds) = upload_matrix_server(pool, &connect).await;
    let body = png(6, 5);
    check_host_scoping(&cdn, &creds, Route::Image, "image/png", &body).await;
    check_host_scoping(&cdn, &creds, Route::File, "text/plain", b"host-scope").await;
}
