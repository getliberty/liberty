//! Keys are built from digests only, never from a string.

use std::marker::PhantomData;

use liberty_assets::{BlobKey, BlobPrefix};
use liberty_core::Sha256Hex;

/// `IMPLEMENTED` is `true` exactly when `T: From<&str>` (inherent consts win
/// over the blanket trait's when their bound holds).
struct FromStrProbe<T>(PhantomData<T>);
trait NotFromStr {
    const IMPLEMENTED: bool = false;
}
impl<T> NotFromStr for FromStrProbe<T> {}
impl<T: for<'a> From<&'a str>> FromStrProbe<T> {
    #[expect(
        dead_code,
        reason = "read only when the bound holds, which the test asserts it never does"
    )]
    const IMPLEMENTED: bool = true;
}

struct FromStringProbe<T>(PhantomData<T>);
trait NotFromString {
    const IMPLEMENTED: bool = false;
}
impl<T> NotFromString for FromStringProbe<T> {}
impl<T: From<String>> FromStringProbe<T> {
    #[expect(
        dead_code,
        reason = "read only when the bound holds, which the test asserts it never does"
    )]
    const IMPLEMENTED: bool = true;
}

#[test]
fn keys_are_never_built_from_client_strings() {
    const { assert!(!FromStrProbe::<BlobKey>::IMPLEMENTED) };
    const { assert!(!FromStringProbe::<BlobKey>::IMPLEMENTED) };
    const { assert!(!FromStrProbe::<BlobPrefix>::IMPLEMENTED) };
    const { assert!(!FromStringProbe::<BlobPrefix>::IMPLEMENTED) };
    // The only constructors take digests; their shapes are fixed.
    let hex = "ab".repeat(32);
    let digest: Sha256Hex = hex.parse().expect("hex digest");
    assert_eq!(BlobKey::blob(&digest).as_str(), format!("blobs/{hex}"));
    assert_eq!(
        BlobKey::derived(&digest, &digest).as_str(),
        format!("derived/{hex}/{hex}")
    );
    assert_eq!(
        BlobPrefix::derived_of(&digest).as_str(),
        format!("derived/{hex}/")
    );
    assert_eq!(BlobPrefix::staging().as_str(), "blobs/.staging/");
}
