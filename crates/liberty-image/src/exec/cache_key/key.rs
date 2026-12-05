//! The key writer, the [`CanonicalKey`] trait and the key of a request.

use liberty_core::{Sha1Hex, Sha256Hex};
use sha2::{Digest, Sha256};

use crate::exec::{Action, ExecOptions};
use crate::plan::PlanLimits;

/// Part of every key. **Any change that alters output bytes for an unchanged
/// plan (decoder, encoder settings, colour handling, resampling) or the
/// `fm=json` description (`write::describe`, and the probe facts it reads,
/// whose body is not keyed) must bump it**, or caches and `ETag`s keep
/// serving the old bytes under the same key (audit row
/// `assets/svg-probe-zero-size` was such a change).
///
/// History: 1 initial; 2 `jpeg-decoder` for every JPEG, optimized Huffman
/// tables, `cs=origin` falls back to sRGB; 3 an SVG's probe carries its
/// size (stored at upload; sized when served for probes stored before), so
/// `fm=json` reports it (was 0 × 0). Objects of older versions stay in L2
/// (audit row `assets/stale-renderer-derivatives`).
pub(super) const RENDERER_VERSION: u32 = 3;

/// Version of the byte layout below. **Any change to what or how this module
/// writes must bump it**; the pinned digest in the tests fails until it does.
///
/// History: 1 initial; 2 the decode shrink, the still-frame choice and
/// `max_input_pixels`; 3 the asset as its 20 SHA-1 bytes, not hex text.
const KEY_SCHEME: u8 = 3;

/// The SHA-256 key of `action` for the asset whose SHA-1 is `asset`, under
/// `options`: the one key builder of a prepared request.
pub(in crate::exec) fn cache_key(
    asset: &Sha1Hex,
    action: &Action,
    options: &ExecOptions,
) -> Sha256Hex {
    let mut key = KeyWriter(Sha256::new());
    key.u8(KEY_SCHEME);
    key.u32(RENDERER_VERSION);
    key.0.update(asset.as_bytes());
    action.write_key(&mut key);
    options.write_key(&mut key);
    Sha256Hex::from_bytes(key.0.finalize().into())
}

/// Fixed-width, unambiguous writes into the key hash.
pub(super) struct KeyWriter(Sha256);

impl KeyWriter {
    pub(super) fn u8(&mut self, value: u8) {
        self.0.update([value]);
    }

    pub(super) fn u32(&mut self, value: u32) {
        self.0.update(value.to_le_bytes());
    }

    pub(super) fn u64(&mut self, value: u64) {
        self.0.update(value.to_le_bytes());
    }
}

/// A value with one canonical byte encoding, independent of `Debug` and layout.
pub(super) trait CanonicalKey {
    /// Appends the encoding of `self` to `key`.
    fn write_key(&self, key: &mut KeyWriter);
}

/// Implements [`CanonicalKey`] for structs whose key is their fields' keys
/// in the order listed. The destructuring names every field (the ones after
/// `unkeyed:` too, with the reason they are left out), so a new field is a
/// compile error until it is keyed or listed as unkeyed.
macro_rules! key_fields {
    ($(
        $ty:ident {
            $($field:ident),+ $(,)?
            $(; unkeyed: $($unkeyed:ident),+ $(,)?)?
        }
    )+) => {$(
        impl CanonicalKey for $ty {
            fn write_key(&self, key: &mut KeyWriter) {
                let Self { $($field,)+ $($($unkeyed: _,)+)? } = self;
                $($field.write_key(key);)+
            }
        }
    )+};
}

pub(super) use key_fields;

impl CanonicalKey for u8 {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u8(*self);
    }
}

impl CanonicalKey for i8 {
    fn write_key(&self, key: &mut KeyWriter) {
        key.0.update(self.to_le_bytes());
    }
}

impl CanonicalKey for u16 {
    fn write_key(&self, key: &mut KeyWriter) {
        key.0.update(self.to_le_bytes());
    }
}

impl CanonicalKey for u32 {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u32(*self);
    }
}

impl CanonicalKey for u64 {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u64(*self);
    }
}

impl CanonicalKey for bool {
    fn write_key(&self, key: &mut KeyWriter) {
        key.u8(u8::from(*self));
    }
}

impl<T: CanonicalKey> CanonicalKey for Option<T> {
    fn write_key(&self, key: &mut KeyWriter) {
        match self {
            None => key.u8(0),
            Some(value) => {
                key.u8(1);
                value.write_key(key);
            }
        }
    }
}

impl CanonicalKey for Action {
    fn write_key(&self, key: &mut KeyWriter) {
        match self {
            Self::Passthrough => key.u8(0),
            // The description is a function of the asset's header facts.
            Self::Describe(_) => key.u8(1),
            Self::Render {
                plan,
                format,
                quality,
                shrink,
                still,
                // Refuses a render or not; never changes its bytes.
                peak_bytes: _,
            } => {
                key.u8(2);
                plan.write_key(key);
                format.write_key(key);
                quality.write_key(key);
                shrink.write_key(key);
                still.write_key(key);
            }
        }
    }
}

key_fields! {
    ExecOptions {
        limits,
        max_input_pixels;
        // Acts only through the plan and the output format, which are keyed.
        unkeyed: compat
    }
    PlanLimits {
        max_dimension,
        max_pixels;
        // Acts only through the plan's effects, which are keyed.
        unkeyed: max_effect_cost
    }
}
