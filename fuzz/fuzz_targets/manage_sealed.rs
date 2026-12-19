//! A sealed secret's stored bytes (a `*_sealed bytea` column, possibly
//! corrupted or planted) parse without panicking, and every value that
//! parses writes back as the same bytes.
//!
//! Run: `cargo fuzz run manage_sealed -- -timeout=5`.
#![no_main]

use liberty_manage::secrets::Sealed;
use liberty_manage::webhook::WebhookSecret;

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| {
    if let Ok(sealed) = Sealed::<WebhookSecret>::from_bytes(bytes) {
        assert_eq!(sealed.to_bytes(), bytes);
    }
});
