//! What a client sends and reads over HTTP: its listen request, the next
//! listener event, and the stored document (Studio's snapshot).

use std::time::Duration;

use liberty_testkit::{TestServer, TestStream};
use liberty_value::Value;

use super::client::Listen;
use crate::data::lake::{ADMIN, HOST};

/// Longer than a tailer needs after a commit (it is woken by `NOTIFY`).
const WAIT: Duration = Duration::from_secs(5);

/// The listen path of a client on the pair `ids`: Studio's parameters,
/// plus the bodies and filter `listen` asks for.
pub(super) fn listen_path(ids: &[String; 2], listen: Listen) -> String {
    let query = match listen {
        Listen::Pair | Listen::Bodies => "*[_id in $ids]",
        Listen::BodiesOfType => r#"*[_id in $ids && _type == "author"]"#,
    };
    let mut params = form_urlencoded::Serializer::new(String::new());
    params
        .append_pair("tag", "document.pair.listen")
        .append_pair("query", query)
        .append_pair("$ids", &serde_json::to_string(ids).unwrap())
        .append_pair("includeAllVersions", "true")
        .append_pair("enableResume", "true")
        .append_pair("effectFormat", "mendoza");
    if listen != Listen::Pair {
        params
            .append_pair("includeResult", "true")
            .append_pair("includePreviousRevision", "true");
    }
    format!("/v2025-02-19/data/listen/d1?{}", params.finish())
}

/// The stored document `id`, or `None`.
pub(super) async fn snapshot(server: &TestServer, id: &str) -> Option<Value> {
    let path = format!("/v2025-02-19/data/doc/d1/{id}");
    let response = server.request("GET", HOST, &path, &[ADMIN]).await;
    let doc = &response.json()["documents"][0];
    (!doc.is_null()).then(|| doc.to_string().parse().unwrap())
}

/// `(event name, id, data)` of the next named event; `None` when none
/// comes within [`WAIT`].
pub(super) async fn next(stream: &mut TestStream) -> Option<(String, String, serde_json::Value)> {
    loop {
        let block = tokio::time::timeout(WAIT, stream.next_event(2 * WAIT))
            .await
            .ok()
            .flatten()?;
        let (mut name, mut id, mut data) = (String::new(), String::new(), serde_json::Value::Null);
        for line in block.lines() {
            if let Some(value) = line.strip_prefix("event: ") {
                value.clone_into(&mut name);
            } else if let Some(value) = line.strip_prefix("id: ") {
                value.clone_into(&mut id);
            } else if let Some(value) = line.strip_prefix("data: ") {
                data = serde_json::from_str(value).unwrap();
            }
        }
        if !name.is_empty() {
            return Some((name, id, data));
        }
    }
}
