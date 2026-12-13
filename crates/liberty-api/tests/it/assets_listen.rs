//! Uploads seen through the listener (M4 Task A12): an upload creates its
//! asset document through the commit path, so a listener sees it appear
//! as it sees any other create (the Studio preview store relies on it).

use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::cdn::fixture::{Cdn, png};
use crate::data::lake::{ADMIN, HOST};

/// Long enough for the sequencer to publish the commit.
const WAIT: Duration = Duration::from_secs(10);

/// The `data` of the SSE block `block`, if it is a `mutation` event.
fn mutation(block: &str) -> Option<serde_json::Value> {
    let mut lines = block.lines();
    if lines.next()? != "event: mutation" {
        return None;
    }
    let data = lines.find_map(|line| line.strip_prefix("data: "))?;
    Some(serde_json::from_str(data).unwrap())
}

#[sqlx::test]
async fn upload_appears_on_listener_as_create(pool: PgPoolOptions, connect: PgConnectOptions) {
    let cdn = Cdn::new(pool, &connect).await;
    let listen = "/v2021-06-07/data/listen/d1?query=*%5B_type%3D%3D%22sanity.imageAsset%22%5D";
    let mut stream = cdn.server.open_stream(HOST, listen, &[ADMIN]).await;
    assert_eq!(stream.status, 200);
    let welcome = stream.next_event(WAIT).await.unwrap();
    assert!(welcome.starts_with("event: welcome"), "{welcome}");
    let headers = [ADMIN, ("content-type", "image/png")];
    let path = "/v2021-06-07/assets/images/d1";
    let uploaded = cdn
        .server
        .send("POST", HOST, path, &headers, png(8, 6))
        .await;
    assert_eq!(uploaded.status, 200, "{:?}", uploaded.body);
    let id = uploaded.json()["document"]["_id"].clone();
    let event = loop {
        let block = stream
            .next_event(WAIT)
            .await
            .expect("the stream stays open");
        if let Some(event) = mutation(&block) {
            break event;
        }
    };
    assert_eq!(event["documentId"], id);
    assert_eq!(event["transition"], "appear");
}
