//! The dev login over the server's own TLS and HTTP/2, as `cargo xtask
//! dev` serves it: the provider URL is https (the connection's scheme) and
//! names the `:authority` host with its port (HTTP/2 sends no `Host`; a
//! lost port was a live bug), and the round trip
//! (login, redirect to the Studio with the sid, sid for token under CORS)
//! works from the plain-HTTP Studio origin.

use http::StatusCode;
use http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, LOCATION};
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use liberty_api::DEV_PROVIDER;

use super::session::{self, HOST, LOGIN_SECRET, STUDIO, TOKEN};
use crate::tls_client::{self, get, tls_server};

/// The body of `response` as JSON.
async fn json(response: http::Response<Incoming>) -> serde_json::Value {
    let body = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn the_dev_login_round_trip_works_over_tls_and_h2() {
    let (server, tls) = tls_server(session::offline()).await;
    let sender = tls_client::h2(&server, &tls, HOST).await;
    let send = |request| sender.clone().send_request(request);
    // As a browser sends it: `:authority` with the port, no `Host`.
    let authority = format!("{HOST}:{}", server.addr().port());

    let providers = json(
        send(get(&authority, "/v2026-11-24/auth/providers", &[]))
            .await
            .unwrap(),
    )
    .await;
    let url = providers["providers"][0]["url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        url,
        format!("https://{authority}/v2026-11-24/auth/login/{DEV_PROVIDER}")
    );

    let path = url.trim_start_matches(&format!("https://{authority}"));
    let login = format!("{path}/{LOGIN_SECRET}?origin=http%3A%2F%2Flocalhost%3A3333%2F");
    let login = send(get(&authority, &login, &[])).await.unwrap();
    assert_eq!(login.status(), StatusCode::FOUND);
    let location = login.headers()[LOCATION].to_str().unwrap().to_owned();
    let sid = location
        .strip_prefix(&format!("{STUDIO}/#sid="))
        .unwrap_or_else(|| panic!("{location}"));

    let fetch = format!("/v2026-11-24/auth/fetch?sid={sid}");
    let fetched = send(get(&authority, &fetch, &[("origin", STUDIO)]))
        .await
        .unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(fetched.headers()[ACCESS_CONTROL_ALLOW_ORIGIN], STUDIO);
    assert_eq!(json(fetched).await["token"], TOKEN);
}
