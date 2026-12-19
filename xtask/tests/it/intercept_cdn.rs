//! End-to-end TLS and HTTP forwarding of intercepted Sanity CDN hosts
//! (`cdn.sanity.work`, `cdn.sanity.io`): exact hosts reach Liberty with their
//! original `Host` header, while subdomains are refused at TLS.

use axum::Router;
use http_body_util::{BodyExt as _, Full};
use hyper::{Request, body::Bytes, header::HOST};
use hyper_util::rt::TokioIo;
use xtask::intercept;

use super::intercept::{Intercept, echo, serve};

#[tokio::test]
async fn forwards_cdn_host_and_refuses_cdn_subdomain() {
    let harness = Intercept::to(serve(Router::new().fallback(echo)).await).await;
    for &cdn_host in intercept::INTERCEPT_CDN_HOSTS {
        let tls = harness.connect(cdn_host).await.unwrap();
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        tokio::spawn(connection);
        let request = Request::get("/images/p1/d1/abc-1x1.png")
            .header(HOST, cdn_host)
            .body(Full::<Bytes>::default())
            .unwrap();
        let response = sender.send_request(request).await.unwrap();
        assert_eq!(response.status(), 200, "{cdn_host}");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, format!("{cdn_host} /images/p1/d1/abc-1x1.png "));

        let subdomain = format!("sub.{cdn_host}");
        assert!(
            harness.connect(&subdomain).await.is_err(),
            "subdomain {subdomain} must be refused at TLS"
        );
        assert!(
            harness
                .proxy
                .refused_hosts
                .lock()
                .unwrap()
                .contains(&subdomain),
            "{subdomain} must be recorded as refused"
        );
    }
}
