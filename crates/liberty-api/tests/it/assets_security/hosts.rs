//! `Host:` spoofing: only a configured CDN host is the CDN host (case,
//! port and a trailing dot aside); a impostor is an unknown host or an
//! API host, and neither gives the CDN scope. That the CDN host serves
//! nothing but the CDN routes is `cdn::hosts`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, png, sanity_hosts};
use crate::data::lake::GLOBAL_HOST;

#[sqlx::test]
async fn only_a_configured_cdn_host_is_the_cdn(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}", image.file);
    let host = sanity_hosts().cdn;
    let same_host = [
        host.to_ascii_uppercase(),
        format!("{host}:443"),
        format!("{host}."),
    ];
    for spelling in &same_host {
        let response = cdn.server.get(spelling, &path).await;
        assert_eq!(response.status, 200, "{spelling}");
    }
    // (host, status): an unknown suffix is refused before routing; a
    // project host of the wrong project is that project's 404.
    let impostors = [
        (format!("{host}.evil.example"), 400),
        (format!("evil.{host}"), 400),
        (format!("{host}x"), 400),
        ("cdn.evil.example".to_owned(), 400),
        ("cdn.localhost".to_owned(), 404),
    ];
    for (spoof, status) in &impostors {
        let response = cdn.server.get(spoof, &path).await;
        assert_eq!(response.status, *status, "{spoof}");
        assert_ne!(response.body.as_ref(), image.bytes.as_slice(), "{spoof}");
    }
}

#[sqlx::test]
async fn a_project_header_cannot_move_the_cdn_host(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", png(8, 6)).await;
    let path = format!("/images/p1/d1/{}", image.file);
    let header = [("x-sanity-project-id", "p2")];
    // On the CDN host the path's project is the project; the header is
    // ignored.
    let response = cdn
        .server
        .request("GET", sanity_hosts().cdn, &path, &header)
        .await;
    assert_eq!(response.status, 200);
    // On the global API host the header names the project, and a path of
    // another project is refused.
    let response = cdn.server.request("GET", GLOBAL_HOST, &path, &header).await;
    assert_eq!(response.status, 404);
}
