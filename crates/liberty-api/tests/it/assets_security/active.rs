//! Active content served from the API origin (stored XSS, plan Review
//! Focus 3): every response is `nosniff` with the sandbox CSP, so nothing
//! an uploader wrote runs; HTML, XHTML, JavaScript, XML and unknown types
//! are also attachments. SVG stays inline (images are shown in place) and
//! is defused by the sandbox. For hosted CDN differences see fixtures
//! `headers-file-pdf` and `headers-original-image`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, header, scope};

const SANDBOX: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:";

const SCRIPT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="6"><script>alert(document.domain)</script></svg>"#;

const SCRIPT_HTML: &[u8] = b"<!doctype html><script>alert(document.domain)</script>";

/// How a stored file is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Inline,
    Attachment,
}

/// Uploaded files: (extension, declared type, how it is shown). The
/// declared type is served as stored.
const FILES: &[(&str, &str, Shown)] = &[
    ("html", "text/html", Shown::Attachment),
    ("xhtml", "application/xhtml+xml", Shown::Attachment),
    ("js", "text/javascript", Shown::Attachment),
    ("js", "application/javascript", Shown::Attachment),
    ("xml", "text/xml", Shown::Attachment),
    ("bin", "application/x-unknown", Shown::Attachment),
    ("svg", "image/svg+xml", Shown::Inline),
    // HTML bytes declared as an image: `nosniff` keeps them an image.
    ("png", "image/png", Shown::Inline),
];

/// The headers every asset response carries.
fn assert_defused(response: &liberty_testkit::TestResponse, what: &str) {
    assert_eq!(
        header(response, "content-security-policy"),
        Some(SANDBOX),
        "{what}"
    );
    assert_eq!(
        header(response, "x-content-type-options"),
        Some("nosniff"),
        "{what}"
    );
}

#[sqlx::test]
async fn active_files_are_attachments_under_the_sandbox(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    for &(ext, declared, shown) in FILES {
        // Distinct bytes per row, so each row is its own asset.
        let bytes = [SCRIPT_HTML, declared.as_bytes()].concat();
        let file = cdn.file_as("d1", bytes, ext, declared).await;
        let response = cdn.get(&format!("/files/p1/d1/{}", file.file), &[]).await;
        let what = format!("{ext} as {declared}");
        assert_eq!(response.status, 200, "{what}");
        assert_eq!(header(&response, "content-type"), Some(declared), "{what}");
        assert_defused(&response, &what);
        let disposition = header(&response, "content-disposition");
        let attachment = disposition.is_some_and(|d| d.starts_with("attachment"));
        assert_eq!(
            attachment,
            shown == Shown::Attachment,
            "{what}: {disposition:?}"
        );
    }
}

#[sqlx::test]
async fn an_svg_image_is_inline_under_the_sandbox(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", SCRIPT_SVG.to_vec()).await;
    for query in ["", "?w=4", "?fm=png"] {
        let path = format!("/images/p1/d1/{}{query}", image.file);
        let response = cdn.get(&path, &[]).await;
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(
            header(&response, "content-type"),
            Some("image/svg+xml"),
            "{path}"
        );
        assert_eq!(
            response.body.as_ref(),
            SCRIPT_SVG,
            "never rasterised: {path}"
        );
        assert_defused(&response, &path);
        assert_eq!(header(&response, "content-disposition"), None, "{path}");
    }
    // With `dl` it is a download like any asset.
    let path = format!("/images/p1/d1/{}?dl", image.file);
    let response = cdn.get(&path, &[]).await;
    let disposition = header(&response, "content-disposition").unwrap();
    assert!(disposition.starts_with("attachment"), "{disposition}");
    assert_defused(&response, &path);
}

/// Asset documents an editor forged over stored bytes (an editor can
/// write any document through mutate): a declared type never reaches an
/// image response, and a stored type that is no media type is unknown
/// content.
#[sqlx::test]
async fn forged_declared_types_never_turn_bytes_into_html(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let image = cdn.image("d1", SCRIPT_SVG.to_vec()).await;
    let file = cdn.file("d1", SCRIPT_HTML.to_vec()).await;
    let sha1 = |id: &str| id.split('-').nth(1).unwrap().to_owned();
    let (image_sha1, file_sha1) = (sha1(&image.id), sha1(&file.id));
    let size = image.file.split(['-', '.']).nth(1).unwrap().to_owned();
    let forged = [
        (
            format!("image-{image_sha1}-{size}-html"),
            "sanity.imageAsset",
            "text/html",
            format!("/images/p1/d1/{image_sha1}-{size}.html"),
            "image/svg+xml",
        ),
        (
            format!("file-{file_sha1}-html"),
            "sanity.fileAsset",
            "text html",
            format!("/files/p1/d1/{file_sha1}.html"),
            "application/octet-stream",
        ),
    ];
    for (id, kind, declared, path, served) in &forged {
        let body = format!(r#"{{"_id":"{id}","_type":"{kind}","mimeType":"{declared}"}}"#);
        cdn.document(&scope("d1"), body).await;
        let response = cdn.get(path, &[]).await;
        assert_eq!(response.status, 200, "{path}");
        assert_eq!(header(&response, "content-type"), Some(*served), "{path}");
        assert_defused(&response, path);
        let inline =
            header(&response, "content-disposition").is_none_or(|d| d.starts_with("inline"));
        assert_eq!(inline, *served == "image/svg+xml", "{path}");
    }
}
