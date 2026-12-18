//! Static file server for the vendored Presentation preview iframe build
//! (`vendor/sanity/dev/preview-iframe/dist/`).
//!
//! Matches upstream's `vercel.json` routing (`filesystem`, then fallback to
//! `/index.html`), except missing paths under `/assets/` return 404 and path
//! traversal attempts (including percent-encoded segments and symlinks escaping
//! the root) are rejected with 400/403 instead of falling back.

use std::path::Path;

use camino::Utf8Path;
use http_body_util::Full;
use hyper::{
    Method, Response, StatusCode, Uri,
    body::Bytes,
    header::{ALLOW, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue},
};

use super::path::{Target, parse_request_path, resolve_root, resolve_target};
use crate::intercept::proxy::text_answer;

/// MIME types for Vite build outputs, matched ASCII case-insensitively.
const MIME_TYPES: &[(&str, &str)] = &[
    ("html", "text/html; charset=utf-8"),
    ("js", "text/javascript; charset=utf-8"),
    ("mjs", "text/javascript; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("svg", "image/svg+xml"),
    ("png", "image/png"),
    ("json", "application/json; charset=utf-8"),
    ("map", "application/json; charset=utf-8"),
    ("ico", "image/x-icon"),
    ("woff2", "font/woff2"),
];

/// Serves a single request for the Presentation preview iframe out of `root`.
pub(in crate::intercept) async fn serve(
    root: &Utf8Path,
    method: &Method,
    uri: &Uri,
) -> Response<Full<Bytes>> {
    let head_only = match *method {
        Method::GET => false,
        Method::HEAD => true,
        _ => return method_not_allowed(),
    };
    let request_path = match parse_request_path(uri.path()) {
        Ok(path) => path,
        Err(reason) => return text_answer(StatusCode::BAD_REQUEST, &reason, head_only),
    };
    let canonical_root = match resolve_root(root).await {
        Ok(dir) => dir,
        Err((status, message)) => return text_answer(status, &message, head_only),
    };
    match resolve_target(&canonical_root, &request_path).await {
        Target::File { path, len } => file_response(&path, len, head_only).await,
        Target::Rejected(status, message) => text_answer(status, &message, head_only),
    }
}

async fn file_response(path: &Path, len: u64, head_only: bool) -> Response<Full<Bytes>> {
    if head_only {
        return ok_response(path, len, Bytes::new());
    }
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) => {
            return text_answer(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("reading preview file {}: {error}", path.display()),
                false,
            );
        }
    };
    let actual_len = bytes.len() as u64;
    ok_response(path, actual_len, Bytes::from(bytes))
}

fn ok_response(path: &Path, len: u64, body: Bytes) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(mime_type(path)));
    response
        .headers_mut()
        .insert(CONTENT_LENGTH, HeaderValue::from(len));
    response
}

fn mime_type(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|ext| ext.to_str()) else {
        return "application/octet-stream";
    };
    MIME_TYPES
        .iter()
        .find_map(|(suffix, mime)| ext.eq_ignore_ascii_case(suffix).then_some(*mime))
        .unwrap_or("application/octet-stream")
}

fn method_not_allowed() -> Response<Full<Bytes>> {
    let mut response = text_answer(
        StatusCode::METHOD_NOT_ALLOWED,
        "only GET and HEAD are allowed for the preview iframe",
        false,
    );
    response
        .headers_mut()
        .insert(ALLOW, HeaderValue::from_static("GET, HEAD"));
    response
}

#[cfg(test)]
mod tests {
    use camino::Utf8Path;
    use http_body_util::BodyExt as _;
    use hyper::{
        Method, StatusCode, Uri,
        header::{ALLOW, CONTENT_LENGTH, CONTENT_TYPE},
    };

    use super::{mime_type, serve};

    async fn body_text(
        response: hyper::Response<http_body_util::Full<hyper::body::Bytes>>,
    ) -> String {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn preview_iframe_served_from_vendored_build() {
        let dir = tempfile::tempdir().unwrap();
        let dist = dir.path().join("dist");
        let assets = dist.join("assets");
        let sub = dist.join("sub");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let index_html = "<!doctype html><html><body>preview</body></html>";
        let app_js = "export const ok = true;";
        std::fs::write(dist.join("index.html"), index_html).unwrap();
        std::fs::write(assets.join("app.js"), app_js).unwrap();
        std::fs::write(dir.path().join("secret.txt"), "top-secret").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("secret.txt"), dist.join("escape.txt"))
                .unwrap();
            std::os::unix::fs::symlink(&outside, dist.join("out")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("no-such-target"), dist.join("dangling"))
                .unwrap();
        }

        let root = Utf8Path::from_path(&dist).unwrap();

        // Root index.html via GET
        let res = serve(root, &Method::GET, &Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(body_text(res).await, index_html);

        // HEAD keeps headers and length, returns empty body
        let res = serve(root, &Method::HEAD, &Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
        assert_eq!(res.headers()[CONTENT_LENGTH], index_html.len().to_string());
        assert_eq!(body_text(res).await, "");

        // Built Vite asset with JS MIME type and query string stripped
        let res = serve(
            root,
            &Method::GET,
            &Uri::from_static("/assets/app.js?v=123"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            res.headers()[CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        assert_eq!(body_text(res).await, app_js);

        // SPA fallback matching vercel.json for non-asset routes, existing subdir, and path-under-file
        for spa_path in ["/posts/hello?preview=1", "/sub/", "/index.html/sub"] {
            let uri: Uri = spa_path.parse().unwrap();
            let res = serve(root, &Method::GET, &uri).await;
            assert_eq!(res.status(), StatusCode::OK, "{spa_path}");
            assert_eq!(res.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
            assert_eq!(body_text(res).await, index_html, "{spa_path}");
        }

        // Missing file, directory, or path-under-file under /assets/ is 404, not SPA fallback
        for missing_asset in ["/assets/missing.js", "/assets/", "/assets/app.js/foo"] {
            let uri: Uri = missing_asset.parse().unwrap();
            let res = serve(root, &Method::GET, &uri).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{missing_asset}");
        }

        // RFC 9110 HEAD error responses carry matching Content-Length and empty body
        for (path, expected_status) in [
            ("/assets/missing.js", StatusCode::NOT_FOUND),
            ("/../x", StatusCode::BAD_REQUEST),
        ] {
            let uri: Uri = path.parse().unwrap();
            let get_res = serve(root, &Method::GET, &uri).await;
            let head_res = serve(root, &Method::HEAD, &uri).await;
            assert_eq!(head_res.status(), expected_status, "{path}");
            assert_eq!(
                head_res.headers()[CONTENT_LENGTH],
                get_res.headers()[CONTENT_LENGTH],
                "{path}"
            );
            assert_eq!(body_text(head_res).await, "", "{path}");
        }

        // Non-GET/HEAD methods are 405
        let res = serve(root, &Method::POST, &Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(res.headers()[ALLOW], "GET, HEAD");

        // Path traversal, encoded slash, and null-byte/backslash rejections (never SPA fallback)
        for bad in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/%2e%2e%2fsecret.txt",
            "/assets/../index.html",
            "/foo%00bar",
            "/foo%5cbar",
        ] {
            let uri: Uri = bad.parse().unwrap();
            let res = serve(root, &Method::GET, &uri).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
            assert!(!body_text(res).await.contains("top-secret"), "{bad}");
        }

        // Double-encoding decodes once (never resolves to `..` or leaks secret.txt)
        let res = serve(
            root,
            &Method::GET,
            &Uri::from_static("/%252e%252e/secret.txt"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body_text(res).await, index_html);

        // An invalid escape stays literal text (a missing asset); bytes that
        // decode to invalid UTF-8 are refused
        for (path, status) in [
            ("/assets/%zz.js", StatusCode::NOT_FOUND),
            ("/%ff", StatusCode::BAD_REQUEST),
        ] {
            let uri: Uri = path.parse().unwrap();
            assert_eq!(
                serve(root, &Method::GET, &uri).await.status(),
                status,
                "{path}"
            );
        }

        // Symlinks escaping root (file, parent dir with missing child) and dangling symlinks -> 403
        #[cfg(unix)]
        for escape in [
            "/escape.txt",
            "/out/nonexistent",
            "/dangling",
            "/dangling/sub",
        ] {
            let uri: Uri = escape.parse().unwrap();
            let res = serve(root, &Method::GET, &uri).await;
            assert_eq!(res.status(), StatusCode::FORBIDDEN, "{escape}");
            assert!(!body_text(res).await.contains("top-secret"), "{escape}");
        }

        // Missing root directory returns 503 with actionable message
        let missing = root.join("does-not-exist");
        let res = serve(&missing, &Method::GET, &Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(res).await.contains("cargo xtask setup"));

        // Root pointing at a regular file returns 503
        let file_as_root = root.join("index.html");
        let res = serve(&file_as_root, &Method::GET, &Uri::from_static("/")).await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(res).await.contains("not a directory"));

        // Existing dist/ missing index.html returns 503
        let empty_dist = dir.path().join("empty-dist");
        std::fs::create_dir_all(&empty_dist).unwrap();
        let res = serve(
            Utf8Path::from_path(&empty_dist).unwrap(),
            &Method::GET,
            &Uri::from_static("/"),
        )
        .await;
        assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(body_text(res).await.contains("cargo xtask setup"));
    }

    #[test]
    fn mime_types_cover_vite_outputs() {
        for (file, expected) in [
            ("index.html", "text/html; charset=utf-8"),
            ("app.js", "text/javascript; charset=utf-8"),
            ("chunk.mjs", "text/javascript; charset=utf-8"),
            ("style.css", "text/css; charset=utf-8"),
            ("logo.svg", "image/svg+xml"),
            ("icon.png", "image/png"),
            ("manifest.json", "application/json; charset=utf-8"),
            ("app.js.map", "application/json; charset=utf-8"),
            ("favicon.ico", "image/x-icon"),
            ("inter.woff2", "font/woff2"),
            ("blob.bin", "application/octet-stream"),
            ("noext", "application/octet-stream"),
        ] {
            assert_eq!(mime_type(std::path::Path::new(file)), expected, "{file}");
        }
    }
}
