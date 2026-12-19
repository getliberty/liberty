//! The identifiers a client writes in a URL, a header or a body parse
//! without panicking, and every one that parses prints as text that parses
//! back to the same identifier.
//!
//! Covered: API versions (the path), perspectives (`perspective=`),
//! project ids (the host, `x-sanity-project-id`), dataset names (the path),
//! document, release and transaction ids, revisions (`ifRevisionID`), asset
//! ids and CDN asset paths.
//!
//! Run: `cargo fuzz run core_ids -- -timeout=5`.
#![no_main]

use std::fmt::{Debug, Display};
use std::str::FromStr;

use liberty_core::{
    ApiVersion, AssetId, CdnAssetId, CdnPath, DatasetName, DocumentId, Perspective, ProjectId,
    ReleaseId, Rev, TransactionId,
};

libfuzzer_sys::fuzz_target!(|text: &str| {
    round_trips::<ApiVersion>(text);
    round_trips::<Perspective>(text);
    round_trips::<ProjectId>(text);
    round_trips::<DatasetName>(text);
    round_trips::<DocumentId>(text);
    round_trips::<ReleaseId>(text);
    round_trips::<TransactionId>(text);
    round_trips::<Rev>(text);
    round_trips::<AssetId>(text);
    round_trips::<CdnAssetId>(text);
    if let Ok(path) = CdnPath::parse(text) {
        let printed = path.to_string();
        assert_eq!(CdnPath::parse(&printed).as_ref(), Ok(&path), "{text:?}");
    }
});

fn round_trips<T>(text: &str)
where
    T: FromStr + Display + PartialEq + Debug,
    T::Err: Debug,
{
    let Ok(parsed) = text.parse::<T>() else {
        return;
    };
    let printed = parsed.to_string();
    let reparsed = printed
        .parse::<T>()
        .unwrap_or_else(|error| panic!("{text:?} prints as {printed:?}, which fails: {error:?}"));
    assert_eq!(reparsed, parsed, "{text:?} prints as {printed:?}");
}
