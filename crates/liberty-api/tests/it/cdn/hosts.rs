//! Which hosts serve the CDN: the API hosts and the CDN host; and the CDN
//! host serves nothing else.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{Cdn, png, sanity_hosts};
use crate::data::lake::{ADMIN, GLOBAL_HOST, HOST};

#[sqlx::test]
async fn served_on_api_host_and_cdn_host(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}", image.file);
    let hosts = sanity_hosts();
    let project_host = format!("p1.{}", hosts.api);
    for host in [HOST, GLOBAL_HOST, hosts.cdn, project_host.as_str()] {
        let response = cdn.server.get(host, &path).await;
        assert_eq!(response.status, 200, "{host}");
        assert_eq!(response.body.as_ref(), image.bytes.as_slice(), "{host}");
    }
    // A project host serves only its own project's assets.
    assert_eq!(cdn.server.get("p2.localhost", &path).await.status, 404);
}

#[sqlx::test]
async fn the_cdn_host_serves_only_the_cdn_routes(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    for path in [
        "/v2021-06-07/projects/p1/datasets",
        "/v2021-06-07/projects/p1",
        "/v2021-06-07/users/me",
        "/v2021-06-07/data/query/d1?query=*",
        "/v1/ping",
        "/no/such/route",
    ] {
        let response = cdn
            .server
            .request("GET", sanity_hosts().cdn, path, &[ADMIN])
            .await;
        assert_eq!(response.status, 404, "{path} on the CDN host");
    }
    // The same project route answers on an API host.
    let response = cdn
        .server
        .request("GET", HOST, "/v2021-06-07/projects/p1/datasets", &[ADMIN])
        .await;
    assert_ne!(response.status, 404);
}
