//! End-to-end TLS tests of the Presentation preview iframe serving in the
//! intercept proxy: leaf certificate SAN, SNI acceptance, static serving with
//! SPA fallback, inert refusal of the iframe's hosted project, and explicit
//! 503 when no preview build directory is configured.

use axum::Router;
use camino::Utf8PathBuf;
use http_body_util::{BodyExt, Full};
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
    header::{CONTENT_TYPE, HOST},
};
use hyper_util::rt::TokioIo;
use xtask::intercept::{PREVIEW_HOST, Refusals};

use super::intercept::{Intercept, serve};

async fn get_preview(harness: &Intercept, path: &str) -> Response<Incoming> {
    let tls = harness.connect(PREVIEW_HOST).await.unwrap();
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
        .await
        .unwrap();
    tokio::spawn(connection);
    let request = Request::get(path)
        .header(HOST, PREVIEW_HOST)
        .body(Full::new(Bytes::new()))
        .unwrap();
    sender.send_request(request).await.unwrap()
}

#[tokio::test]
async fn serves_preview_iframe_over_tls_and_refuses_its_hosted_project() {
    let preview = tempfile::tempdir().unwrap();
    let dist = preview.path().join("dist");
    std::fs::create_dir_all(dist.join("assets")).unwrap();
    std::fs::write(dist.join("index.html"), "<html>preview-ok</html>").unwrap();
    std::fs::write(dist.join("assets").join("app.js"), "console.log(1);").unwrap();

    let upstream = serve(Router::new()).await;
    let harness =
        Intercept::with_preview(upstream, Some(Utf8PathBuf::from_path_buf(dist).unwrap())).await;

    let asset = get_preview(&harness, "/assets/app.js").await;
    assert_eq!(asset.status(), 200);
    assert_eq!(
        asset.headers()[CONTENT_TYPE],
        "text/javascript; charset=utf-8"
    );
    let body = asset.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, "console.log(1);");

    let spa = get_preview(&harness, "/some/page?preview=1").await;
    assert_eq!(spa.status(), 200);
    assert_eq!(spa.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
    let body = spa.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(body, "<html>preview-ok</html>");

    // The iframe's own hosted Sanity project is refused at TLS and classified as expected inert.
    let hosted = "ppsg7ml5.apicdn.sanity.io";
    assert!(harness.connect(hosted).await.is_err());
    let refused: Vec<String> = harness
        .proxy
        .refused_hosts
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect();
    assert!(refused.contains(&hosted.to_owned()), "{refused:?}");
    let classified = Refusals::classify(refused);
    assert_eq!(classified.unexpected, Vec::<String>::new());
    assert_eq!(classified.expected.len(), 1);
    assert_eq!(classified.expected[0].host, hosted);
}

#[tokio::test]
async fn preview_host_returns_503_when_preview_dir_is_unconfigured() {
    let upstream = serve(Router::new()).await;
    let unconfigured = Intercept::to(upstream).await;
    let res = get_preview(&unconfigured, "/").await;
    assert_eq!(res.status(), 503);
}
