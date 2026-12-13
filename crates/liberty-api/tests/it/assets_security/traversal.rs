//! Path traversal and header injection through the two client-chosen
//! names, the vanity segment and `dl`: neither ever chooses the bytes
//! served (lookup is by hash in the path's dataset), and what reaches
//! `Content-Disposition` has no separator, control or quote character.
//! Exact names are unverified: fixture `dl-and-vanity`.

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, header};

/// What a name makes of a request for the file asset.
enum Answer {
    /// 200 with the asset's bytes and exactly this `Content-Disposition`.
    Served(Option<&'static str>),
    /// The same 404 as an unknown asset.
    NotFound,
}

/// Vanity segments (`/files/…/<sha1>.txt/<vanity>`), raw as sent.
const VANITY: &[(&str, Answer)] = &[
    (
        "..%2F..%2Fetc%2Fpasswd",
        Answer::Served(Some(
            "inline; filename=\".._.._etc_passwd\"; filename*=UTF-8''.._.._etc_passwd",
        )),
    ),
    (
        "..%5C..%5Cwin.ini",
        Answer::Served(Some(
            "inline; filename=\".._.._win.ini\"; filename*=UTF-8''.._.._win.ini",
        )),
    ),
    // A name of dots only is no name.
    ("%2e%2e", Answer::Served(None)),
    (
        "a%00b.txt",
        Answer::Served(Some("inline; filename=\"ab.txt\"; filename*=UTF-8''ab.txt")),
    ),
    (
        "a%0D%0ASet-Cookie:%20x=1",
        Answer::Served(Some(
            "inline; filename=\"aSet-Cookie: x=1\"; filename*=UTF-8''aSet-Cookie%3A%20x%3D1",
        )),
    ),
    // A right-to-left override cannot disguise the extension.
    (
        "%E2%80%AEtxt.exe",
        Answer::Served(Some(
            "inline; filename=\"txt.exe\"; filename*=UTF-8''txt.exe",
        )),
    ),
    // Decoded once: `%2e` stays text.
    (
        "%252e%252e",
        Answer::Served(Some(
            "inline; filename=\"_2e_2e\"; filename*=UTF-8''%252e%252e",
        )),
    ),
    // Fullwidth dots and solidus are letters of a name, not separators.
    (
        "%EF%BC%8E%EF%BC%8E%EF%BC%8F",
        Answer::Served(Some(
            "inline; filename=\"___\"; filename*=UTF-8''%EF%BC%8E%EF%BC%8E%EF%BC%8F",
        )),
    ),
    // Overlong UTF-8 (`../` as two-byte forms) is not UTF-8.
    ("%C0%AE%C0%AE%C0%AF", Answer::NotFound),
    // Unencoded separators make more than one vanity segment.
    ("../..", Answer::NotFound),
    ("x/../../d2", Answer::NotFound),
];

/// `dl` values, raw as sent: always an attachment.
const DOWNLOAD: &[(&str, Answer)] = &[
    (
        "..%2F..%2Fetc%2Fpasswd",
        Answer::Served(Some(
            "attachment; filename=\".._.._etc_passwd\"; filename*=UTF-8''.._.._etc_passwd",
        )),
    ),
    // No usable name: the document's original file name.
    (
        "%2e%2e",
        Answer::Served(Some(
            "attachment; filename=\"notes.txt\"; filename*=UTF-8''notes.txt",
        )),
    ),
    (
        "a%00b.txt",
        Answer::Served(Some(
            "attachment; filename=\"ab.txt\"; filename*=UTF-8''ab.txt",
        )),
    ),
    (
        "a%22b.txt",
        Answer::Served(Some(
            "attachment; filename=\"ab.txt\"; filename*=UTF-8''ab.txt",
        )),
    ),
    (
        "a%0D%0ASet-Cookie:%20x=1",
        Answer::Served(Some(
            "attachment; filename=\"aSet-Cookie: x=1\"; filename*=UTF-8''aSet-Cookie%3A%20x%3D1",
        )),
    ),
    (
        "%C0%AE%C0%AE%C0%AF",
        Answer::Served(Some(
            "attachment; filename=\"______\"; filename*=UTF-8''%EF%BF%BD%EF%BF%BD%EF%BF%BD%EF%BF%BD%EF%BF%BD%EF%BF%BD",
        )),
    ),
];

#[sqlx::test]
async fn names_never_choose_the_bytes_or_break_the_header(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"the only bytes".to_vec()).await;
    let base = format!("/files/p1/d1/{}", file.file);
    let unknown = cdn
        .get(&format!("/files/p1/d1/{}.txt", "ab".repeat(20)), &[])
        .await;
    let paths = VANITY
        .iter()
        .map(|(name, answer)| (format!("{base}/{name}"), answer))
        .chain(
            DOWNLOAD
                .iter()
                .map(|(name, answer)| (format!("{base}?dl={name}"), answer)),
        );
    for (path, answer) in paths {
        let response = cdn.get(&path, &[]).await;
        assert!(!response.headers.contains_key("set-cookie"), "{path}");
        match answer {
            Answer::Served(disposition) => {
                assert_eq!(response.status, 200, "{path}");
                assert_eq!(response.body.as_ref(), file.bytes.as_slice(), "{path}");
                assert_eq!(
                    header(&response, "content-disposition"),
                    *disposition,
                    "{path}"
                );
            }
            Answer::NotFound => {
                assert_eq!(response.status, 404, "{path}");
                assert_eq!(response.body, unknown.body, "{path}");
            }
        }
    }
}

/// No path segment climbs: each is a project, a dataset or an asset
/// name, or the request is refused before any blob is read: 400 for an
/// invalid dataset name (fixture `cdn-invalid-dataset`), 404 for a
/// project segment that is not the host's project, the 404 of an unknown
/// asset for a file name.
#[sqlx::test]
async fn no_segment_can_climb(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let file = cdn.file("d1", b"the only bytes".to_vec()).await;
    let name = &file.file;
    let paths = [
        (format!("/files/p1/../{name}"), 400),
        (format!("/files/p1/%2e%2e/{name}"), 400),
        (format!("/files/p1/%252e%252e/{name}"), 400),
        (format!("/files/p1/%EF%BC%8E%EF%BC%8E/{name}"), 400),
        (format!("/files/p1/x%2F..%2Fd1/{name}"), 400),
        (format!("/files/p1/d1%00/{name}"), 400),
        (format!("/files/p1/d1%0D%0A/{name}"), 400),
        (format!("/files/..%2Fp1/d1/{name}"), 404),
        (format!("/files/%2e%2e/d1/{name}"), 404),
        (format!("/files/p1/d1/..%2F..%2F{name}"), 404),
        (format!("/files/p1/d1/%2e%2e%2F{name}"), 404),
        (format!("/files/p1/d1/%252e%252e%252F{name}"), 404),
    ];
    let mut failures = Vec::new();
    for (path, status) in &paths {
        let response = cdn.get(path, &[]).await;
        assert_ne!(response.body.as_ref(), file.bytes.as_slice(), "{path}");
        if response.status != *status {
            failures.push(format!("{path}: {}, expected {status}", response.status));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(cdn.assets.counters().blob_reads, 0);
}
