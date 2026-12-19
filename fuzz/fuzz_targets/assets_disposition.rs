//! `Content-Disposition` for any download name never holds CR, LF, an
//! unescaped quote or a control character.
//!
//! The name goes in through every door a client has (`dl=`, the vanity path
//! segment) and the header that comes out is checked as a parser would
//! read it.
#![no_main]

use liberty_assets::{
    Conditional, ContentSource, Delivery, Naming, Negotiation, Representation, ServePolicy,
    original_etag,
};
use liberty_core::Sha1Hex;
use liberty_image::params::Download;
use liberty_store::AssetAccess;

libfuzzer_sys::fuzz_target!(|name: &str| {
    let etag = original_etag(&Sha1Hex::from_bytes([0xda; 20]));
    let policy = ServePolicy::new(AssetAccess::Public);
    let download = Download::Named(name.to_owned());
    for naming in [
        Naming {
            download: Some(&download),
            ..Naming::default()
        },
        Naming {
            vanity: Some(name),
            ..Naming::default()
        },
        Naming {
            original: Some(name),
            download: Some(&Download::Original),
            vanity: None,
        },
    ] {
        let rep = Representation {
            content: ContentSource::Declared("text/html"),
            etag: etag.clone(),
            last_modified: None,
            len: 1,
            negotiation: Negotiation::Fixed,
            naming,
        };
        let Ok(Delivery::Full(headers)) = policy.deliver(&Conditional::default(), None, &rep)
        else {
            panic!("a name must never make a response fail");
        };
        let value = headers
            .as_map()
            .get("content-disposition")
            .expect("active content is always an attachment");
        let value = value.to_str().expect("the header is ASCII");
        assert!(!value.chars().any(char::is_control), "{value:?}");
        assert!(value.starts_with("attachment"), "{value:?}");
        if let Some(start) = value.find("filename=\"") {
            let inner = &value[start + 10..];
            let end = inner.find('"').expect("the quote is closed");
            assert!(!inner[..end].contains(['\\', '%', '/']), "{value:?}");
            assert!(
                inner[end..].starts_with("\"; filename*=UTF-8''"),
                "{value:?}"
            );
        }
    }
});
